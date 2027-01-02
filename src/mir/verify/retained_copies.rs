// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a copy of a value held as its bytes owns the references among
//! them.
//!
//! Copying a counted word names one block twice, and the count says so. A
//! value held as its bytes with counted members has no count of its own:
//! copying its bytes names every block its members name once more, so a local
//! that releases what it was copied from takes one retain of each member
//! first. The retain is an increment of the place copied, or of the local
//! copied into, in the block that makes the copy and before it. Without one,
//! the two holders release each member twice. The increment counts the members
//! the type of the place it names lists, so a place whose type nothing says
//! (an enum's payload field that names no variant) pays for none of them.
//!
//! A `move` hands the source's own references on and needs none. A local the
//! body never releases is a borrow of its source, which `verify_local_borrows`
//! holds to what may happen while it lives, and needs none either. A GPU body
//! holds no counts.

use std::collections::{HashMap, HashSet};

use super::{local_display_name, VerificationViolation};
use crate::mir::place_type::PlaceTypes;
use crate::mir::{Body, Local, Operand, Place, Rvalue, Statement, StatementKind};
use crate::type_checker::value_class::Holding;

/// Every copy of a value held as its bytes with counted members into a local
/// `body` releases that no retain in its block pays for.
pub fn verify_retained_copies(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let released = released_locals(body);
    let places = PlaceTypes::of(body);
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let mut standing: HashMap<&Place, usize> = HashMap::new();
        for statement in &data.statements {
            match &statement.kind {
                StatementKind::IncRef(place) => *standing.entry(place).or_default() += 1,
                StatementKind::DecRef(place) => {
                    spend(&mut standing, place);
                }
                StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue) => {
                    let Some((dest, source)) = inline_copy(body, statement) else {
                        for place in copied_places(rvalue) {
                            spend(&mut standing, place);
                        }
                        continue;
                    };
                    let is_source_paid =
                        spend(&mut standing, source) && places.declared(source).is_some();
                    let is_paid = is_source_paid || spend(&mut standing, dest);
                    if released.contains(&dest.local) && !is_paid {
                        violations.push(unretained_copy(body, (dest.local, source), block));
                    }
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(..)
                | StatementKind::Dealloc(_)
                | StatementKind::ReadHeader(_)
                | StatementKind::Nop => {}
            }
        }
    }
    violations
}

/// Takes one standing retain of `place` back, answering whether there was one.
fn spend(standing: &mut HashMap<&Place, usize>, place: &Place) -> bool {
    match standing.get_mut(place) {
        Some(retains) if *retains > 0 => {
            *retains -= 1;
            true
        }
        Some(_) | None => false,
    }
}

/// Every place `rvalue` copies into what it writes: a store of the value, or
/// a member of an aggregate, either of which a retain of the place pays for.
fn copied_places(rvalue: &Rvalue) -> Vec<&Place> {
    let operands = match rvalue {
        Rvalue::Use(operand) => std::slice::from_ref(operand),
        Rvalue::Aggregate(_, operands) => operands.as_slice(),
        Rvalue::Ref(_)
        | Rvalue::Cast(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => &[],
    };
    (operands.iter())
        .filter_map(|operand| match operand {
            Operand::Copy(place) => Some(place),
            Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => None,
        })
        .collect()
}

/// The locals `body` releases whole.
fn released_locals(body: &Body) -> HashSet<Local> {
    (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::DecRef(place) if place.projection.is_empty() => Some(place.local),
            StatementKind::DecRef(_)
            | StatementKind::IncRef(_)
            | StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::Dealloc(_)
            | StatementKind::ReadHeader(_)
            | StatementKind::Nop => None,
        })
        .collect()
}

/// The whole local `statement` copies a value held as its bytes with counted
/// members into, and the place it copies.
fn inline_copy<'s>(body: &Body, statement: &'s Statement) -> Option<(&'s Place, &'s Place)> {
    let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
        &statement.kind
    else {
        return None;
    };
    let Rvalue::Use(Operand::Copy(source)) = rvalue else {
        return None;
    };
    if !dest.projection.is_empty() {
        return None;
    }
    let kind = &body.local_decls.get(dest.local.0)?.ty.kind;
    match (body.rc_classifier).holding(kind, &body.generics.type_params) {
        Holding::Inline(_) => Some((dest, source)),
        Holding::Nothing | Holding::Open | Holding::Block | Holding::Bitwise(_) => None,
    }
}

fn unretained_copy(
    body: &Body,
    (dest, source): (Local, &Place),
    block: usize,
) -> VerificationViolation {
    VerificationViolation {
        local: dest,
        local_name: local_display_name(body, dest),
        message: format!(
            "holds a copy of `{source}`, made in bb{block} with no retain of the counted \
             members among its bytes, and releases them, so each is released twice"
        ),
    }
}
