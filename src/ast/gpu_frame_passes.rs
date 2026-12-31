// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The ordered passes a `gpu frame` block runs.
//!
//! The type checker validates a frame's passes and MIR lowering emits one
//! kernel per pass; both read the block through this one flattening, so they
//! agree on which children are passes and how often a repeat runs them.

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::ast::statement::{Statement, StatementKind};
use crate::error::syntax::Span;

/// Flattens a `gpu frame` block body into an ordered list of `gpu forall`
/// passes. A `for _ in a..b` repeat wrapping a group of passes is expanded
/// into one sequential copy per value of the range (each inner pass appears
/// once per iteration), so an 18-iteration Jacobi pressure solve is written
/// as a loop yet lowers to 18 ordered passes. Ping-pong between passes is
/// expressed in the source (passes alternate their read/write buffers); no buffer
/// rewriting happens here.
///
/// `bound_value` gives the integer a repeat's range bound folds to when the
/// program is checked, or `None` when it is known only once the program runs;
/// the type checker answers it from its own scope, and MIR lowering from what
/// the checker recorded, so the two expand a repeat to the same count.
///
/// Returns `(message, span)` on the first malformed child, so the type checker
/// and MIR lowering report the same diagnostic for it.
pub fn flatten_frame_passes<'a>(
    stmts: &'a [Statement],
    bound_value: &dyn Fn(&Expression) -> Option<i128>,
) -> Result<Vec<&'a Statement>, (String, Span)> {
    let mut passes: Vec<&Statement> = Vec::new();
    for stmt in stmts {
        match &stmt.node {
            // Both `gpu forall` and a bare `forall` are accepted here; residency
            // routing (a bare pass over host data belongs on the CPU, not in a
            // frame) is enforced by the type checker before lowering runs.
            StatementKind::Forall { .. } => passes.push(stmt),
            StatementKind::For(_, iterable, body) => {
                expand_frame_repeat(iterable, body, bound_value, &mut passes)?;
            }
            _ => {
                return Err((
                    "'gpu frame' block may only contain 'gpu forall' passes or a literal-count 'for _ in 0..k' repeat around them".to_string(),
                    stmt.span,
                ));
            }
        }
    }
    Ok(passes)
}

/// Appends `count` copies of a repeat body's inner `gpu forall` passes to
/// `passes`, where `count` is the iteration count of `iterable`. Rejects a
/// non-block body or a body holding anything other than `gpu forall` passes.
fn expand_frame_repeat<'a>(
    iterable: &Expression,
    body: &'a Statement,
    bound_value: &dyn Fn(&Expression) -> Option<i128>,
    passes: &mut Vec<&'a Statement>,
) -> Result<(), (String, Span)> {
    let count = frame_repeat_count(iterable, bound_value)?;
    let StatementKind::Block(inner) = &body.node else {
        return Err((
            "'gpu frame' repeat body must be a block of 'gpu forall' passes".to_string(),
            body.span,
        ));
    };
    for s in inner {
        // A repeat body holds `gpu forall` or bare `forall` passes; the type
        // checker rejects any bare pass that resolves to the CPU by residency.
        if !matches!(&s.node, StatementKind::Forall { .. }) {
            return Err((
                "'gpu frame' repeat body may only contain 'gpu forall' passes".to_string(),
                s.span,
            ));
        }
    }
    for _ in 0..count {
        passes.extend(inner.iter());
    }
    Ok(())
}

/// Reads the iteration count of a `gpu frame` repeat's bounded range, each
/// bound folded by `bound_value`: a repeat is a `for` loop, so it runs once
/// per value of its range, whichever way the range runs (`2..5` and `5..2`
/// three times each, `0..=3` four). Rejects an unbounded range and a bound
/// known only once the program runs.
fn frame_repeat_count(
    iterable: &Expression,
    bound_value: &dyn Fn(&Expression) -> Option<i128>,
) -> Result<usize, (String, Span)> {
    let ExpressionKind::Range(start, Some(end), kind) = &iterable.node else {
        return Err((
            "'gpu frame' repeat must iterate a bounded range like '0..18'".to_string(),
            iterable.span,
        ));
    };
    let folded = |bound: &Expression| bound_value(bound).ok_or_else(|| unfolded_bound(bound.span));
    let included = match kind {
        RangeExpressionType::Exclusive => 0,
        RangeExpressionType::Inclusive => 1,
        RangeExpressionType::IterableObject => {
            return Err((
                "'gpu frame' repeat must iterate a bounded range like '0..18'".to_string(),
                iterable.span,
            ));
        }
    };
    let count = (folded(end)?.checked_sub(folded(start)?))
        .and_then(i128::checked_abs)
        .and_then(|distance| distance.checked_add(included));
    count
        .and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| too_long(iterable.span))
}

/// The refusal of a repeat range with more values than can be expanded.
fn too_long(span: Span) -> (String, Span) {
    (
        "'gpu frame' repeat range is too long to expand".to_string(),
        span,
    )
}

/// The refusal of a repeat range bound, written at `span`, that is known
/// only once the program runs.
fn unfolded_bound(span: Span) -> (String, Span) {
    (
        "'gpu frame' repeat range bounds must be integers known when the program is \
         checked; write each as an integer literal or an integer `const`"
            .to_string(),
        span,
    )
}
