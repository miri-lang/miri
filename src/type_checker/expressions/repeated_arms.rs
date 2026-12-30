// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An arm that matches exactly what an earlier arm matches.
//!
//! The parser refuses a pattern spelled twice. Two spellings can still mean
//! one pattern once the checker has written the arms as they compare: a name
//! that names a constant stands for the value it holds
//! ([`super::constant_patterns`]), and a value matched at a place holding an
//! optional stands for the optional's present variant
//! ([`super::optional_arms`]). So `CELL:` beside `1:`, and `Some(5):` beside
//! `5:` over an `int?`, are one arm written twice, and the later one never
//! runs. It is refused with the parser's code, pointing at both.
//!
//! A guarded arm can fail its guard, so it repeats nothing and nothing
//! repeats it, and neither does a pattern carrying a test of its own. The
//! check runs only on a match whose arms were rewritten: arms read as written
//! were already compared by the parser, so a pattern is never refused twice.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use crate::ast::factory::int;
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::pattern::Pattern;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::expressions::constant_patterns::{ArmView, Arms};
use crate::type_checker::payload_places::spelled_pattern;
use crate::type_checker::TypeChecker;

/// Where a value is first matched: the pattern written there and its span.
struct FirstMatch<'a> {
    /// The pattern as written: a constant's name, or a value without the
    /// present variant around it.
    written: &'a Pattern,
    span: Span,
}

/// One pattern of an arm.
struct ArmPattern<'a> {
    /// The pattern as the checker reads it, constants and the present
    /// variant written in.
    compared: &'a Pattern,
    /// The pattern as the source writes it.
    written: &'a Pattern,
    span: Span,
    /// Whether the pattern is the arm's only one, so repeating an earlier
    /// pattern leaves the whole arm unable to run.
    is_whole_arm: bool,
}

impl TypeChecker {
    /// Refuses every pattern of the arms of a match spanning `match_span`
    /// that matches exactly what an earlier unguarded pattern matches.
    pub(super) fn refuse_repeated_arms(&mut self, arms: &Arms<'_>, match_span: Span) {
        let mut first: HashMap<Pattern, FirstMatch> = HashMap::new();
        let unguarded = arms.iter().filter(|arm| arm.guard.is_none());
        for pattern in unguarded.flat_map(|arm| arm_patterns(arm, match_span)) {
            match first.entry(compared_value(pattern.compared)) {
                Entry::Vacant(slot) => {
                    slot.insert(FirstMatch {
                        written: pattern.written,
                        span: pattern.span,
                    });
                }
                Entry::Occupied(earlier) => self.refuse_repeated_pattern(&pattern, earlier.get()),
            }
        }
    }

    /// Refuses `pattern`, which matches exactly what `earlier` matched.
    fn refuse_repeated_pattern(&mut self, pattern: &ArmPattern, earlier: &FirstMatch) {
        let shown = spelled_pattern(pattern.compared);
        let message = if pattern.is_whole_arm {
            format!("this arm repeats '{shown}', so it never runs")
        } else {
            format!("this alternative repeats '{shown}', so it never matches")
        };
        let note = format!(
            "first matched here, by '{}'",
            spelled_pattern(earlier.written)
        );
        self.report_error_with_related(
            DiagnosticCode::ParDuplicateMatchPattern,
            message,
            pattern.span,
            Some(REPEATED_ARM_HELP.to_string()),
            vec![RelatedNote::at(note, earlier.span)],
            None,
        );
    }
}

/// The help of a pattern that repeats an earlier one under another spelling.
const REPEATED_ARM_HELP: &str = "remove the repeated pattern: a constant in a pattern matches \
     the value it holds, and a value matched where an optional is held matches 'Some' of it";

/// The patterns of `arm` that match a value by their shape alone, each beside
/// the pattern written for it and its span, or `match_span` when it has none.
fn arm_patterns<'a>(arm: ArmView<'a>, match_span: Span) -> impl Iterator<Item = ArmPattern<'a>> {
    // A pattern comparing a constant no pattern can spell may merge an arm's
    // alternatives into one; the written ones then stand beside no single
    // compared pattern, and the compared one is shown instead.
    let written = arm.branch.patterns.as_slice();
    let is_parallel = written.len() == arm.patterns.len();
    let is_whole_arm = arm.patterns.len() == 1;
    (arm.patterns.iter().enumerate())
        .filter(move |(index, _)| arm.tests.get(*index).is_none_or(Option::is_none))
        .map(move |(index, compared)| ArmPattern {
            compared,
            written: (written.get(index))
                .filter(|_| is_parallel)
                .unwrap_or(compared),
            span: arm.branch.pattern_span(index).unwrap_or(match_span),
            is_whole_arm,
        })
}

/// `pattern` with every number in it written as one literal per value: a
/// constant's value is recorded at its type's width and a written number at
/// the narrowest width holding it, and both compare the matched value at the
/// subject's width, so the width a literal was recorded at says nothing.
fn compared_value(pattern: &Pattern) -> Pattern {
    match pattern {
        Pattern::Literal(literal) => Pattern::Literal(literal_value(literal)),
        Pattern::Tuple(parts) => Pattern::Tuple(parts.iter().map(compared_value).collect()),
        Pattern::EnumVariant(variant, payloads) => Pattern::EnumVariant(
            variant.clone(),
            payloads.iter().map(compared_value).collect(),
        ),
        Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => pattern.clone(),
    }
}

/// `literal` at the width a written literal of its value is recorded at: an
/// integer at the narrowest that holds it, a float widened to 64 bits, which
/// an `f32` value is exactly.
fn literal_value(literal: &Literal) -> Literal {
    match literal {
        Literal::Integer(number) => Literal::Integer(
            number
                .above_i128()
                .map_or_else(|| int(number.to_i128()), IntegerLiteral::U128),
        ),
        Literal::Float(number) => Literal::Float(FloatLiteral::F64(number.value().to_bits())),
        Literal::String(_)
        | Literal::Boolean(_)
        | Literal::Identifier(_)
        | Literal::Regex(_)
        | Literal::None => literal.clone(),
    }
}
