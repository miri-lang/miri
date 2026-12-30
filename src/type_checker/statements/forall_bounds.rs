// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The ranges a `forall` may cover.
//!
//! A `forall` covers its range as a set of indices, one per pass or thread:
//! the range runs upward, an index is never negative, and a range with no
//! values runs nothing. Where the compiler sees a bound's value, written as a
//! literal, a `const` or arithmetic on them, a range that runs downward
//! (`5..2`), one that holds a negative index (`-2..5`) and one with no values
//! (`0..0`, `n..n`) are refused here, each with the range to write instead. A
//! range computed while the program runs is checked before the loop starts,
//! and one that runs downward or holds a negative index stops the program
//! (`MER_RT_023`).

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::expressions::calls::written_constant;
use crate::type_checker::TypeChecker;

/// The help a refused range carries when its indices reach below zero.
const NEGATIVE_INDEX_HELP: &str =
    "start the range at zero or above; to count through negative numbers, loop with `for`";

impl TypeChecker {
    /// Refuses each `forall` range `iterable` spells (one range, or a tuple
    /// of two or three) that the compiler sees runs downward, holds a
    /// negative index or has no values.
    pub(crate) fn refuse_constant_forall_bounds(
        &mut self,
        iterable: &Expression,
        context: &Context,
    ) {
        let ranges = if let ExpressionKind::Tuple(ranges) = &iterable.node {
            ranges.as_slice()
        } else {
            std::slice::from_ref(iterable)
        };
        for range in ranges {
            self.refuse_constant_forall_range(range, context);
        }
    }

    /// Refuses `range` when the compiler sees what is wrong with it: both
    /// bounds known and the range runs downward, holds a negative index or
    /// has no values; or one bound known and below zero, which no upward
    /// range covering an index can have.
    fn refuse_constant_forall_range(&mut self, range: &Expression, context: &Context) {
        let ExpressionKind::Range(start, Some(end), kind) = &range.node else {
            return;
        };
        let inclusive = *kind == RangeExpressionType::Inclusive;
        match (
            written_constant(start, context),
            written_constant(end, context),
        ) {
            (Some(from), Some(to)) => {
                self.refuse_known_forall_range((from, to), inclusive, range.span);
            }
            (Some(from), None) if from < 0 => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!("forall range starts at {from}: a forall index is never negative"),
                range.span,
                NEGATIVE_INDEX_HELP.to_string(),
            ),
            (None, Some(to)) if to < 0 => self.report_error_with_help(
                DiagnosticCode::TarGpuParallelConstruct,
                format!(
                    "forall range ends at {to}, below zero: it runs downward or holds a \
                     negative index"
                ),
                range.span,
                NEGATIVE_INDEX_HELP.to_string(),
            ),
            (Some(_) | None, Some(_) | None) => {}
        }
    }

    /// Refuses the `forall` range `from..to` (`from..=to` when `inclusive`)
    /// when it runs downward, holds a negative index or has no values.
    fn refuse_known_forall_range(&mut self, (from, to): (i128, i128), inclusive: bool, span: Span) {
        let dots = if inclusive { "..=" } else { ".." };
        let written = format!("{from}{dots}{to}");
        let last = to - i128::from(!inclusive);
        let (message, help) = if from > last + 1 {
            (
                format!("forall range {written} runs downward: a forall range runs upward"),
                downward_range_help((from, to), inclusive),
            )
        } else if from > last {
            (
                format!("forall range {written} has no values, so the loop would run nothing"),
                format!(
                    "remove the loop, or cover at least one value: `{from}..={from}` covers {from}"
                ),
            )
        } else if from < 0 {
            (
                format!("forall range {written} holds a negative index {from}"),
                NEGATIVE_INDEX_HELP.to_string(),
            )
        } else {
            return;
        };
        self.report_error_with_help(DiagnosticCode::TarGpuParallelConstruct, message, span, help);
    }
}

/// The repair of the downward `forall` range `from..to` (`from..=to` when
/// `inclusive`): the indices a `for` over it visits, written upward, when
/// none is negative, and a loop with `for` when one is.
fn downward_range_help((from, to): (i128, i128), inclusive: bool) -> String {
    let lowest = to + i128::from(!inclusive);
    let upward = if inclusive {
        format!("{to}..={from}")
    } else {
        format!("{lowest}..{}", from + 1)
    };
    if lowest < 0 {
        return format!(
            "a forall index is never negative, and counting down from {from} reaches {lowest}; \
             to count down through negative numbers, loop with `for`"
        );
    }
    format!("write the same indices upward: `{upward}`")
}
