// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a store over a counted member of a value held as its bytes
//! releases what the member held.
//!
//! A member of such a value is a word, or a run of bytes with words of its
//! own, that carries its own count and that nothing but the value's holder
//! releases. Writing new bytes over it forgets the old ones, so the statement
//! before the store that touches the member is its release, or the move that
//! hands its reference on. Without either, the block the member held is never
//! freed.
//!
//! The release is placed in the block of the store and after every read of the
//! old value, so the rule reads one block at a time. A GPU body holds no
//! counts.

use super::{local_display_name, VerificationViolation};
use crate::mir::place_type::PlaceTypes;
use crate::mir::{Body, Operand, Place, PlaceElem, Rvalue, StatementKind};
use crate::type_checker::value_class::Holding;

/// Every store in `body` over a counted member of a value held as its bytes
/// that no release of the member, and no move out of it, comes before in its
/// block.
pub fn verify_member_stores(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let places = PlaceTypes::of(body);
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let mut vacated: Vec<Place> = Vec::new();
        for statement in &data.statements {
            match &statement.kind {
                StatementKind::DecRef(place) => vacated.push(place.clone()),
                StatementKind::IncRef(place) => vacated.retain(|empty| !meets(empty, place)),
                StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                    vacated.extend(moved_places(rvalue).cloned());
                    let is_vacated = vacated.iter().any(|empty| empty.covers(dest));
                    if !is_vacated && is_counted_member(body, &places, dest) {
                        violations.push(unreleased_store(body, dest, block));
                    }
                    vacated.retain(|empty| !meets(empty, dest));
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

/// Whether one of `a` and `b` lies in the other.
fn meets(a: &Place, b: &Place) -> bool {
    a.covers(b) || b.covers(a)
}

/// Every place `rvalue` moves its value out of.
fn moved_places(rvalue: &Rvalue) -> impl Iterator<Item = &Place> {
    let operands = match rvalue {
        Rvalue::Use(operand) => std::slice::from_ref(operand),
        Rvalue::Cast(operand, _) => std::slice::from_ref(&**operand),
        Rvalue::Aggregate(_, operands) => operands.as_slice(),
        Rvalue::Ref(_)
        | Rvalue::UnaryOp(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => &[],
    };
    operands.iter().filter_map(|operand| match operand {
        Operand::Move(place) => Some(place),
        Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => None,
    })
}

/// Whether `place` is a field of a value held as its bytes and holds a
/// reference of its own. A step into a block, an element or a dereference ends
/// at memory the store's own rule covers.
fn is_counted_member(body: &Body, places: &PlaceTypes<'_>, place: &Place) -> bool {
    let Some((PlaceElem::Field(_) | PlaceElem::VariantField { .. }, above)) =
        place.projection.split_last()
    else {
        return false;
    };
    let holder = Place {
        local: place.local,
        projection: above.to_vec(),
    };
    let held = |place: &Place| {
        (places.declared(place))
            .map(|ty| (body.rc_classifier).holding(&ty.kind, &body.generics.type_params))
    };
    let is_inline_holder = matches!(held(&holder), Some(Holding::Inline(_)));
    is_inline_holder && held(place).is_some_and(|member| member.holds_counted())
}

fn unreleased_store(body: &Body, place: &Place, block: usize) -> VerificationViolation {
    VerificationViolation {
        local: place.local,
        local_name: local_display_name(body, place.local),
        message: format!(
            "bb{block} stores over `{place}`, a counted member of a value held as its bytes, \
             without releasing what it held, which is then never freed"
        ),
    }
}
