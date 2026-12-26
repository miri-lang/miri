// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! No local whose release may run a drop hook is live across a call that may
//! end the process, worked out for the verifiers on their own.
//!
//! An entry point stated to end the process because the program chose to
//! ([`Divergence::Exit`]) runs no hook, so a value the calling body still owns
//! there never runs its own. The type checker refuses such a call; this rule
//! re-derives the fact from the bodies alone, the specification records and
//! the program's table of resource types, sharing nothing with that refusal:
//!
//! - a body **may end the process** when it calls such an entry point, or
//!   calls directly a body of the program that may, to a fixpoint over the
//!   program. A call through a vtable or a closure value is not followed: the
//!   rule is cruder than the refusal, never stricter;
//! - a local **owns** a value from a whole write of a value of its own (an
//!   aggregate built, a value moved in, a call's result that is not a
//!   borrowed element) until it is released, its storage ends, or it is moved
//!   out (a `move`, an argument the callee takes over). A parameter the body
//!   keeps owns its value on entry. A read out of a place is a borrow and
//!   owns nothing. A closure environment built moving in such a value owns
//!   it in turn: releasing the closure releases what it captured, while a
//!   closure built copying it borrows, and its binding keeps it;
//! - a call that may end the process with a local owning a value whose
//!   release may run a hook, on some path into it, is a violation.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::VerificationViolation;
use crate::mir::rvalue::{AggregateKind, Rvalue};
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::{Body, Local, Operand, StatementKind, Terminator, TerminatorKind};
use crate::runtime_effects::{Divergence, ResultUse};
use crate::type_checker::utils::ResourceTypes;

/// Every call of `program` that may end the process while a local of its
/// body owns a value whose release may run a hook; `link_name` names a body
/// the way a call to it names its callee.
pub fn verify_exit_live_resources<N: Clone>(
    program: &[(N, Body)],
    link_name: impl Fn(&N) -> String,
    resources: &ResourceTypes,
) -> Vec<(N, VerificationViolation)> {
    let ending = ending_bodies(program, &link_name);
    program
        .iter()
        .filter(|(_, body)| !body.is_gpu())
        .flat_map(|(name, body)| {
            body_violations(body, &ending, resources)
                .into_iter()
                .map(move |violation| (name.clone(), violation))
        })
        .collect()
}

/// The link names of the bodies of `program` that may end the process.
fn ending_bodies<N>(program: &[(N, Body)], link_name: &impl Fn(&N) -> String) -> HashSet<String> {
    let mut ending = HashSet::new();
    let mut calls: Vec<(String, Vec<String>)> = Vec::new();
    for (name, body) in program {
        let name = link_name(name);
        let terminators = body
            .basic_blocks
            .iter()
            .filter_map(|b| b.terminator.as_ref());
        let mut callees = Vec::new();
        for terminator in terminators {
            if calls_exit(terminator) {
                ending.insert(name.clone());
            }
            callees.extend(direct_callee(terminator));
        }
        calls.push((name, callees));
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (name, callees) in &calls {
            if !ending.contains(name) && callees.iter().any(|callee| ending.contains(callee)) {
                ending.insert(name.clone());
                changed = true;
            }
        }
    }
    ending
}

/// Whether `terminator` calls an entry point stated to end the process.
fn calls_exit(terminator: &Terminator) -> bool {
    let TerminatorKind::Call { func, .. } = &terminator.kind else {
        return false;
    };
    func.called_runtime_effect()
        .is_some_and(|effect| effect.diverges == Some(Divergence::Exit))
}

/// The link name of the body of the program `terminator` calls directly.
fn direct_callee(terminator: &Terminator) -> Option<String> {
    let TerminatorKind::Call { func, .. } = &terminator.kind else {
        return None;
    };
    func.called_symbol()
        .filter(|symbol| !symbol.is_runtime())
        .map(|symbol| symbol.link_name())
}

/// Whether `terminator` may end the process.
fn may_end(terminator: &Terminator, ending: &HashSet<String>) -> bool {
    calls_exit(terminator) || direct_callee(terminator).is_some_and(|c| ending.contains(&c))
}

/// The locals owning a value on some path into a point.
type Owning = BTreeSet<Local>;

/// The violations of one body.
fn body_violations(
    body: &Body,
    ending: &HashSet<String>,
    resources: &ResourceTypes,
) -> Vec<VerificationViolation> {
    let tracked: HashSet<Local> = (body.local_decls.iter().enumerate())
        .filter(|(_, decl)| resources.holds(&decl.ty.kind))
        .map(|(index, _)| Local(index))
        .collect();
    if tracked.is_empty() {
        return Vec::new();
    }
    let entries = owning_on_entry(body, &tracked);
    let mut found = Vec::new();
    for (index, owning) in &entries {
        let block = &body.basic_blocks[*index];
        let mut state = owning.clone();
        for statement in &block.statements {
            apply_statement(&mut state, &statement.kind, &tracked);
        }
        let Some(terminator) = &block.terminator else {
            continue;
        };
        if may_end(terminator, ending) {
            take_moved_arguments(&mut state, terminator);
            found.extend(state.iter().map(|&local| violation(body, local)));
        }
    }
    found
}

