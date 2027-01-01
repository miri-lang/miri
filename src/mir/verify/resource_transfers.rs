// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a resource a body owns is handed over by `move`, never funded.
//!
//! A call passing an argument [`ArgMode::Owned`] gives the callee a reference
//! it releases. When the argument is a binding of the body's own whose
//! release may run a drop hook, the caller gives up its binding at the call:
//! handing over a copy with a retain beside it leaves the caller a reference
//! it releases later, so the hook runs where the caller's binding ends rather
//! than where the callee's new owner does. The hand-over is spelled
//! `move x`, and the binding's end after the call releases nothing.
//!
//! Wrapping such a binding in an optional, `Some(x)`, hands it over the same
//! way: the optional is the binding's new owner, so the wrap reads it by
//! `move`, and a copy beside a retain leaves the binding a second holder. A
//! binding only lent as an optional laid out as its payload's own pointer is
//! viewed instead, `x as T?`, into a local the body records as borrowing,
//! which holds no reference; a view into any other local is a counted copy.
//!
//! Handing such a binding to a parameter of another type it is re-spelled at,
//! a trait it implements, hands it over through the cast: the argument is a
//! temporary, `t = move x as T`, handed over by `move t`. A cast reading a
//! copy instead leaves the binding a reference beside the temporary's, the
//! same funded hand-over a direct copy is, so the rule follows a cast into a
//! temporary back to the binding it reads.
//!
//! A finding is a call passing, at an owned position, the binding itself, a
//! cast of it into a temporary, a `Some(..)`, or a view into a local not
//! recorded as borrowing, reading a copy of a whole user binding the body
//! owns — no parameter, no capture, no borrow — whose type may run a drop
//! hook. The rule reads the body, its
//! ownership facts and the drop-hook table alone. A GPU body is not checked:
//! it holds no counts.

use std::collections::HashMap;

use super::{local_display_name, VerificationViolation};
use crate::mir::facts::OwnershipFacts;
use crate::mir::option_layout::is_nullable_pointer_optional;
use crate::mir::terminator::arg_mode;
use crate::mir::type_facts::DropHookReach;
use crate::mir::{
    AggregateKind, ArgMode, Body, Local, Operand, Place, Rvalue, StatementKind, TerminatorKind,
};

/// Every resource binding `body` owns that a call, directly or through a
/// cast, or a `Some(..)` takes by copy.
pub fn verify_resource_transfers(
    body: &Body,
    ownership: &OwnershipFacts,
    hooks: &DropHookReach,
) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let mut violations = funded_calls(body, ownership, hooks);
    violations.extend(funded_wraps(body, ownership, hooks));
    violations
}

/// Every resource binding `body` owns that a call hands over by copy, as the
/// argument itself or through a cast into the temporary the argument reads.
fn funded_calls(
    body: &Body,
    ownership: &OwnershipFacts,
    hooks: &DropHookReach,
) -> Vec<VerificationViolation> {
    let casts = cast_copies(body);
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let Some(TerminatorKind::Call {
            args, arg_modes, ..
        }) = data.terminator.as_ref().map(|terminator| &terminator.kind)
        else {
            continue;
        };
        for (position, arg) in args.iter().enumerate() {
            if arg_mode(arg_modes, position) != ArgMode::Owned {
                continue;
            }
            for (local, route) in copied_bindings(arg, &casts) {
                if is_owned_resource_binding(body, ownership, hooks, local) {
                    violations.push(funded_transfer(body, local, (block, position), route));
                }
            }
        }
    }
    violations
}

/// How a copy of a binding reaches an argument.
#[derive(Clone, Copy)]
enum Route {
    /// The argument is the copy itself.
    Direct,
    /// The argument is a temporary a cast of the copy assigned.
    Cast,
}

/// The whole locals argument `arg` reads by copy: the local it copies whole,
/// or the source of every cast of a copy into the temporary it reads whole,
/// whether it reads the temporary by copy or by `move`.
fn copied_bindings<'c>(
    arg: &Operand,
    casts: &'c HashMap<Local, Vec<Local>>,
) -> impl Iterator<Item = (Local, Route)> + 'c {
    let direct = match arg {
        Operand::Copy(place) if place.projection.is_empty() => Some((place.local, Route::Direct)),
        Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => None,
    };
    let cast = (arg.bare_local())
        .and_then(|temporary| casts.get(&temporary))
        .into_iter()
        .flatten()
        .map(|&source| (source, Route::Cast));
    direct.into_iter().chain(cast)
}

