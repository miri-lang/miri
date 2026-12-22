// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a collection is read at the element types it was built with.
//!
//! A collection's block is built for one element type: its slots have that
//! type's width, and it matches, copies and releases an element the way that
//! type does. Nothing in the block changes when it is handed on, so a place
//! declared at other element types reads it wrongly: a key is compared by its
//! address, an entry is released without being retained, a wide element does
//! not fit its slot. The reference counts still balance on every path, which
//! is why the ownership rules cannot see it.
//!
//! So wherever one value flows into another — a use, a cast, a slot of an
//! aggregate, an argument and its parameter — two spellings of one built-in
//! collection name the same element types. An argument left open (`'K`) names
//! none: such a collection was built for elements nothing chose, and is read
//! only where they are still open.
//!
//! A type naming a parameter of a shared generic body has no settled answer
//! and is left alone, and so is a place whose type cannot be read. A GPU body
//! is skipped: it builds no collection.

use super::body_types::mentions;
use super::{local_display_name, VerificationViolation};
use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{is_open_argument, Type, TypeKind};
use crate::mir::place_type::{ArgumentSlot, CalleeParameters, PlaceTypes};
use crate::mir::rvalue::Rvalue;
use crate::mir::statement::StatementKind;
use crate::mir::terminator::TerminatorKind;
use crate::mir::{Body, Operand, Place};

/// Every collection in `program` that flows into a place declared at other
/// element types than it was built with, paired with the function it flows in.
///
/// `link_name` names each body the way a call to it names its callee.
pub fn verify_collection_types<N: Clone>(
    program: &[(N, Body)],
    link_name: impl Fn(&N) -> String,
) -> Vec<(N, VerificationViolation)> {
    let callees = CalleeParameters::of(program, link_name);
    program
        .iter()
        .filter(|(_, body)| !body.is_gpu())
        .flat_map(|(name, body)| {
            body_violations(body, &callees)
                .into_iter()
                .map(move |violation| (name.clone(), violation))
        })
        .collect()
}

fn body_violations(body: &Body, callees: &CalleeParameters) -> Vec<VerificationViolation> {
    let flows = Flows {
        body,
        types: PlaceTypes::of(body),
    };
    let mut found = Vec::new();
    for block in &body.basic_blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) =
                &statement.kind
            {
                flows.check_assignment(dest, rvalue, &mut found);
            }
        }
        if let Some(terminator) = &block.terminator {
            flows.check_call(&terminator.kind, callees, &mut found);
        }
    }
    found
}

/// The values flowing between the places of one body.
struct Flows<'a> {
    body: &'a Body,
    types: PlaceTypes<'a>,
}

impl Flows<'_> {
    fn check_assignment(
        &self,
        dest: &Place,
        rvalue: &Rvalue,
        found: &mut Vec<VerificationViolation>,
    ) {
        match rvalue {
            Rvalue::Use(operand) => {
                found.extend(self.meeting(dest, operand, self.types.declared(dest)))
            }
            Rvalue::Cast(operand, target) => {
                found.extend(self.meeting(dest, operand, Some(target.clone())))
            }
            Rvalue::Aggregate(kind, operands) => {
                let slots = self.types.aggregate(kind, dest);
                for (index, operand) in operands.iter().enumerate() {
                    found.extend(self.meeting(dest, operand, slots.slot(index)));
                }
            }
            Rvalue::Ref(_)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => {}
        }
    }

    fn check_call(
        &self,
        kind: &TerminatorKind,
        callees: &CalleeParameters,
        found: &mut Vec<VerificationViolation>,
    ) {
        let (TerminatorKind::Call {
            args, destination, ..
        }
        | TerminatorKind::VirtualCall {
            args, destination, ..
        }) = kind
        else {
            return;
        };
        for (slot, arg) in self
            .types
            .call_argument_slots(kind, callees)
            .into_iter()
            .zip(args)
        {
            if let ArgumentSlot::Declared(parameter) = slot {
                found.extend(self.meeting(destination, arg, Some(parameter)));
            }
        }
    }

    /// The violation of `operand` flowing, in the statement or call writing
    /// `dest`, into a place declared `target`.
    fn meeting(
        &self,
        dest: &Place,
        operand: &Operand,
        target: Option<Type>,
    ) -> Option<VerificationViolation> {
        let target = target?;
        let source = self.types.operand_type(operand)?;
        if !reads_other_elements(&source.kind, &target.kind) {
            return None;
        }
        Some(VerificationViolation {
            local: dest.local,
            local_name: local_display_name(self.body, dest.local),
            message: format!(
                "`{operand}`, built as `{}`, is read as `{}`: the block's slots, and how it \
                 matches and releases an element, are those of the type it was built at",
                source.kind, target.kind
            ),
        })
    }
}

/// Whether a value built as `built` holds, itself or as the payload or a part
/// it is laid out with, a built-in collection that `read` names at other
/// element types.
fn reads_other_elements(built: &TypeKind, read: &TypeKind) -> bool {
    match (built, read) {
        (TypeKind::Option(built), TypeKind::Option(read)) => {
            reads_other_elements(&built.kind, &read.kind)
        }
        (TypeKind::Option(payload), _) => reads_other_elements(&payload.kind, read),
        (_, TypeKind::Option(payload)) => reads_other_elements(built, &payload.kind),
        (TypeKind::Tuple(built), TypeKind::Tuple(read)) => {
            built.iter().zip(read).any(|(built, read)| {
                matches!(
                    (&built.node, &read.node),
                    (TypeArgKind::Type(built, _), TypeArgKind::Type(read, _))
                        if reads_other_elements(&built.kind, &read.kind)
                )
            })
        }
        (TypeKind::Custom(_, Some(built_args)), TypeKind::Custom(_, Some(read_args))) => {
            let collection = built.as_builtin_collection();
            collection.is_some()
                && collection == read.as_builtin_collection()
                && built_args
                    .iter()
                    .zip(read_args)
                    .any(|(built, read)| names_another_element(built, read))
        }
        _ => false,
    }
}

/// Whether the element types `built` and `read` are both settled and differ.
fn names_another_element(built: &TypeArgument, read: &TypeArgument) -> bool {
    let (TypeArgKind::Type(built, built_optional), TypeArgKind::Type(read, read_optional)) =
        (&built.node, &read.node)
    else {
        return false;
    };
    !names_a_shared_parameter(&built.kind)
        && !names_a_shared_parameter(&read.kind)
        && spelled(&built.kind, *built_optional) != spelled(&read.kind, *read_optional)
}

/// The element type `kind`, written optional by its argument when
/// `is_optional`, as a program would write it. Two types are one when they
/// are written alike: a function type also records the names its parameters
/// were declared with, which lay out nothing.
fn spelled(kind: &TypeKind, is_optional: bool) -> String {
    if is_optional && !matches!(kind, TypeKind::Option(_)) {
        format!("{kind}?")
    } else {
        kind.to_string()
    }
}

/// Whether `kind` names a parameter a shared generic body leaves to its
/// instantiation, which the open argument of a value is not.
fn names_a_shared_parameter(kind: &TypeKind) -> bool {
    mentions(
        kind,
        &|kind: &TypeKind| matches!(kind, TypeKind::Generic(name, _) if !is_open_argument(name)),
    )
}
