// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The ordered steps a `gpu frame` block runs.
//!
//! The type checker validates a frame's steps and MIR lowering emits one
//! kernel per pass and one exchange per `swap`; both read the block through
//! this one flattening, so they agree on which children are steps, in which
//! order they run, and how often a repeat runs them.

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::ast::statement::{Statement, StatementKind};
use crate::error::syntax::Span;

/// What a `gpu frame` block may hold, as its refusals state it.
pub const FRAME_BLOCK_RULE: &str = "'gpu frame' block may only contain 'gpu forall' passes, \
     'swap(out a, out b)' of two gpu buffers, or a literal-count 'for _ in 0..k' repeat around them";

const REPEAT_BODY_RULE: &str = "'gpu frame' repeat body may only contain 'gpu forall' passes \
     and 'swap(out a, out b)' of two gpu buffers";

/// One step of a `gpu frame` block.
#[derive(Debug, Clone, Copy)]
pub enum FrameStep<'a> {
    /// A `gpu forall` or `forall` statement, run as one kernel.
    Pass(&'a Statement),
    /// A call written as a statement. Only an exchange of two device buffers
    /// is a step of a frame; which function a call names is the type
    /// checker's to say, and it refuses every other.
    Exchange(&'a Statement),
}

/// Flattens a `gpu frame` block body into the steps it runs, in order. A
/// `for _ in a..b` repeat wrapping a group of steps is expanded into one
/// sequential copy per value of the range (each inner step appears once per
/// iteration), so an 18-iteration Jacobi pressure solve is written as a loop
/// yet lowers to 18 ordered passes, and ten steps of a simulation each ending
/// in a `swap` to ten passes with an exchange after each.
///
/// `bound_value` gives the integer a repeat's range bound folds to when the
/// program is checked, or `None` when it is known only once the program runs;
/// the type checker answers it from its own scope, and MIR lowering from what
/// the checker recorded, so the two expand a repeat to the same count.
///
/// Returns `(message, span)` on the first malformed child, so the type checker
/// and MIR lowering report the same diagnostic for it.
pub fn flatten_frame_steps<'a>(
    stmts: &'a [Statement],
    bound_value: &dyn Fn(&Expression) -> Option<i128>,
) -> Result<Vec<FrameStep<'a>>, (String, Span)> {
    let mut steps = Vec::new();
    for stmt in stmts {
        if let StatementKind::For(_, iterable, body) = &stmt.node {
            expand_frame_repeat(iterable, body, bound_value, &mut steps)?;
        } else if let Some(step) = frame_step(stmt) {
            steps.push(step);
        } else {
            return Err((FRAME_BLOCK_RULE.to_string(), stmt.span));
        }
    }
    Ok(steps)
}

/// The step `stmt` is, if it can be one.
///
/// Both `gpu forall` and a bare `forall` are accepted here; residency routing
/// (a bare pass over host data belongs on the CPU, not in a frame) is enforced
/// by the type checker before lowering runs.
fn frame_step(stmt: &Statement) -> Option<FrameStep<'_>> {
    if matches!(&stmt.node, StatementKind::Forall { .. }) {
        return Some(FrameStep::Pass(stmt));
    }
    let StatementKind::Expression(expression) = &stmt.node else {
        return None;
    };
    matches!(&expression.node, ExpressionKind::Call(..)).then_some(FrameStep::Exchange(stmt))
}

/// Appends `count` copies of a repeat body's inner steps to `steps`, where
/// `count` is the iteration count of `iterable`. Rejects a non-block body or a
/// body holding anything that is not a step.
fn expand_frame_repeat<'a>(
    iterable: &Expression,
    body: &'a Statement,
    bound_value: &dyn Fn(&Expression) -> Option<i128>,
    steps: &mut Vec<FrameStep<'a>>,
) -> Result<(), (String, Span)> {
    let count = frame_repeat_count(iterable, bound_value)?;
    let StatementKind::Block(inner) = &body.node else {
        return Err((
            "'gpu frame' repeat body must be a block of 'gpu forall' passes".to_string(),
            body.span,
        ));
    };
    let mut repeated = Vec::with_capacity(inner.len());
    for stmt in inner {
        let step = frame_step(stmt).ok_or_else(|| (REPEAT_BODY_RULE.to_string(), stmt.span))?;
        repeated.push(step);
    }
    for _ in 0..count {
        steps.extend_from_slice(&repeated);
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
