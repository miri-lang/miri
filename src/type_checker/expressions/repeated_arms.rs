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
//! A constant holding an array, or a tuple holding one, compares in a guard
//! the checker writes ([`super::constant_guards`]), but it compares exactly
//! the value it holds, so its arm is read as written to compare, before that
//! guard: `ROW:` beside `COL:` repeats it when both hold `[1, 2]`.
//!
//! An arm with a guard the source writes can fail it, so it repeats nothing
//! and nothing repeats it, and neither does a pattern carrying a test of its
//! own. The check runs only on a match whose arms were rewritten: arms read
//! as written were already compared by the parser, so a pattern is never
//! refused twice.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use crate::ast::factory::int;
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::pattern::Pattern;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::expressions::compared_values::Compared;
use crate::type_checker::expressions::constant_patterns::{ArmView, Arms, EquatedPatterns};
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
    /// What the pattern compares, constants and the present variant written
    /// in.
    compared: Compared,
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
        let mut first: HashMap<Compared, FirstMatch> = HashMap::new();
        let unguarded = arms.iter().filter(|arm| is_unguarded(*arm));
        for pattern in unguarded.flat_map(|arm| arm_patterns(arm, match_span)) {
            match first.entry(numbers_as_values(&pattern.compared)) {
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
        let shown = spelled_value(&pattern.compared);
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

/// Whether `arm` matches by its patterns alone: it has no guard, or only the
/// one comparing the constants no pattern can spell, which compare exactly
/// the values they hold.
fn is_unguarded(arm: ArmView<'_>) -> bool {
    match arm.equated {
        Some(_) => arm.branch.guard.is_none(),
        None => arm.guard.is_none(),
    }
}

/// The patterns of `arm` that match a value by what they compare alone, each
/// beside the pattern written for it and its span, or `match_span` when it
/// has none.
fn arm_patterns<'a>(arm: ArmView<'a>, match_span: Span) -> Vec<ArmPattern<'a>> {
    let written = arm.branch.patterns.as_slice();
    let span_of = |index: usize| arm.branch.pattern_span(index).unwrap_or(match_span);
    if let Some(equated) = arm.equated {
        return equated_patterns(equated, written, span_of);
    }
    let is_whole_arm = arm.patterns.len() == 1;
    (arm.patterns.iter().enumerate())
        .filter(|(index, _)| arm.tests.get(*index).is_none_or(Option::is_none))
        .map(|(index, compared)| ArmPattern {
            compared: Compared::Pattern(compared.clone()),
            written: written.get(index).unwrap_or(compared),
            span: span_of(index),
            is_whole_arm,
        })
        .collect()
}

/// The patterns of an arm naming a constant no pattern can spell, as
/// `equated` gives them, one beside each of `written`, the patterns the arm
/// is written with, pointing at the span `span_of` gives its index. A
/// pattern naming a constant refused for holding no value compares nothing.
fn equated_patterns<'a>(
    equated: &'a EquatedPatterns,
    written: &'a [Pattern],
    span_of: impl Fn(usize) -> Span,
) -> Vec<ArmPattern<'a>> {
    let is_whole_arm = equated.patterns.len() == 1;
    (equated.patterns.iter().zip(written).enumerate())
        .filter_map(|(index, (pattern, written))| {
            Some(ArmPattern {
                compared: equated_value(pattern, &equated.values)?,
                written,
                span: span_of(index),
                is_whole_arm,
            })
        })
        .collect()
}

/// What `pattern` compares, each constant in `values` it names written as
/// what it compares; `None` when one of them holds no value.
fn equated_value(pattern: &Pattern, values: &[(String, Option<Compared>)]) -> Option<Compared> {
    match pattern {
        Pattern::Identifier(name) => match values.iter().find(|(constant, _)| constant == name) {
            Some((_, value)) => value.clone(),
            None => Some(Compared::Pattern(pattern.clone())),
        },
        Pattern::Tuple(parts) => (parts.iter())
            .map(|part| equated_value(part, values))
            .collect::<Option<_>>()
            .map(Compared::tuple),
        Pattern::EnumVariant(path, payloads) => (payloads.iter())
            .map(|payload| equated_value(payload, values))
            .collect::<Option<_>>()
            .map(|payloads| Compared::variant(path.clone(), payloads)),
        Pattern::Literal(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => Some(Compared::Pattern(pattern.clone())),
    }
}

/// `compared` with every number in it written as one literal per value, as
/// [`compared_value`] writes a pattern's.
fn numbers_as_values(compared: &Compared) -> Compared {
    match compared {
        Compared::Pattern(pattern) => Compared::Pattern(compared_value(pattern)),
        Compared::Tuple(parts) => Compared::Tuple(parts.iter().map(numbers_as_values).collect()),
        Compared::Variant(path, payloads) => Compared::Variant(
            path.clone(),
            payloads.iter().map(numbers_as_values).collect(),
        ),
        Compared::Array(items) => Compared::Array(items.iter().map(numbers_as_values).collect()),
    }
}

/// `compared` as the source would write the value.
fn spelled_value(compared: &Compared) -> String {
    let joined = |parts: &[Compared]| {
        let spelled: Vec<String> = parts.iter().map(spelled_value).collect();
        spelled.join(", ")
    };
    match compared {
        Compared::Pattern(pattern) => spelled_pattern(pattern),
        Compared::Tuple(parts) => format!("({})", joined(parts)),
        Compared::Variant(path, payloads) => {
            format!("{}({})", spelled_pattern(path), joined(payloads))
        }
        Compared::Array(items) => format!("[{}]", joined(items)),
    }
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
/// an `f32` value is exactly. The two zeros are one value, as `==` says they
/// are, so an arm comparing with either matches both.
fn literal_value(literal: &Literal) -> Literal {
    match literal {
        Literal::Integer(number) => Literal::Integer(
            number
                .above_i128()
                .map_or_else(|| int(number.to_i128()), IntegerLiteral::U128),
        ),
        Literal::Float(number) if number.is_zero() => {
            Literal::Float(FloatLiteral::F64(0.0_f64.to_bits()))
        }
        Literal::Float(number) => Literal::Float(FloatLiteral::F64(number.value().to_bits())),
        Literal::String(_)
        | Literal::Boolean(_)
        | Literal::Identifier(_)
        | Literal::Regex(_)
        | Literal::None => literal.clone(),
    }
}
