// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks every closure that borrows a capture rather than holding a count
//! of its own for it.
//!
//! A closure body records the captures it only borrows
//! ([`crate::mir::Captures::lent`]): the closure is lent to a call that does
//! not keep it, so the binding it was built from keeps each such value for
//! the closure's whole life, and its environment holds no count for it. That
//! is sound only while three things hold in every body building it, each
//! checked here from the body alone:
//!
//! - the store building the closure does not retain a borrowed capture: a
//!   retain there funds a count the closure's release never gives back;
//! - the closure value never outlives the binding: it is only lent to calls
//!   (by copy, [`ArgMode::Borrowed`]) and released, never moved, retained,
//!   copied whole into another local, handed to a callee that keeps it, or
//!   returned;
//! - while it lives, the binding a borrowed capture was read from is not
//!   released, ended, moved or rebound, nor handed to a callee that keeps
//!   it or writes it.

use std::collections::{HashMap, HashSet};

use super::{local_display_name, VerificationViolation};
use crate::mir::symbol::Symbol;
use crate::mir::{
    AggregateKind, ArgMode, BasicBlock, Body, Local, Operand, Place, Rvalue, Statement,
    StatementKind, TerminatorKind,
};

/// Every closure one of `bodies` builds that borrows a capture against the
/// rules above, each named by the body that builds it.
pub fn verify_lent_captures(bodies: &[(String, Body)]) -> Vec<(String, VerificationViolation)> {
    let lent: HashMap<&str, HashSet<usize>> = (bodies.iter())
        .filter_map(|(name, body)| {
            let positions: HashSet<usize> = (body.captures.env_capture_locals.iter())
                .enumerate()
                .filter(|(_, local)| body.captures.lent.contains(local))
                .map(|(position, _)| position)
                .collect();
            (!positions.is_empty()).then_some((name.as_str(), positions))
        })
        .collect();
    if lent.is_empty() {
        return Vec::new();
    }
    (bodies.iter())
        .filter(|(_, body)| !body.is_gpu())
        .flat_map(|(name, creator)| {
            built_closures(creator)
                .filter_map(|built| {
                    let positions = lent.get(built.closure.link_name().as_str())?;
                    Some(built.violations(creator, positions))
                })
                .flatten()
                .map(|violation| (name.clone(), violation))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// One closure a body builds: where, into which local, from what.
struct Built<'b> {
    closure: &'b Symbol,
    block: usize,
    index: usize,
    dest: Local,
    operands: &'b [Operand],
}

/// Each closure `body` builds into a whole local.
fn built_closures(body: &Body) -> impl Iterator<Item = Built<'_>> {
    (body.basic_blocks.iter().enumerate()).flat_map(|(block, data)| {
        (data.statements.iter().enumerate()).filter_map(move |(index, statement)| {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::Aggregate(AggregateKind::Closure(closure, _), operands) = rvalue else {
                return None;
            };
            dest.projection.is_empty().then_some(Built {
                closure,
                block,
                index,
                dest: dest.local,
                operands,
            })
        })
    })
}

impl Built<'_> {
    /// Every way building this closure in `body` breaks the rules for the
    /// captures at `positions`, which it only borrows.
    fn violations(&self, body: &Body, positions: &HashSet<usize>) -> Vec<VerificationViolation> {
        let borrowed: Vec<&Place> = (self.operands.iter().enumerate())
            .filter(|(position, _)| positions.contains(position))
            .filter_map(|(_, operand)| operand.place())
            .collect();
        let mut found: Vec<String> = self.retained(body, &borrowed);
        let bindings: HashSet<Local> = borrowed.iter().map(|place| place.local).collect();
        found.extend(self.life_violations(body, &bindings));
        (found.into_iter())
            .map(|message| VerificationViolation {
                local: self.dest,
                local_name: local_display_name(body, self.dest),
                message: format!(
                    "closure `{}` borrows a capture, but {message}",
                    self.closure
                ),
            })
            .collect()
    }

    /// The borrowed captures the retains right before the store fund.
    fn retained(&self, body: &Body, borrowed: &[&Place]) -> Vec<String> {
        let statements = &body.basic_blocks[self.block].statements[..self.index];
        (statements.iter().rev())
            .map_while(|statement| {
                if let StatementKind::IncRef(place) = &statement.kind {
                    Some(place)
                } else {
                    None
                }
            })
            .filter(|place| borrowed.contains(place))
            .map(|place| format!("the store building it retains `{place}` for it"))
            .collect()
    }

    /// What, on some path from the store to the closure's release, lets the
    /// closure escape or changes a binding it borrows from.
    fn life_violations(&self, body: &Body, bindings: &HashSet<Local>) -> Vec<String> {
        let mut found = Vec::new();
        let mut pending = vec![(self.block, self.index + 1)];
        let mut entered = HashSet::new();
        'blocks: while let Some((block, from)) = pending.pop() {
            let data = &body.basic_blocks[block];
            for statement in data.statements.iter().skip(from) {
                if ends(statement, self.dest) {
                    continue 'blocks;
                }
                found.extend(self.statement_violation(statement, bindings));
            }
            let Some(terminator) = &data.terminator else {
                continue;
            };
            found.extend(self.terminator_violation(&terminator.kind, bindings));
            let successors = terminator.successors();
            pending.extend(
                (successors.into_iter())
                    .filter(|successor: &BasicBlock| entered.insert(successor.0))
                    .map(|successor| (successor.0, 0)),
            );
        }
        found
    }

    /// How `statement`, while the closure lives, lets it escape or changes a
    /// binding it borrows from.
    fn statement_violation(
        &self,
        statement: &Statement,
        bindings: &HashSet<Local>,
    ) -> Option<String> {
        match &statement.kind {
            StatementKind::IncRef(place) if place.local == self.dest => {
                Some("it is retained while it lives".to_string())
            }
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                if reads_whole(rvalue, self.dest) {
                    return Some(format!("it is copied whole into `{dest}`"));
                }
                (dest.projection.is_empty() && bindings.contains(&dest.local))
                    .then(|| format!("`{dest}`, which it borrows from, is rebound while it lives"))
            }
            StatementKind::DecRef(place) | StatementKind::Dealloc(place)
                if place.projection.is_empty() && bindings.contains(&place.local) =>
            {
                Some(format!(
                    "`{place}`, which it borrows from, is released while it lives"
                ))
            }
            StatementKind::StorageDead(place, _)
                if place.projection.is_empty() && bindings.contains(&place.local) =>
            {
                Some(format!(
                    "`{place}`, which it borrows from, ends while it lives"
                ))
            }
            StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::StorageDead(..)
            | StatementKind::StorageLive(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => None,
        }
    }

    /// How a terminator, while the closure lives, lets it escape or hands a
    /// binding it borrows from to a callee that may change it.
    fn terminator_violation(
        &self,
        kind: &TerminatorKind,
        bindings: &HashSet<Local>,
    ) -> Option<String> {
        let (args, modes) = match kind {
            TerminatorKind::Return => return Some("it is live where the body returns".to_string()),
            TerminatorKind::Call {
                args, arg_modes, ..
            }
            | TerminatorKind::VirtualCall {
                args, arg_modes, ..
            } => (args, arg_modes),
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Unreachable
            | TerminatorKind::GpuLaunch { .. } => return None,
        };
        (args.iter().enumerate()).find_map(|(position, arg)| {
            let mode = modes.get(position).copied().unwrap_or(ArgMode::Borrowed);
            let place = arg.place()?;
            let is_lent = matches!(arg, Operand::Copy(_)) && mode == ArgMode::Borrowed;
            if place.local == self.dest && !is_lent {
                return Some(format!("it is handed to a call as {mode:?} by {arg}"));
            }
            (bindings.contains(&place.local) && !is_lent).then(|| {
                format!("`{place}`, which it borrows from, is handed to a call as {mode:?}")
            })
        })
    }
}

/// Whether `statement` releases or ends `local`, which ends a closure's life.
fn ends(statement: &Statement, local: Local) -> bool {
    matches!(&statement.kind,
        StatementKind::DecRef(place) | StatementKind::StorageDead(place, _)
            if *place == Place::new(local))
}

/// Whether `rvalue` reads `local` whole: by copy or by move, as itself or
/// re-spelled by a cast.
fn reads_whole(rvalue: &Rvalue, local: Local) -> bool {
    let is_whole = |operand: &Operand| operand.place() == Some(&Place::new(local));
    match rvalue {
        Rvalue::Use(operand) => is_whole(operand),
        Rvalue::Cast(operand, _) => is_whole(operand),
        Rvalue::Aggregate(_, operands) => operands.iter().any(is_whole),
        Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::Ref(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => false,
    }
}
