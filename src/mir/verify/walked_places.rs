// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a loop writing elements through its binding walks a place
//! nothing in the loop resizes or replaces.
//!
//! `for e in es` binds `e` to the place `es[i]`, `i` the index the loop
//! counts by, read against the length `es` had when the loop began. A write
//! through the binding lands in `es[i]`; were `es` to grow, shrink or be
//! replaced inside the loop, `i` would name a different element, or none,
//! on the next pass. The type checker refuses such a change; this check
//! re-derives the rule from the body alone.
//!
//! The index is the local lowering marks as the one such a loop counts by
//! ([`crate::mir::LocalDecl::is_walking_index`]). Its loop is the innermost
//! natural loop holding a step of it — a statement adding to the index —
//! and the place it walks is every place the loop indexes by it, cut before
//! that index: `g[i]` walks `g`, `g[i][j]` walks `g[i]` for `j`. Inside that
//! loop no statement may replace the walked place or a place it lies in,
//! and no call may write one of them in place, take one `out`, move it away
//! or write it as the receiver it is handed first. A write strictly below an
//! element of the walked place leaves the place as it is. Two ways of
//! replacing a place leave it as it was, and are no change: a copy of it
//! written straight back — the copy a write makes of a shared value first —
//! and a move of it into a temporary and back.

use super::{local_display_name, VerificationViolation};
use crate::mir::analysis::dominators::DominatorTree;
use crate::mir::analysis::loops::{natural_loops, NaturalLoop};
use crate::mir::place::PlaceContext;
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::visitor::Visitor;
use crate::mir::{
    BasicBlock, BasicBlockData, BinOp, Body, Local, Operand, Place, PlaceElem, Rvalue,
    StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
use std::collections::HashMap;

/// Every statement and call in a loop counting by a walking index that
/// resizes or replaces the place the loop walks.
pub fn verify_walked_places(body: &Body) -> Vec<VerificationViolation> {
    let indexes: Vec<Local> = (body.local_decls.iter().enumerate())
        .filter(|(_, decl)| decl.is_walking_index)
        .map(|(index, _)| Local(index))
        .collect();
    if indexes.is_empty() || body.is_gpu() {
        return Vec::new();
    }
    let dominators = DominatorTree::compute(body);
    let loops = natural_loops(body, &dominators);
    let mut violations = Vec::new();
    for index in indexes {
        for walked in loops_stepping(body, &loops, index) {
            violations.extend(WalkedLoop::of(body, walked, index).violations());
        }
    }
    violations
}

/// The innermost loop of `loops` holding each block that steps `index`,
/// each once.
fn loops_stepping<'l>(body: &Body, loops: &'l [NaturalLoop], index: Local) -> Vec<&'l NaturalLoop> {
    let mut stepping: Vec<&NaturalLoop> = Vec::new();
    let innermost = (body.basic_blocks.iter().enumerate())
        .filter(|(_, data)| steps(data, index))
        .filter_map(|(block, _)| {
            (loops.iter())
                .filter(|found| found.blocks.contains(&block))
                .min_by_key(|found| found.blocks.len())
        });
    for found in innermost {
        if !stepping.iter().any(|known| known.header == found.header) {
            stepping.push(found);
        }
    }
    stepping
}

/// Whether a statement of `data` adds to `index` the value it held.
fn steps(data: &BasicBlockData, index: Local) -> bool {
    data.statements
        .iter()
        .any(|statement| match &statement.kind {
            StatementKind::Assign(dest, Rvalue::BinaryOp(BinOp::Add, left, _))
            | StatementKind::Reassign(dest, Rvalue::BinaryOp(BinOp::Add, left, _)) => {
                *dest == Place::new(index)
                    && left.place().is_some_and(|read| *read == Place::new(index))
            }
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => false,
        })
}

/// One loop counting by a walking index, with the places it walks.
struct WalkedLoop<'b> {
    body: &'b Body,
    blocks: Vec<usize>,
    index: Local,
    /// Every place the loop indexes by `index`, cut before that index.
    walked: Vec<Place>,
    /// Each temporary the loop gives a copy of a place, or the place itself
    /// moved out: writing it back into that place is no change.
    held_copies: HashMap<Local, Place>,
}

impl<'b> WalkedLoop<'b> {
    fn of(body: &'b Body, found: &NaturalLoop, index: Local) -> Self {
        let blocks: Vec<usize> = found.blocks.iter().copied().collect();
        let mut walked = WalkedPlaces {
            index,
            places: Vec::new(),
        };
        for &block in &blocks {
            if let Some(data) = body.basic_blocks.get(block) {
                walked.visit_basic_block(BasicBlock(block), data);
            }
        }
        let held_copies = held_copies(body, &blocks);
        WalkedLoop {
            body,
            blocks,
            index,
            walked: walked.places,
            held_copies,
        }
    }

    fn violations(&self) -> Vec<VerificationViolation> {
        if self.walked.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for &block in &self.blocks {
            let Some(data) = self.body.basic_blocks.get(block) else {
                continue;
            };
            for statement in &data.statements {
                if let Some(place) = self.replaced_by(&statement.kind) {
                    found.push(self.violation(block, "replaces", place));
                }
            }
            let changed = data.terminator.iter().flat_map(|t| self.changed_by(t));
            found.extend(changed.map(|(what, place)| self.violation(block, what, place)));
        }
        found
    }

