// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A constant no pattern can spell, compared in its arm's guard.
//!
//! A constant holding an array, or a tuple holding one, has no literal a
//! pattern could write, so an arm naming it compares with `==`, element by
//! element: the arm matches exactly when the value at that place `==` the
//! constant. The checker writes the arm as the guarded binding that says so:
//! `LIMITS: 1` becomes `fresh if fresh == LIMITS: 1`, the guard the arm was
//! written with kept after the comparison. Whatever `==` accepts or refuses
//! for that value and that constant, the arm accepts or refuses too, for the
//! reason `==` gives.
//!
//! An arm of several patterns becomes one pattern: the shape every pattern
//! shares, a fresh binding at each place they differ, and a guard asking, for
//! each pattern in turn, whether the values at those places are the ones it
//! names. `(LIMITS, 1) | (OTHER, 2)` becomes `(a, b)` with the guard
//! `(a == LIMITS and match b { 1: true, _: false }) or (a == OTHER and ...)`,
//! so each pattern compares its own arrays. A place the patterns differ at
//! that binds a name cannot become a guard, since the arm's body reads the
//! name; such an arm is refused.

use crate::ast::expression::Expression;
use crate::ast::factory::{
    binary_with_span, boolean_literal, expression_statement, identifier_with_span,
    logical_with_span, match_expression_with_span,
};
use crate::ast::operator::BinaryOp;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::error::syntax::Span;
use crate::type_checker::pattern_coverage::{row_of, Coverage};

/// An arm whose patterns name a constant no pattern can spell, as the guarded
/// arm that compares with it.
pub(super) struct GuardedArm {
    pub(super) patterns: Vec<Pattern>,
    /// The arm's guard: the comparisons, then the guard it was written with.
    /// `None` when no comparison is left to make, so the arm keeps its own.
    pub(super) guard: Option<Box<Expression>>,
}

/// The arm `branch` is, matched by `patterns` (its own with every constant
/// resolved), with every name in `equated` compared in the guard before the
/// guard the arm was written with. A comparison points at the pattern it
/// stands for, or at `match_span` when the arm has no source text. Each fresh
/// binding is named `prefix` and a number, a spelling no source text can
/// bind. `None` when the patterns differ at a place that binds a name.
pub(super) fn guarded_arm(
    (branch, patterns): (&MatchBranch, &[Pattern]),
    match_span: Span,
    equated: &[String],
    prefix: &str,
) -> Option<GuardedArm> {
    let span_of = |index: usize| branch.pattern_span(index).unwrap_or(match_span);
    let mut holes = Holes {
        equated,
        prefix,
        found: Vec::new(),
    };
    let alternatives: Vec<&Pattern> = patterns.iter().collect();
    let shared = holes.shared(&alternatives)?;
    let conditions: Option<Vec<Expression>> = (0..patterns.len())
        .map(|index| holes.condition(index, span_of(index)))
        .collect();
    let Some(conditions) = conditions else {
        // One pattern matches whatever the differing places hold, so the arm
        // compares nothing and those places bind nothing.
        return Some(GuardedArm {
            patterns: vec![holes.discarded(shared)],
            guard: None,
        });
    };
    let span = span_of(0);
    let compared = joined(conditions, BinaryOp::Or, span)?;
    let guard = match branch.guard.as_deref() {
        Some(guard) => logical_with_span(compared, BinaryOp::And, guard.clone(), span),
        None => compared,
    };
    Some(GuardedArm {
        patterns: vec![shared],
        guard: Some(Box::new(guard)),
    })
}

/// The places an arm's patterns differ at, found while the shape they share
/// is built.
struct Holes<'a> {
    /// The constants the patterns name that compare in the guard.
    equated: &'a [String],
    prefix: &'a str,
    /// For each place, in the order they were found, what each pattern holds
    /// there.
    found: Vec<Vec<Pattern>>,
}

