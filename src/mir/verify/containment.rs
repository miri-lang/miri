// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that no call lends a value containing the place the same call writes
//! through its receiver, nor a resource a write of the call may release.
//!
//! A method that writes its receiver is handed the place it is called on. An
//! argument holding that place, or naming the same one, would be read by the
//! callee as it was before the call while the receiver shows the write, so the
//! type checker refuses such a call. This rule reads the refusal back off the
//! operands each call is given, and works out which methods write their
//! receiver on its own:
//!
//! - a method writes its receiver when its body stores through it or hands it
//!   to a runtime entry point writing in place
//!   ([`super::callee_effects::writes_receiver_in_place`]), or calls such a
//!   method on the receiver or on a part of it;
//! - an argument contains the receiver's place when it starts at the same
//!   local and each of its steps may reach the step the receiver's place takes
//!   at the same depth ([`PlaceElem::may_reach`]), any element standing for
//!   any other since two indexes may be equal;
//! - an argument naming the whole receiver's place is the same place when no
//!   step of it is an index. Two elements that may be equal are not: each
//!   argument is then the element as it was before the call.
//!
//! A resource has no value from before the call, so the type checker refuses
//! to lend one beside a write of the call that may release it, unless the two
//! places are proven apart. The second rule reads that back: no resource a
//! call lends, as its receiver, as an argument or through a closure it hands
//! over, may be a place the call is known to overwrite
//! ([`super::receiver_overwrites`]), lie below one or hold one. Two places are
//! apart when they part at two different fields or at two different constant
//! indexes ([`ConstantLocals`]); any other two indexes may be equal. A method
//! is not held against its own receiver, nor one closure of a call against
//! another.
//!
//! A temp the call's block copied from a place stands for that place. A
//! binding of the program does not: it is a value read before the call.
//!
//! A call through a vtable names no body, and the type checker alone decides
//! it. An `out` argument is checked by [`super::verify_out_places`]. A method
//! an operator runs reads both its operands as they were before it, so it is
//! not held to this rule.

use std::collections::HashSet;

use super::borrow_reach::may_meet;
use super::callee_effects::{writes_receiver_in_place, HarmlessCallees};
use super::receiver_overwrites::{built_closure, ReceiverOverwrites, Writes};
use super::{local_display_name, VerificationViolation};
use crate::ast::implicit_methods::OPERATOR_METHOD_NAMES;
use crate::mir::analysis::constant_locals::ConstantLocals;
use crate::mir::place_type::PlaceTypes;
use crate::mir::symbol::Symbol;
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::type_facts::DropHookReach;
use crate::mir::{
    BasicBlockData, Body, Local, Operand, Place, PlaceElem, Rvalue, StatementKind, Terminator,
    TerminatorKind,
};

/// Every argument a call in `program` lends that contains, or is, the place
/// the call writes through its receiver, and every resource it lends that a
/// write of its own may release, paired with the body making the call.
/// `link_name` names a body the way a call to it names its callee.
pub fn verify_containment<N: Clone>(
    program: &[(N, Body)],
    link_name: impl Fn(&N) -> String,
    hooks: &DropHookReach,
) -> Vec<(N, VerificationViolation)> {
    let harmless = HarmlessCallees::of(program, &link_name, hooks);
    let overwrites = ReceiverOverwrites::of(program, &link_name, &harmless, hooks);
    let writers = receiver_writers(program, link_name);
    let mut found = Vec::new();
    for (name, body) in program.iter().filter(|(_, body)| !body.is_gpu()) {
        let released = released_resources(body, &overwrites).into_iter();
        found.extend(released.map(|violation| (name.clone(), violation)));
    }
    for (name, body) in program.iter().filter(|(_, body)| !body.is_gpu()) {
        let calls = method_calls(body).filter(|call| writers.contains(&call.callee.link_name()));
        for call in calls.filter(|call| !runs_an_operator(call.callee)) {
            let violations = call.containing_arguments().into_iter();
            found.extend(violations.map(|violation| (name.clone(), violation)));
        }
    }
    found
}

