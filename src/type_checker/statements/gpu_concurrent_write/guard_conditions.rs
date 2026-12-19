// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which equalities hold on a path a branch guards.
//!
//! A path runs where the branch's decision takes one value, and each
//! equality that value makes true is one the guard pins
//! ([`super::pinned_threads`]). Where a condition holds, every equality
//! its `and`s join holds; where it fails, every inequality its `or`s join
//! fails, so its two sides are equal (De Morgan): the `else` of
//! `if i != 0` and the body of `unless i != 0` both run where `i == 0`.
//! `not` swaps the two. A `match` arm whose one pattern is an integer
//! literal runs where the scrutinee equals it; `_`, a binding and an arm
//! of several patterns pin nothing. Any other condition, an ordering
//! comparison included, pins nothing.

use super::accesses::Guard;
use super::poly::Poly;
use super::thread_indexes::{Derivations, IndexForm};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::pattern::{MatchBranch, Pattern};

/// An equality that holds on a guarded path: `lhs == rhs`.
pub(super) struct Equality<'e> {
    lhs: &'e Expression,
    rhs: Operand<'e>,
}

/// The right side of an equality: a value the source computes, or the
/// integer a `match` pattern spells.
enum Operand<'e> {
    Value(&'e Expression),
    Integer(&'e IntegerLiteral),
}

/// The equalities that hold where `condition` is `holds`.
pub(super) fn equalities_where(condition: &Expression, holds: bool) -> Vec<Equality<'_>> {
    let (joining, comparing) = if holds {
        (BinaryOp::And, BinaryOp::Equal)
    } else {
        (BinaryOp::Or, BinaryOp::NotEqual)
    };
    if let ExpressionKind::Logical(lhs, op, rhs) = &condition.node {
        if *op == joining {
            let mut equalities = equalities_where(lhs, holds);
            equalities.extend(equalities_where(rhs, holds));
            return equalities;
        }
    }
    if let ExpressionKind::Binary(lhs, op, rhs) = &condition.node {
        if *op == comparing {
            return vec![Equality {
                lhs,
                rhs: Operand::Value(rhs),
            }];
        }
    }
    if let ExpressionKind::Unary(UnaryOp::Not, inner) = &condition.node {
        return equalities_where(inner, !holds);
    }
    Vec::new()
}

/// The equality the pattern of `arm` makes hold on a `match` over
/// `scrutinee`: the scrutinee equals the arm's one integer literal.
pub(super) fn arm_equalities<'e>(
    scrutinee: &'e Expression,
    arm: &'e MatchBranch,
) -> Vec<Equality<'e>> {
    let [Pattern::Literal(Literal::Integer(value))] = arm.patterns.as_slice() else {
        return Vec::new();
    };
    vec![Equality {
        lhs: scrutinee,
        rhs: Operand::Integer(value),
    }]
}

/// The guard inside `outer` on a path where `equalities` hold: each pins
/// the equation it makes over the coordinates (`Derivations::pin_of`), and
/// the guard is spelled by those that compare a value some thread computes
/// apart from another, joined by `and`.
pub(super) fn guard_inside(
    outer: &Guard,
    derived: &Derivations,
    equalities: &[Equality<'_>],
) -> Guard {
    let pins = (equalities.iter())
        .filter_map(|equality| derived.pin_of(equality.lhs, equality.rhs_form(derived)?))
        .collect();
    let spelled: Vec<String> = (equalities.iter())
        .filter(|equality| !equality.is_uniform(derived))
        .map(Equality::spelling)
        .collect();
    let spelling = (!spelled.is_empty()).then(|| spelled.join(" and "));
    outer.entered(pins, spelling)
}

impl Equality<'_> {
    /// The form of the right side; `None` when it has none.
    fn rhs_form(&self, derived: &Derivations) -> Option<IndexForm> {
        match self.rhs {
            Operand::Value(value) => derived.form_of(value),
            Operand::Integer(value) => Some(IndexForm::uniform(Poly::constant(value.to_i128()))),
        }
    }

    /// Whether both sides are the same for every thread.
    fn is_uniform(&self, derived: &Derivations) -> bool {
        derived.is_uniform(self.lhs)
            && match self.rhs {
                Operand::Value(value) => derived.is_uniform(value),
                Operand::Integer(_) => true,
            }
    }

    /// The equality as the source would spell it: `i == 0`.
    fn spelling(&self) -> String {
        let rhs = match self.rhs {
            Operand::Value(value) => expression_text(value),
            Operand::Integer(value) => value.to_string(),
        };
        format!("{} == {rhs}", expression_text(self.lhs))
    }
}
