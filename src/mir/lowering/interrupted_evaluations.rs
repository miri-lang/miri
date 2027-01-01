// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The temporaries an exit leaves behind in an expression it ends half
//! evaluated.
//!
//! A statement may stand inside an expression: an arm of a `match` used as
//! an operand leaves with `return`, `break` or `continue` once the operands
//! before it are evaluated (`text(i) + match f() ... Err(_): return ""`).
//! The expression releases an operand where it consumes it, which that exit
//! never reaches, so the exit releases what the expression holds there.
//!
//! What it holds is read off the MIR lowered so far rather than recorded by
//! every operand-list lowering: a temporary holds a reference from where it
//! is bound until its storage ends or a `move` hands the reference on. An
//! operand, its conversion to the slot it is for, the text an f-string has
//! joined so far and a key waiting for its value all follow that one rule.

use std::collections::{BTreeMap, BTreeSet};

use crate::mir::option_layout::is_nullable_pointer_payload;
use crate::mir::visitor::Visitor;
use crate::mir::{lent_entry, BasicBlock, Body, Local, Operand, Place, StatementKind};

/// An expression being lowered that no other expression of its statement
/// encloses.
#[derive(Debug, Clone, Copy)]
pub(super) struct Evaluation {
    /// The block lowering was in where the expression began.
    start: BasicBlock,
    /// How many blocks the body had there: each later one is the
    /// expression's.
    first_block: usize,
    /// How many locals the body had there: each later one is the
    /// expression's.
    first_local: usize,
    /// The index in the scope stack of the innermost scope open there.
    scope: usize,
}

impl Evaluation {
    /// An expression about to be lowered into the block `start` of `body`,
    /// in the scope at `scope` in the scope stack.
    pub(super) fn beginning_in(body: &Body, start: BasicBlock, scope: usize) -> Self {
        Self {
            start,
            first_block: body.basic_blocks.len(),
            first_local: body.local_decls.len(),
            scope,
        }
    }
}

/// An expression a statement inside it interrupted.
#[derive(Debug, Clone, Copy)]
pub(super) struct InterruptedEvaluation {
    evaluation: Evaluation,
    /// How many locals the body had at the interruption: each later one is
    /// the interrupting statement's.
    end_local: usize,
}

impl InterruptedEvaluation {
    /// `evaluation`, interrupted where `body` is lowered up to.
    pub(super) fn of(evaluation: Evaluation, body: &Body) -> Self {
        Self {
            evaluation,
            end_local: body.local_decls.len(),
        }
    }

    /// The index in the scope stack of the scope the expression is in.
    pub(super) fn scope(&self) -> usize {
        self.evaluation.scope
    }

    /// The locals `is_candidate` accepts that the expression holds a
    /// reference in on every path to the end of `exit`, a block of the
    /// statement interrupting it, in the order they were created.
    pub(super) fn held_at(
        &self,
        body: &Body,
        exit: BasicBlock,
        is_candidate: impl Fn(Local) -> bool,
    ) -> Vec<Local> {
        let is_candidate = |local: Local| {
            (self.evaluation.first_local..self.end_local).contains(&local.0) && is_candidate(local)
        };
        if !(self.evaluation.first_local..self.end_local).any(|local| is_candidate(Local(local))) {
            return Vec::new();
        }
        let walk = HoldersWalk {
            body,
            evaluation: self.evaluation,
            is_candidate,
        };
        walk.holders_at_end_of(exit).into_iter().collect()
    }
}

/// The temporaries holding a reference on every path to a point.
type Holders = BTreeSet<Local>;

/// A forward walk over the blocks lowered since an expression began.
struct HoldersWalk<'a, F> {
    body: &'a Body,
    evaluation: Evaluation,
    is_candidate: F,
}

impl<F: Fn(Local) -> bool> HoldersWalk<'_, F> {
    fn holders_at_end_of(&self, exit: BasicBlock) -> Holders {
        let start = self.evaluation.start;
        let mut entries: BTreeMap<usize, Holders> = BTreeMap::new();
        entries.insert(start.0, Holders::new());
        let mut pending = vec![start];
        while let Some(block) = pending.pop() {
            let holders = self.leaving(block, entries.get(&block.0).cloned().unwrap_or_default());
            for successor in self.successors(block) {
                let changed = match entries.get_mut(&successor.0) {
                    Some(entry) => join_into(entry, &holders),
                    None => {
                        entries.insert(successor.0, holders.clone());
                        true
                    }
                };
                if changed {
                    pending.push(successor);
                }
            }
        }
        // Nothing reaches the exit: it was written after another one.
        let Some(entry) = entries.remove(&exit.0) else {
            return Holders::new();
        };
        self.leaving(exit, entry)
    }

    /// The blocks of the expression control goes to from `block`. An earlier
    /// block is one of an enclosing loop, whose next pass evaluates the
    /// expression afresh.
    fn successors(&self, block: BasicBlock) -> impl Iterator<Item = BasicBlock> + '_ {
        let terminator = self.body.basic_blocks[block.0].terminator.as_ref();
        (terminator.map(|terminator| terminator.successors()))
            .unwrap_or_default()
            .into_iter()
            .filter(|successor| successor.0 >= self.evaluation.first_block)
    }

    /// What holds a reference at the end of `block`, entered with `holders`.
    fn leaving(&self, block: BasicBlock, mut holders: Holders) -> Holders {
        let data = &self.body.basic_blocks[block.0];
        for statement in &data.statements {
            if let StatementKind::StorageDead(place, _) | StatementKind::StorageLive(place) =
                &statement.kind
            {
                if place.projection.is_empty() {
                    holders.remove(&place.local);
                }
                continue;
            }
            self.hand_on_moved(&mut holders, |moves| {
                moves.visit_statement(block, statement)
            });
            self.bind(&mut holders, statement.written_place());
        }
        if let Some(terminator) = &data.terminator {
            self.hand_on_moved(&mut holders, |moves| {
                moves.visit_terminator(block, terminator);
            });
            let lent = lent_entry(&terminator.kind).map(|(local, _)| local);
            let bound = (terminator.written_places()).filter(|place| Some(place.local) != lent);
            self.bind(&mut holders, bound);
        }
        holders
    }

    /// Each candidate among `places` bound whole holds the value's reference.
    fn bind<'p>(&self, holders: &mut Holders, places: impl IntoIterator<Item = &'p Place>) {
        for place in places {
            if place.projection.is_empty() && (self.is_candidate)(place.local) {
                holders.insert(place.local);
            }
        }
    }

    /// Each local `visit` finds moved has handed its reference on.
    fn hand_on_moved(&self, holders: &mut Holders, visit: impl FnOnce(&mut MovedLocals)) {
        let mut moves = MovedLocals {
            body: self.body,
            holders,
        };
        visit(&mut moves);
    }
}

/// Keeps in `into` what `from` holds too. Answers whether `into` changed.
fn join_into(into: &mut Holders, from: &Holders) -> bool {
    let held = into.len();
    into.retain(|local| from.contains(local));
    into.len() != held
}

/// Takes each local a `move` names out of the holders: a whole local, or an
/// optional whose payload is its only reference.
struct MovedLocals<'a> {
    body: &'a Body,
    holders: &'a mut Holders,
}

impl Visitor for MovedLocals<'_> {
    fn visit_operand(&mut self, operand: &Operand, _location: BasicBlock) {
        if let Operand::Move(place) = operand {
            if place.projection.is_empty() || is_nullable_pointer_payload(place, self.body) {
                self.holders.remove(&place.local);
            }
        }
    }
}