/// The link names of the methods of `program` that write their receiver,
/// themselves or through a method they call on it or on a part of it.
fn receiver_writers<N>(program: &[(N, Body)], link_name: impl Fn(&N) -> String) -> HashSet<String> {
    let mut writers = HashSet::new();
    let mut calls_on_receiver: Vec<(String, String)> = Vec::new();
    for (name, body) in program {
        let name = link_name(name);
        if writes_receiver_in_place(body) {
            writers.insert(name.clone());
        }
        let on_receiver = method_calls(body)
            .filter(|call| Some(call.receiver.local) == body.signature.receiver)
            .map(|call| (name.clone(), call.callee.link_name()));
        calls_on_receiver.extend(on_receiver);
    }
    loop {
        let before = writers.len();
        for (caller, callee) in &calls_on_receiver {
            if writers.contains(callee) {
                writers.insert(caller.clone());
            }
        }
        if writers.len() == before {
            return writers;
        }
    }
}

/// Whether `callee` is a method an operator runs.
fn runs_an_operator(callee: &Symbol) -> bool {
    (callee.method_owner()).is_some_and(|(_, method)| OPERATOR_METHOD_NAMES.contains(&method))
}

/// One direct call to a method of the program.
struct MethodCall<'b> {
    body: &'b Body,
    block: &'b BasicBlockData,
    callee: &'b Symbol,
    /// The place the method is called on.
    receiver: &'b Place,
    args: &'b [Operand],
    modes: &'b [ArgMode],
}

/// The direct calls `body` makes to functions of the program whose first
/// argument is a place.
fn method_calls(body: &Body) -> impl Iterator<Item = MethodCall<'_>> {
    (body.basic_blocks.iter()).filter_map(move |block| match &block.terminator.as_ref()?.kind {
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            ..
        } => {
            let callee = func.called_symbol().filter(|symbol| !symbol.is_runtime())?;
            let receiver = origin(body, block, args.first()?.place()?);
            Some(MethodCall {
                body,
                block,
                callee,
                receiver,
                args,
                modes: arg_modes,
            })
        }
        TerminatorKind::VirtualCall { .. }
        | TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => None,
    })
}

impl MethodCall<'_> {
    /// Each argument after the receiver that contains the receiver's place or
    /// is that place.
    fn containing_arguments(&self) -> Vec<VerificationViolation> {
        let lent = (self.args.iter().enumerate().skip(1))
            .filter(|(position, _)| arg_mode(self.modes, *position) != ArgMode::Out);
        lent.filter_map(|(position, arg)| {
            let place = origin(self.body, self.block, arg.place()?);
            contains(place, self.receiver).then(|| VerificationViolation {
                local: place.local,
                local_name: local_display_name(self.body, place.local),
                message: format!(
                    "argument {position}, `{place}`, lends a value containing `{}`, the place \
                     the call writes through its receiver",
                    self.receiver
                ),
            })
        })
        .collect()
    }
}

/// How a call lends a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LentAs {
    Receiver,
    Argument,
    /// Borrowed by a closure it hands over.
    Capture,
}

/// Every resource a call of `body` lends that is, lies below or holds a place
/// the call overwrites by `overwrites`.
fn released_resources(body: &Body, overwrites: &ReceiverOverwrites) -> Vec<VerificationViolation> {
    let constants = ConstantLocals::of(body);
    let mut found = Vec::new();
    for block in &body.basic_blocks {
        let Some(terminator) = &block.terminator else {
            continue;
        };
        let runs_an_operator = (called_symbol(terminator)).is_some_and(runs_an_operator);
        let slots = overwrites.known_slots(body, terminator).slots;
        if runs_an_operator || slots.is_empty() {
            continue;
        }
        let lent = lent_resources(body, block, terminator);
        for (slot, writes) in &slots {
            let slot = &resolved(body, block, slot);
            let released = lent.iter().find(|(place, lent_as)| {
                let is_one_party = match writes {
                    Writes::Callee => *lent_as == LentAs::Receiver && !is_out(terminator, slot),
                    Writes::Closure => *lent_as == LentAs::Capture,
                };
                !is_one_party && may_meet(slot, place, &constants)
            });
            found.extend(released.map(|(place, _)| VerificationViolation {
                local: place.local,
                local_name: local_display_name(body, place.local),
                message: format!(
                    "`{place}`, a resource, is lent to a call that overwrites `{slot}`, which \
                     may release it while the call reads it"
                ),
            }));
        }
    }
    found
}

/// The function of the program `terminator` calls directly, if any.
fn called_symbol(terminator: &Terminator) -> Option<&Symbol> {
    let TerminatorKind::Call { func, .. } = &terminator.kind else {
        return None;
    };
    func.called_symbol().filter(|symbol| !symbol.is_runtime())
}