    /// The walked place, or a place it lies in, `statement` replaces with
    /// anything but a copy of what it held.
    fn replaced_by<'s>(&self, statement: &'s StatementKind) -> Option<&'s Place> {
        let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
            statement
        else {
            return None;
        };
        let is_written_back = matches!(
            rvalue,
            Rvalue::Use(Operand::Move(source))
                if source.projection.is_empty()
                    && self.held_copies.get(&source.local) == Some(dest)
        );
        (self.holds_walked(dest) && !is_written_back).then_some(dest)
    }

    /// Each walked place, or a place one lies in, `terminator` changes, with
    /// how.
    fn changed_by<'t>(&self, terminator: &'t Terminator) -> Vec<(&'static str, &'t Place)> {
        let (destination, handed) = match &terminator.kind {
            TerminatorKind::Call {
                func,
                args,
                arg_modes,
                flags,
                destination,
                ..
            } => {
                let callee = Callee {
                    runtime: func.called_runtime_effect(),
                    writes_receiver: flags.unique_receiver,
                };
                (destination, self.handed_changes(args, arg_modes, &callee))
            }
            TerminatorKind::VirtualCall {
                args,
                arg_modes,
                destination,
                ..
            } => {
                let callee = Callee {
                    runtime: None,
                    writes_receiver: false,
                };
                (destination, self.handed_changes(args, arg_modes, &callee))
            }
            TerminatorKind::GpuLaunch { destination, .. } => (destination, Vec::new()),
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => return Vec::new(),
        };
        let stored = self.holds_walked(destination);
        let mut changed: Vec<_> = stored
            .then_some(("stores a result into", destination))
            .into_iter()
            .collect();
        changed.extend(handed);
        changed
    }

    /// Each walked place, or a place one lies in, handed to `callee` among
    /// `args` in a way that changes it, with how.
    fn handed_changes<'t>(
        &self,
        args: &'t [Operand],
        modes: &[ArgMode],
        callee: &Callee,
    ) -> Vec<(&'static str, &'t Place)> {
        (args.iter().enumerate())
            .filter_map(|(position, arg)| {
                let place = arg.place().filter(|place| self.holds_walked(place))?;
                let how = match callee.runtime {
                    Some(effect) => runtime_change(effect, position),
                    None => {
                        let writes_receiver = position == 0 && callee.writes_receiver;
                        call_change(arg, arg_mode(modes, position), writes_receiver)
                    }
                };
                how.map(|how| (how, place))
            })
            .collect()
    }

    /// Whether `place` is a walked place or one a walked place lies in.
    fn holds_walked(&self, place: &Place) -> bool {
        (self.walked.iter()).any(|walked| {
            walked.local == place.local && walked.projection.starts_with(&place.projection)
        })
    }

    fn violation(&self, block: usize, what: &str, place: &Place) -> VerificationViolation {
        VerificationViolation {
            local: place.local,
            local_name: local_display_name(self.body, place.local),
            message: format!(
                "bb{block} {what} {place} inside the loop counting by {}, which writes \
                 elements of the place it walks: a loop writing through its binding must \
                 neither resize nor replace the place it walks",
                self.index
            ),
        }
    }
}

/// What a call runs: a runtime entry point, by what it declares, or a
/// function of the program, by whether it writes the receiver it is handed
/// first in place.
struct Callee<'e> {
    runtime: Option<&'e RuntimeEffect>,
    writes_receiver: bool,
}

/// How a runtime entry point changes what it is handed at `position`, if it
/// does: written in place, a push or a removal included, or overwritten.
fn runtime_change(effect: &RuntimeEffect, position: usize) -> Option<&'static str> {
    if effect.writes_in_place(position) {
        Some("writes in place")
    } else if effect.overwrites(position) {
        Some("overwrites")
    } else {
        None
    }
}

/// How a call of the program changes the place it is handed as `arg`, if it
/// does: takes it `out`, moves it away, or writes it as the receiver.
fn call_change(arg: &Operand, mode: ArgMode, writes_receiver: bool) -> Option<&'static str> {
    let is_moved = matches!(arg, Operand::Move(_));
    match mode {
        ArgMode::Out => Some("hands `out`"),
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated if is_moved => Some("moves away"),
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated if writes_receiver => {
            Some("writes the receiver")
        }
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated => None,
    }
}

/// Each temporary a block of `blocks` gives a copy of a place — the result
/// of a runtime entry point copying what it is handed, or the place itself
/// moved out — keyed by the temporary, with the place it copies.
fn held_copies(body: &Body, blocks: &[usize]) -> HashMap<Local, Place> {
    let mut held = HashMap::new();
    for data in blocks
        .iter()
        .filter_map(|block| body.basic_blocks.get(*block))
    {
        for statement in &data.statements {
            if let StatementKind::Assign(dest, Rvalue::Use(Operand::Move(source)))
            | StatementKind::Reassign(dest, Rvalue::Use(Operand::Move(source))) = &statement.kind
            {
                if dest.projection.is_empty() {
                    held.insert(dest.local, source.clone());
                }
            }
        }
        let Some(TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        }) = data.terminator.as_ref().map(|terminator| &terminator.kind)
        else {
            continue;
        };
        let copies = (func.called_runtime_effect())
            .is_some_and(|effect| effect.returns_copy() || effect.is_copy_on_write());
        if let ([copied], true) = (args.as_slice(), copies && destination.projection.is_empty()) {
            if let Some(place) = copied.place() {
                held.insert(destination.local, place.clone());
            }
        }
    }
    held
}

/// Every place a visited node indexes by `index`, cut before that index.
struct WalkedPlaces {
    index: Local,
    places: Vec<Place>,
}

impl Visitor for WalkedPlaces {
    fn visit_place(&mut self, place: &Place, _context: PlaceContext, _location: BasicBlock) {
        let cut = (place.projection.iter())
            .position(|step| matches!(step, PlaceElem::Index(local, _) if *local == self.index));
        if let Some(cut) = cut {
            let walked = Place {
                local: place.local,
                projection: place.projection[..cut].to_vec(),
            };
            if !self.places.contains(&walked) {
                self.places.push(walked);
            }
        }
    }
}
