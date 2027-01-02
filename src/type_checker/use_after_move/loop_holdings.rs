// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What the resource variables around a loop hold where each of its passes
//! starts.
//!
//! ```text
//! var held = Conn(9)
//! for c in items
//!     shelf.keep(held)
//!     held = c
//! ```
//!
//! The first pass finds `held` owning its value, every later one finds it
//! borrowing an element. One body serves every pass, so what it does with
//! `held` is judged for all of them: a variable some pass leaves borrowing
//! borrows from the first pass on, as one a branch leaves borrowing does
//! after the branch ([`super::held_by_path`]). What a pass leaves may reach
//! another variable on the next one (`a = b`, then `b = c`), so the passes are
//! followed until what they start with stops changing, before the body is
//! checked and anything is recorded of it.
//!
//! Only the paths that go on to a next pass count: a variable bound to an
//! element right before a `break` borrows after the loop, not inside it.

use std::collections::{HashMap, HashSet};

use crate::ast::expression::{ExpressionKind, LeftHandSideExpression};
use crate::ast::gpu_writes::{visit_expressions, visit_statement_expressions};
use crate::error::diagnostic::Diagnostic;
use crate::error::syntax::Span;
use crate::error::type_error::TypeError;
use crate::type_checker::copy_judgement::OpenCopy;
use crate::type_checker::escape_analysis::named_binding;
use crate::type_checker::open_consumption::OpenRefusal;
use crate::type_checker::out_positions::SpelledWritesOnly;

use super::held_by_path::{Definition, Holding};
use super::matched_writes::{LoopElement, MatchedArm};
use super::{
    merge_consumed, Capture, ClosureCaptures, Consumed, ConsumedArguments, LoopExits, LoopPass,
    OpenWarning, UseAfterMoveChecker,
};

/// The state on one path through a loop: what it consumed, and what it left
/// each variable holding.
#[derive(Clone)]
pub(super) struct PathState {
    pub(super) consumed: Consumed,
    pub(super) holdings: HashMap<String, Holding>,
}

impl PathState {
    /// The state where this path and `other` meet: what either consumed, and
    /// each variable borrowing where either left it borrowing.
    pub(super) fn join(&mut self, other: PathState) {
        merge_consumed(&mut self.consumed, other.consumed);
        for (name, holding) in other.holdings {
            let joined = match self.holdings.remove(&name) {
                Some(held) => held.or(&holding),
                None => holding,
            };
            self.holdings.insert(name, joined);
        }
    }
}

/// What checking a body records of it, and the context that decides only
/// what is recorded: set aside while a pass is followed for what it leaves
/// the variables holding, which reads none of it.
#[derive(Default)]
struct Recorded {
    errors: Vec<TypeError>,
    warnings: Vec<Diagnostic>,
    arguments: ConsumedArguments,
    definitions: Vec<Definition>,
    lent_closures: HashMap<usize, Vec<Capture>>,
    open_refusals: Vec<OpenRefusal>,
    open_warnings: Vec<OpenWarning>,
    open_copies: Vec<OpenCopy>,
    call_handovers: Vec<HashSet<String>>,
    closures: Vec<ClosureCaptures>,
    loop_exits: Vec<LoopExits>,
    matched_arms: Vec<MatchedArm>,
    loop_elements: Vec<LoopElement>,
}