/// The arguments of a call to code of the program, with their modes; none for
/// any other terminator.
fn arguments(terminator: &Terminator) -> (&[Operand], &[ArgMode]) {
    match &terminator.kind {
        TerminatorKind::Call {
            args, arg_modes, ..
        }
        | TerminatorKind::VirtualCall {
            args, arg_modes, ..
        } => (args, arg_modes),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => (&[], &[]),
    }
}

/// Whether `place` is one the call `terminator` makes assigns through an
/// `out` argument.
fn is_out(terminator: &Terminator, place: &Place) -> bool {
    let (args, modes) = arguments(terminator);
    (args.iter().enumerate()).any(|(position, arg)| {
        arg_mode(modes, position) == ArgMode::Out && arg.place() == Some(place)
    })
}

/// The resources the call `terminator` ending `block` lends, each at the
/// place it is read from.
fn lent_resources(
    body: &Body,
    block: &BasicBlockData,
    terminator: &Terminator,
) -> Vec<(Place, LentAs)> {
    let (args, modes) = arguments(terminator);
    let has_receiver =
        (called_symbol(terminator)).is_none_or(|symbol| symbol.method_owner().is_some());
    let mut lent = Vec::new();
    for (position, arg) in args.iter().enumerate() {
        if arg_mode(modes, position) != ArgMode::Borrowed {
            continue;
        }
        let lent_as = if position == 0 && has_receiver {
            LentAs::Receiver
        } else {
            LentAs::Argument
        };
        lent.extend(arg.place().map(|place| (place, lent_as)));
        if let Some((_, captured)) = built_closure(body, arg) {
            let borrowed = captured.iter().filter_map(|operand| match operand {
                Operand::Copy(place) => Some((place, LentAs::Capture)),
                Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => None,
            });
            lent.extend(borrowed);
        }
    }
    let types = PlaceTypes::of(body);
    (lent.into_iter())
        .filter(|(place, _)| {
            (types.declared(place)).is_some_and(|ty| body.resource_types.holds(&ty.kind))
        })
        .map(|(place, lent_as)| (resolved(body, block, place), lent_as))
        .collect()
}

/// `place` with a temp at its root replaced by the place `block` copied the
/// temp from ([`origin`]).
fn resolved(body: &Body, block: &BasicBlockData, place: &Place) -> Place {
    let root = Place::new(place.local);
    let mut resolved = origin(body, block, &root).clone();
    resolved.projection.extend(place.projection.iter().cloned());
    resolved
}

/// Whether `holder` is a value on the way to `place`, or `place` itself when
/// no index leaves it open which element each of the two names.
fn contains(holder: &Place, place: &Place) -> bool {
    let is_indexed = || {
        (place.projection.iter()).any(|step| match step {
            PlaceElem::Index(..) => true,
            PlaceElem::Deref | PlaceElem::Field(_) | PlaceElem::VariantField { .. } => false,
        })
    };
    let (outer, inner) = (holder.projection.len(), place.projection.len());
    holder.local == place.local
        && (outer < inner || (outer == inner && !is_indexed()))
        && (holder.projection.iter().zip(&place.projection))
            .all(|(step, toward)| step.may_reach(toward))
}

/// The place `place` stands for at the end of `block`: while it is a whole
/// temp of the compiler's that the block copied from another place, that one.
fn origin<'b>(body: &'b Body, block: &'b BasicBlockData, place: &'b Place) -> &'b Place {
    let mut place = place;
    let mut written_before = block.statements.len();
    while place.projection.is_empty() && is_temp(body, place.local) {
        let Some((position, from)) = copied_into(block, place.local, written_before) else {
            break;
        };
        (place, written_before) = (from, position);
    }
    place
}

/// Whether `local` is a temp the compiler made, which no binding of the
/// program names.
fn is_temp(body: &Body, local: Local) -> bool {
    (body.local_decls.get(local.0)).is_some_and(|decl| decl.name.is_none())
}

/// The place the last of the first `end` statements of `block` copying into
/// the whole of `local` copies from, and where that statement stands.
fn copied_into(block: &BasicBlockData, local: Local, end: usize) -> Option<(usize, &Place)> {
    let statements = block.statements.iter().enumerate().take(end);
    let mut copies = statements.filter_map(|(position, statement)| match &statement.kind {
        StatementKind::Assign(to, Rvalue::Use(Operand::Copy(from) | Operand::Move(from)))
            if to.local == local && to.projection.is_empty() =>
        {
            Some((position, from))
        }
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::ReadHeader(_)
        | StatementKind::Nop => None,
    });
    copies.next_back()
}