/// The locals owning a value on entry to each reachable block, by index.
fn owning_on_entry(body: &Body, tracked: &HashSet<Local>) -> HashMap<usize, Owning> {
    let kept = &body.signature.kept_params;
    let parameters = (0..body.arg_count)
        .filter(|&position| kept.get(position).copied().unwrap_or(false))
        .map(|position| Local(position + 1))
        .filter(|local| tracked.contains(local));
    let mut entries: HashMap<usize, Owning> = HashMap::new();
    if body.basic_blocks.is_empty() {
        return entries;
    }
    entries.insert(0, parameters.collect());
    let mut work: VecDeque<usize> = VecDeque::from([0]);
    let mut visited = HashSet::new();
    while let Some(index) = work.pop_front() {
        visited.insert(index);
        let mut state = entries.get(&index).cloned().unwrap_or_default();
        let block = &body.basic_blocks[index];
        for statement in &block.statements {
            apply_statement(&mut state, &statement.kind, tracked);
        }
        let Some(terminator) = &block.terminator else {
            continue;
        };
        apply_terminator(&mut state, terminator, tracked);
        for successor in terminator.successors() {
            let entry = entries.entry(successor.0).or_default();
            let before = entry.len();
            entry.extend(state.iter().copied());
            let grew = entry.len() > before;
            if (grew || !visited.contains(&successor.0)) && !work.contains(&successor.0) {
                work.push_back(successor.0);
            }
        }
    }
    entries
}

fn apply_statement(state: &mut Owning, kind: &StatementKind, tracked: &HashSet<Local>) {
    match kind {
        StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
            take_moved(state, rvalue);
            if !place.projection.is_empty() {
                return;
            }
            let owns = tracked.contains(&place.local) || takes_over_a_capture(rvalue, tracked);
            if is_own_value(rvalue) && owns {
                state.insert(place.local);
            } else {
                state.remove(&place.local);
            }
        }
        StatementKind::DecRef(place)
        | StatementKind::Dealloc(place)
        | StatementKind::StorageDead(place, _) => {
            if place.projection.is_empty() {
                state.remove(&place.local);
            }
        }
        StatementKind::StorageLive(_)
        | StatementKind::IncRef(_)
        | StatementKind::ReadHeader(_)
        | StatementKind::Nop => {}
    }
}

/// Whether `rvalue` is a value of its own, rather than a read out of a place.
fn is_own_value(rvalue: &Rvalue) -> bool {
    match rvalue {
        Rvalue::Aggregate(..) => true,
        Rvalue::Use(operand) => is_moved_local(operand),
        Rvalue::Cast(operand, _) => is_moved_local(operand),
        Rvalue::Ref(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => false,
    }
}

/// Whether `rvalue` builds a closure environment moving in a local whose
/// release may run a drop hook.
fn takes_over_a_capture(rvalue: &Rvalue, tracked: &HashSet<Local>) -> bool {
    let Rvalue::Aggregate(AggregateKind::Closure(..), captures) = rvalue else {
        return false;
    };
    (captures.iter())
        .filter(|capture| is_moved_local(capture))
        .filter_map(Operand::bare_local)
        .any(|local| tracked.contains(&local))
}

/// Whether `operand` moves a whole local.
fn is_moved_local(operand: &Operand) -> bool {
    matches!(operand, Operand::Move(place) if place.projection.is_empty())
}

/// Ends each local `rvalue` moves out of.
fn take_moved(state: &mut Owning, rvalue: &Rvalue) {
    let operands: Vec<&Operand> = match rvalue {
        Rvalue::Use(operand) => vec![operand],
        Rvalue::Cast(operand, _) => vec![&**operand],
        Rvalue::Aggregate(_, operands) => operands.iter().collect(),
        Rvalue::Ref(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => Vec::new(),
    };
    for operand in operands {
        if let (Operand::Move(_), Some(local)) = (operand, operand.bare_local()) {
            state.remove(&local);
        }
    }
}

fn apply_terminator(state: &mut Owning, terminator: &Terminator, tracked: &HashSet<Local>) {
    take_moved_arguments(state, terminator);
    let TerminatorKind::Call {
        func, destination, ..
    } = &terminator.kind
    else {
        return;
    };
    if !destination.projection.is_empty() {
        return;
    }
    let borrowed = func
        .called_runtime_effect()
        .is_some_and(|effect| effect.result == ResultUse::BorrowedElement);
    if !borrowed && tracked.contains(&destination.local) {
        state.insert(destination.local);
    } else {
        state.remove(&destination.local);
    }
}

/// Ends each local a call hands over: moved, or taken over by the callee.
fn take_moved_arguments(state: &mut Owning, terminator: &Terminator) {
    let TerminatorKind::Call {
        args, arg_modes, ..
    } = &terminator.kind
    else {
        return;
    };
    for (position, arg) in args.iter().enumerate() {
        let Some(local) = arg.bare_local() else {
            continue;
        };
        let handed = matches!(
            arg_mode(arg_modes, position),
            ArgMode::Owned | ArgMode::Donated
        );
        if handed || matches!(arg, Operand::Move(_)) {
            state.remove(&local);
        }
    }
}

fn violation(body: &Body, local: Local) -> VerificationViolation {
    let decl = body.local_decls.get(local.0);
    let local_name = decl
        .and_then(|decl| decl.name.as_deref())
        .map_or_else(|| local.to_string(), str::to_string);
    VerificationViolation {
        local,
        local_name,
        message: "owns a value whose release may run a drop hook across a call that may end \
                  the process, which runs no hook"
            .to_string(),
    }
}