impl Holes<'_> {
    /// The pattern `alternatives` share: theirs where they agree and name no
    /// constant compared in the guard, a fresh binding where they do not.
    fn shared(&mut self, alternatives: &[&Pattern]) -> Option<Pattern> {
        let Some((first, rest)) = alternatives.split_first() else {
            return Some(Pattern::Default);
        };
        match first {
            Pattern::Tuple(parts) if rest.iter().all(|p| tuple_of(p, parts.len())) => {
                let columns = (0..parts.len()).map(|index| self.column(alternatives, index));
                Some(Pattern::Tuple(columns.collect::<Option<_>>()?))
            }
            Pattern::EnumVariant(variant, payloads)
                if rest.iter().all(|p| variant_of(p, variant, payloads.len())) =>
            {
                let columns = (0..payloads.len()).map(|index| self.column(alternatives, index));
                let payloads = columns.collect::<Option<_>>()?;
                Some(Pattern::EnumVariant(variant.clone(), payloads))
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Tuple(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..)
            | Pattern::EnumVariant(..) => {
                let agree = rest.iter().all(|pattern| *pattern == *first);
                if agree && !self.names_equated(first) {
                    return Some((*first).clone());
                }
                self.hole(alternatives)
            }
        }
    }

    /// The pattern `alternatives` share at the element or payload `index`
    /// each holds, the shape around it being the same in all of them.
    fn column(&mut self, alternatives: &[&Pattern], index: usize) -> Option<Pattern> {
        let column: Vec<&Pattern> = (alternatives.iter())
            .filter_map(|pattern| match pattern {
                Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => parts.get(index),
                Pattern::Literal(_)
                | Pattern::Identifier(_)
                | Pattern::PlaceBinding(_)
                | Pattern::Regex(_)
                | Pattern::Default
                | Pattern::Member(..) => None,
            })
            .collect();
        self.shared(&column)
    }

    /// A fresh binding for a place `alternatives` differ at, which the guard
    /// tests; `None` when one of them binds a name there.
    fn hole(&mut self, alternatives: &[&Pattern]) -> Option<Pattern> {
        if alternatives.iter().any(|pattern| self.binds(pattern)) {
            return None;
        }
        let name = self.fresh_name(self.found.len());
        self.found.push(
            alternatives
                .iter()
                .map(|pattern| (*pattern).clone())
                .collect(),
        );
        Some(Pattern::Identifier(name))
    }

    fn fresh_name(&self, hole: usize) -> String {
        format!("{}{hole}", self.prefix)
    }

    /// The test the pattern `index` puts on the places the patterns differ
    /// at, each comparison pointing at `span`; `None` when it puts none.
    fn condition(&self, index: usize, span: Span) -> Option<Expression> {
        let tests = (self.found.iter().enumerate())
            .filter_map(|(hole, held)| self.test(&self.fresh_name(hole), held.get(index)?, span));
        joined(tests.collect(), BinaryOp::And, span)
    }

    /// Whether the value bound as `name` is one `pattern` matches: `==` the
    /// constant it names, or a `match` on it otherwise. `None` when `pattern`
    /// matches every value.
    fn test(&self, name: &str, pattern: &Pattern, span: Span) -> Option<Expression> {
        let value = identifier_with_span(name, span);
        if let Pattern::Identifier(constant) = pattern {
            if self.equated.contains(constant) {
                let constant = identifier_with_span(constant, span);
                return Some(binary_with_span(value, BinaryOp::Equal, constant, span));
            }
        }
        if matches_every_value(pattern) {
            return None;
        }
        let arm = |pattern: Pattern, taken: bool| MatchBranch {
            patterns: vec![pattern],
            pattern_spans: vec![span],
            guard: None,
            body: Box::new(expression_statement(boolean_literal(taken))),
            is_mutable: false,
        };
        let arms = vec![arm(pattern.clone(), true), arm(Pattern::Default, false)];
        Some(match_expression_with_span(value, arms, span))
    }

    /// `pattern` with every fresh binding in it discarded.
    fn discarded(&self, pattern: Pattern) -> Pattern {
        match pattern {
            Pattern::Identifier(name) if name.starts_with(self.prefix) => Pattern::Default,
            Pattern::Tuple(parts) => {
                Pattern::Tuple(parts.into_iter().map(|p| self.discarded(p)).collect())
            }
            Pattern::EnumVariant(variant, payloads) => Pattern::EnumVariant(
                variant,
                payloads.into_iter().map(|p| self.discarded(p)).collect(),
            ),
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => pattern,
        }
    }

    /// Whether `pattern` names, at any depth, a constant compared in the
    /// guard.
    fn names_equated(&self, pattern: &Pattern) -> bool {
        match pattern {
            Pattern::Identifier(name) => self.equated.contains(name),
            Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => {
                parts.iter().any(|part| self.names_equated(part))
            }
            Pattern::Literal(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => false,
        }
    }

    /// Whether `pattern` binds a name at any depth. `_`, a variant's path and
    /// a constant compared in the guard bind nothing.
    fn binds(&self, pattern: &Pattern) -> bool {
        match pattern {
            Pattern::Identifier(name) => name != "_" && !self.equated.contains(name),
            Pattern::PlaceBinding(_) => true,
            Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => {
                parts.iter().any(|part| self.binds(part))
            }
            Pattern::Literal(_) | Pattern::Regex(_) | Pattern::Default | Pattern::Member(..) => {
                false
            }
        }
    }
}

/// Whether `pattern` is a tuple of `arity` elements.
fn tuple_of(pattern: &Pattern, arity: usize) -> bool {
    matches!(pattern, Pattern::Tuple(parts) if parts.len() == arity)
}

/// Whether `pattern` is the variant `variant` with `arity` payloads.
fn variant_of(pattern: &Pattern, variant: &Pattern, arity: usize) -> bool {
    matches!(pattern, Pattern::EnumVariant(other, payloads)
        if **other == *variant && payloads.len() == arity)
}

/// Whether `pattern` matches every value by itself, no enum's variant set
/// consulted.
fn matches_every_value(pattern: &Pattern) -> bool {
    let no_variants = |_: &str| None;
    let coverage = Coverage {
        variants: &no_variants,
        optional: None,
    };
    coverage.is_exhaustive(&[row_of(pattern)])
}

/// `conditions` joined left to right by `op`; `None` when there are none.
fn joined(conditions: Vec<Expression>, op: BinaryOp, span: Span) -> Option<Expression> {
    (conditions.into_iter()).reduce(|left, right| logical_with_span(left, op, right, span))
}