/// The whole locals each compiler temporary of `body` is assigned a copy of
/// re-spelled at another type, `t = x as T`, keyed by the temporary. A cast
/// to an optional laid out as its payload's own pointer is a view or a wrap,
/// which [`wrapped_copies`] reads.
fn cast_copies(body: &Body) -> HashMap<Local, Vec<Local>> {
    let mut casts: HashMap<Local, Vec<Local>> = HashMap::new();
    let statements = body.basic_blocks.iter().flat_map(|data| &data.statements);
    for statement in statements {
        let StatementKind::Assign(dest, Rvalue::Cast(operand, ty)) = &statement.kind else {
            continue;
        };
        let Operand::Copy(source) = operand.as_ref() else {
            continue;
        };
        if dest.projection.is_empty()
            && source.projection.is_empty()
            && !body.local_decls[dest.local.0].is_user_variable
            && !is_nullable_pointer_optional(&ty.kind, body.layout_scope())
        {
            casts.entry(dest.local).or_default().push(source.local);
        }
    }
    casts
}

/// Every resource binding `body` owns that a `Some(..)` wraps by copy, or
/// that an optional laid out as its payload's own pointer views by copy into
/// a local holding a reference of its own.
fn funded_wraps(
    body: &Body,
    ownership: &OwnershipFacts,
    hooks: &DropHookReach,
) -> Vec<VerificationViolation> {
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        for (index, statement) in data.statements.iter().enumerate() {
            let StatementKind::Assign(dest, rvalue) = &statement.kind else {
                continue;
            };
            let copied = wrapped_copies(body, ownership, (dest, rvalue));
            for local in
                copied.filter(|&local| is_owned_resource_binding(body, ownership, hooks, local))
            {
                violations.push(funded_wrap(body, local, (block, index)));
            }
        }
    }
    violations
}

/// The whole locals `rvalue`, assigned to `dest`, wraps in an optional by
/// copy: an operand of a `Some(..)`, or the source of a view, re-spelled at an
/// optional laid out as its payload's own pointer, into a `dest` the body does
/// not record as borrowing. A view into a borrow takes no reference.
fn wrapped_copies<'r>(
    body: &Body,
    ownership: &OwnershipFacts,
    (dest, rvalue): (&Place, &'r Rvalue),
) -> impl Iterator<Item = Local> + 'r {
    let operands: &[Operand] = match rvalue {
        Rvalue::Aggregate(AggregateKind::Option(_), operands) => operands,
        Rvalue::Cast(operand, ty)
            if is_nullable_pointer_optional(&ty.kind, body.layout_scope())
                && !(dest.projection.is_empty() && ownership.is_borrowed(dest.local)) =>
        {
            std::slice::from_ref(operand.as_ref())
        }
        Rvalue::Aggregate(..)
        | Rvalue::Cast(..)
        | Rvalue::Use(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::Ref(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => &[],
    };
    operands.iter().filter_map(|operand| match operand {
        Operand::Copy(place) if place.projection.is_empty() => Some(place.local),
        Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => None,
    })
}

/// Whether `local` is a whole user binding `body` owns whose release may run
/// a drop hook.
fn is_owned_resource_binding(
    body: &Body,
    ownership: &OwnershipFacts,
    hooks: &DropHookReach,
    local: Local,
) -> bool {
    let decl = &body.local_decls[local.0];
    local.0 > body.arg_count
        && decl.is_user_variable
        && !body.captures.env_capture_locals.contains(&local)
        && !ownership.is_borrowed(local)
        && body.holds_counted_local(local)
        && hooks.may_run_drop_hook(&decl.ty)
}

fn funded_transfer(
    body: &Body,
    local: Local,
    (block, position): (usize, usize),
    route: Route,
) -> VerificationViolation {
    let through = match route {
        Route::Direct => "",
        Route::Cast => " through a cast",
    };
    VerificationViolation {
        local,
        local_name: local_display_name(body, local),
        message: format!(
            "handed over by copy{through} at argument {position} of the call ending \
             bb{block}; a resource the body owns is handed over by `move`, so the callee \
             holds its only reference"
        ),
    }
}

fn funded_wrap(body: &Body, local: Local, (block, index): (usize, usize)) -> VerificationViolation {
    VerificationViolation {
        local,
        local_name: local_display_name(body, local),
        message: format!(
            "wrapped by copy in the optional built at bb{block}[{index}]; a resource the body \
             owns is handed to an optional wrapping it by `move`, so the optional holds its only \
             reference, or lent to one as a view of the binding that holds none"
        ),
    }
}
