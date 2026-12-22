// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that the absent value reaches only places that can be absent.
//!
//! `None` is a value of an optional alone. Written into a place of any other
//! type it is a null the place's type does not allow: every read of the place
//! takes it for a value, and the first one that looks inside crashes. This
//! rule reports the absent constant meeting a place declared as anything but
//! an optional:
//!
//! - an assignment into it;
//! - a member of an aggregate; a field the aggregate of a class instance leaves
//!   for `init` to assign is not listed there, and holds no constant;
//! - an argument of a call.
//!
//! The one null written into such a place on purpose is the one a take leaves
//! in the hole it makes ([`filled_take`]), in a block about to be released.
//!
//! A place whose type cannot be read is
//! [`verify_optional_slots`](super::verify_optional_slots)'s to report, and one
//! typed by a parameter the body leaves open, or the body a call reaches does,
//! may be an optional where that parameter is bound.

use super::{local_display_name, VerificationViolation};
use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::mir::option_layout::filled_take;
use crate::mir::place_type::{ArgumentSlot, CalleeParameters, PlaceTypes};
use crate::mir::symbol::Symbol;
use crate::mir::{Body, Local, Operand, Rvalue, StatementKind, TerminatorKind};

/// Every absent constant of `program` that reaches a place declared as
/// something other than an optional, paired with the body it is found in.
/// `link_name` names a body the way a call to it names its callee.
pub fn verify_absent_values<N: Clone>(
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
    let slots = PlaceTypes::of(body);
    let mut found = Vec::new();
    for data in &body.basic_blocks {
        let mut previous = None;
        for statement in &data.statements {
            let fills_a_take =
                previous.is_some_and(|take| filled_take(body, take, &statement.kind).is_some());
            if !fills_a_take {
                found.extend(statement_violations(body, &slots, &statement.kind));
            }
            previous = Some(&statement.kind);
        }
        if let Some(terminator) = &data.terminator {
            found.extend(call_violations(body, &slots, callees, &terminator.kind));
        }
    }
    found
}

fn statement_violations(
    body: &Body,
    slots: &PlaceTypes<'_>,
    kind: &StatementKind,
) -> Vec<VerificationViolation> {
    let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) = kind else {
        return Vec::new();
    };
    let meetings: Vec<(Option<Type>, &str)> = match rvalue {
        Rvalue::Use(operand) if is_absent(operand) => {
            vec![(slots.declared(dest), "an assignment")]
        }
        Rvalue::Aggregate(kind, operands) => {
            let members = slots.aggregate(kind, dest);
            (operands.iter().enumerate())
                .filter(|(_, operand)| is_absent(operand))
                .map(|(slot, _)| (members.slot(slot), "a member"))
                .collect()
        }
        Rvalue::Use(_)
        | Rvalue::Cast(..)
        | Rvalue::Ref(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => Vec::new(),
    };
    meetings
        .into_iter()
        .filter_map(|(slot, meeting)| violation(body, slots, (dest.local, slot?), meeting))
        .collect()
}

fn call_violations(
    body: &Body,
    slots: &PlaceTypes<'_>,
    callees: &CalleeParameters,
    kind: &TerminatorKind,
) -> Vec<VerificationViolation> {
    let (callee, args, destination) = match kind {
        TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        } => (called_symbol(func), args, destination),
        TerminatorKind::VirtualCall {
            args, destination, ..
        } => (None, args, destination),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return Vec::new(),
    };
    (slots.call_argument_slots(kind, callees).into_iter())
        .zip(args)
        .filter(|(_, operand)| is_absent(operand))
        .filter_map(|(slot, _)| match slot {
            ArgumentSlot::Declared(slot) => {
                let bound_by_caller =
                    callee.is_some_and(|callee| callees.leaves_open(callee, &slot.kind));
                (!bound_by_caller)
                    .then(|| violation(body, slots, (destination.local, slot), "an argument"))
                    .flatten()
            }
            ArgumentSlot::Unknown | ArgumentSlot::Word => None,
        })
        .collect()
}

/// The function `func` names, when it names one.
fn called_symbol(func: &Operand) -> Option<&Symbol> {
    match func {
        Operand::Function(function) => Some(&function.symbol),
        Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) => None,
    }
}

/// The violation the absent constant raises at `local` where it is `meeting`
/// declared `slot`; `None` when `slot` may be absent.
fn violation(
    body: &Body,
    slots: &PlaceTypes<'_>,
    (local, slot): (Local, Type),
    meeting: &str,
) -> Option<VerificationViolation> {
    let may_be_absent = matches!(slot.kind, TypeKind::Option(_) | TypeKind::Void)
        || slots.names_open_parameter(&slot.kind);
    (!may_be_absent).then(|| VerificationViolation {
        local,
        local_name: local_display_name(body, local),
        message: format!(
            "the absent value reaches {meeting} declared `{}`, which is never absent",
            slot.kind
        ),
    })
}

/// Whether `operand` is the absent value written as a constant.
fn is_absent(operand: &Operand) -> bool {
    matches!(operand, Operand::Constant(constant) if matches!(constant.literal, Literal::None))
}