impl UseAfterMoveChecker<'_> {
    /// Makes each variable the loop body `pass` runs leaves borrowing, on a
    /// path that goes on to a next pass, borrow where the loop is entered,
    /// following the passes until they leave no further one so. Each round
    /// turns a variable towards a borrow and none back, so this ends.
    pub(super) fn settle_holdings_over_passes(&mut self, pass: LoopPass<'_>, consumed: &Consumed) {
        let assigned = self.resources_assigned_in(pass);
        while assigned.iter().any(|name| self.may_come_to_borrow(name)) {
            let left = self.holdings_a_pass_leaves(pass, consumed);
            let changed: Vec<(String, Holding)> = (assigned.iter())
                .filter_map(|name| {
                    let held = self.declared_locals.get(name)?;
                    let joined = held.clone().or(left.get(name)?);
                    (joined.strength() > held.strength()).then(|| (name.clone(), joined))
                })
                .collect();
            if changed.is_empty() {
                return;
            }
            for (name, holding) in changed {
                holding.bind(&name, &mut self.places);
                self.declared_locals.insert(name, holding);
            }
        }
    }

    /// Whether the variable `name` of the scope's own holds what a pass could
    /// still turn into a borrow, or into a borrow refused in more places.
    fn may_come_to_borrow(&self, name: &str) -> bool {
        (self.declared_locals.get(name)).is_some_and(|held| held.strength() < Holding::STRONGEST)
    }

    /// The variables `pass` assigns a resource to, or a value of an open
    /// type, which is one at some copies of the body.
    fn resources_assigned_in(&self, pass: LoopPass<'_>) -> HashSet<String> {
        let mut assigned = HashSet::new();
        let mut note = |expression: &crate::ast::expression::Expression| {
            let ExpressionKind::Assignment(target, _, value) = &expression.node else {
                return;
            };
            let LeftHandSideExpression::Identifier(target) = target.as_ref() else {
                return;
            };
            let holds_a_resource =
                self.is_resource_expr(value) || self.open_parameter(value).is_some();
            if let Some(name) = named_binding(target).filter(|_| holds_a_resource) {
                assigned.insert(name.to_string());
            }
        };
        visit_statement_expressions(pass.body, &SpelledWritesOnly, &mut note);
        for condition in pass.leading.into_iter().chain(pass.trailing) {
            visit_expressions(condition, &SpelledWritesOnly, &mut note);
        }
        assigned
    }

    /// What one run of `pass` leaves the variables holding on the paths that
    /// go on to a next pass, recording nothing of it.
    fn holdings_a_pass_leaves(
        &mut self,
        pass: LoopPass<'_>,
        consumed: &Consumed,
    ) -> HashMap<String, Holding> {
        let mut recorded = Recorded::default();
        self.exchange_recorded(&mut recorded);
        let rechecking = std::mem::replace(&mut self.rechecking, true);
        let held = self.declared_locals.clone();
        let left = self.check_pass(pass, consumed.clone()).next;
        self.hold(held);
        self.rechecking = rechecking;
        self.exchange_recorded(&mut recorded);
        left.map(|state| state.holdings).unwrap_or_default()
    }

    /// Exchanges what checking records for `recorded`.
    fn exchange_recorded(&mut self, recorded: &mut Recorded) {
        use std::mem::swap;
        swap(&mut self.errors, &mut recorded.errors);
        swap(&mut self.warnings, &mut recorded.warnings);
        swap(&mut self.consumed_arguments, &mut recorded.arguments);
        swap(&mut self.holdings.definitions, &mut recorded.definitions);
        swap(&mut self.lent_closures, &mut recorded.lent_closures);
        swap(&mut self.open_refusals, &mut recorded.open_refusals);
        swap(&mut self.open_warnings, &mut recorded.open_warnings);
        swap(&mut self.open_copies, &mut recorded.open_copies);
        swap(&mut self.call_handovers, &mut recorded.call_handovers);
        swap(&mut self.closures, &mut recorded.closures);
        swap(&mut self.loop_exits, &mut recorded.loop_exits);
        swap(&mut self.matched_arms, &mut recorded.matched_arms);
        swap(&mut self.loop_elements, &mut recorded.loop_elements);
    }

    /// The state at a jump out of a pass of a loop entered with the
    /// variables `entered_with` declares: what it consumed, and what each of
    /// those variables holds there, under a name the pass shadowed too.
    pub(super) fn jump_state(
        &self,
        entered_with: &HashMap<String, Span>,
        consumed: &Consumed,
    ) -> PathState {
        let held = |name: &String, declaration: &Span| {
            if self.holdings.declarations.get(name) == Some(declaration) {
                return self.declared_locals.get(name);
            }
            (self.holdings.shadowed.get(name)).and_then(|shadowed| shadowed.get(declaration))
        };
        let holdings = (entered_with.iter())
            .filter_map(|(name, declaration)| {
                Some((name.clone(), held(name, declaration)?.clone()))
            })
            .collect();
        PathState {
            consumed: consumed.clone(),
            holdings,
        }
    }
}
