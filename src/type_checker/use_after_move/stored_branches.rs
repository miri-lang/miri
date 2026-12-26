// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The branch values of a conditional, a match or a block whose value is
//! stored.
//!
//! `let b = t if c else u` stores `t` in `b` on the path that takes the
//! first branch, exactly as `let b = t` does on every path: a resource has
//! one owner, so the branch's read of `t` moves it, and a payload binding a
//! match arm hands on (`let b = match p` with `Some(r): r`) ends the
//! optional it was matched out of, whose own reference `b` takes. The same
//! holds for a value returned, by `return` or as the body's tail, and for
//! the right side of an assignment. Each branch value is consumed where its
//! own path reads it, so a later use of the binding is refused as a use
//! after a move on that path; the path that does not take the branch keeps
//! the binding, and drop elaboration releases it there.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, StatementKind};
use crate::type_checker::escape_analysis::named_binding;
use crate::type_checker::statements::returns::collect_tail_statements;

use super::{Consumed, UseAfterMoveChecker};

/// How a stored branch value is stored: the store's spelling in a refusal
/// of a later use, and whether a payload binding it hands on ends the
/// optional it was matched out of.
#[derive(Clone)]
pub(super) struct StoredBranch {
    by_fn: String,
    ends_scrutinee: bool,
}

/// The branch values awaiting their store, by expression id.
pub(super) type StoredBranches = HashMap<usize, StoredBranch>;

impl UseAfterMoveChecker<'_> {
    /// Records each branch value of `value`, a conditional, a match or a
    /// block whose value the store spelled `by_fn` keeps, to be consumed
    /// where its own path reads it ([`Self::consume_stored_branch`]). Any
    /// other value is the store's own business.
    pub(super) fn mark_stored_branches(
        &mut self,
        value: &Expression,
        (by_fn, ends_scrutinee): (&str, bool),
    ) {
        let branch = StoredBranch {
            by_fn: by_fn.to_string(),
            ends_scrutinee,
        };
        let mut leaves = Vec::new();
        branch_values(value, &mut leaves);
        for leaf in leaves {
            self.stored_branches.insert(leaf.id, branch.clone());
        }
    }

    /// Moves the binding `expr` names into the store its branch value
    /// feeds, when `expr` is such a branch value
    /// ([`Self::mark_stored_branches`]). A variable that borrows its value
    /// out of a place moves nothing: the store borrows the same way.
    pub(super) fn consume_stored_branch(&mut self, expr: &Expression, consumed: &mut Consumed) {
        let Some(branch) = self.stored_branches.get(&expr.id).cloned() else {
            return;
        };
        if self.names_a_borrow(expr) {
            return;
        }
        let spelling = (branch.by_fn.as_str(), branch.ends_scrutinee);
        self.consume_stored_binding(spelling, expr, consumed);
    }

    /// Whether `leaf`, one value an argument ends on when it branches, names
    /// a binding an earlier value of the argument names, as `earlier` holds
    /// each binding with the first value naming it: the paths the two end on
    /// never both run, so the binding is one hand-off, and `leaf` is
    /// recorded as making the earlier value's rather than handed again.
    /// `earlier` gains the binding `leaf` names first.
    pub(super) fn shares_an_earlier_hand_off<'e>(
        &mut self,
        leaf: &'e Expression,
        earlier: &mut Vec<(&'e str, usize)>,
    ) -> bool {
        let Some(name) = named_binding(leaf) else {
            return false;
        };
        let Some(&(_, site)) = earlier.iter().find(|&&(named, _)| named == name) else {
            earlier.push((name, leaf.id));
            return false;
        };
        (self.consumed_arguments.shared_hand_offs).insert(leaf.id, site);
        true
    }
}

/// The branch values of `value`, when it branches, that name a binding:
/// each branch's own value, those of a branch that branches again in its
/// place. A value that does not branch has none.
pub(super) fn branch_values<'e>(value: &'e Expression, out: &mut Vec<&'e Expression>) {
    let mut leaves = Vec::new();
    branch_leaves(value, &mut leaves);
    out.extend(
        leaves
            .into_iter()
            .filter(|leaf| named_binding(leaf).is_some()),
    );
}

/// Every value `value` ends on when it branches: each branch's own value,
/// those of a branch that branches again in its place. A value that does not
/// branch has none.
pub(super) fn branch_leaves<'e>(value: &'e Expression, out: &mut Vec<&'e Expression>) {
    if let ExpressionKind::Conditional(then, _, else_, _) = &value.node {
        branch_leaf(then, out);
        if let Some(else_) = else_ {
            branch_leaf(else_, out);
        }
    } else if let ExpressionKind::Match(_, branches) = &value.node {
        for branch in branches {
            arm_leaves(&branch.body, out);
        }
    } else if let ExpressionKind::Block(_, last) = &value.node {
        branch_leaf(last, out);
    }
}

/// `value`, one branch's value: itself when it does not branch, the values
/// of its own branches when it does.
fn branch_leaf<'e>(value: &'e Expression, out: &mut Vec<&'e Expression>) {
    if branches(value) {
        branch_leaves(value, out);
    } else {
        out.push(value);
    }
}

/// Whether `value` is a conditional, a match or a block, whose value is
/// one of its branches' own.
fn branches(value: &Expression) -> bool {
    matches!(
        value.node,
        ExpressionKind::Conditional(..) | ExpressionKind::Match(..) | ExpressionKind::Block(..)
    )
}

/// The values a match arm's `body` ends on, in tail position.
fn arm_leaves<'e>(body: &'e Statement, out: &mut Vec<&'e Expression>) {
    let mut tails = Vec::new();
    collect_tail_statements(body, &mut tails);
    for tail in tails {
        if let StatementKind::Expression(value) = &tail.node {
            branch_leaf(value, out);
        }
    }
}
