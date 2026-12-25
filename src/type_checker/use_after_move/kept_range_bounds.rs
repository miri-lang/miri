// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A loop stepping through a range lends it its bounds: before the first
//! pass it asks `steppable()` of the start and then the end, and on every
//! pass it compares the variable, the start on the first, against the end
//! with the element type's `compare`. A `compare` keeping either operand, or
//! a `steppable` keeping its receiver, would take a bound the loop reads
//! again, so for a value whose release runs a drop hook the loop is
//! refused, naming the method that keeps. A value without a hook is held
//! by a reference of the keeper's own, and the loop runs.

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::ast::types::{TypeKind, ORDERING_METHOD_NAME, STEPPABLE_METHOD_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::type_error::{TypeError, TypeErrorKind};

use super::{named_binding, UseAfterMoveChecker};

/// A bound of a stepped range as the calls the loop makes on it see it:
/// the start, which the loop variable is on the first pass, or the end.
#[derive(Clone, Copy)]
enum Bound {
    Start,
    End,
}

/// The calls a stepping loop makes on its bounds, each by the method, the
/// position the bound takes in it, the receiver first, and the bound.
const BOUND_CALLS: [(&str, usize, Bound); 4] = [
    (STEPPABLE_METHOD_NAME, 0, Bound::Start),
    (STEPPABLE_METHOD_NAME, 0, Bound::End),
    (ORDERING_METHOD_NAME, 0, Bound::Start),
    (ORDERING_METHOD_NAME, 1, Bound::End),
];

impl UseAfterMoveChecker<'_> {
    /// Refuses the loop stepping through the range `iter` writes, with
    /// `variable` as its loop variable, when a call it makes on a bound, a
    /// value whose release runs a drop hook, keeps that bound
    /// ([`BOUND_CALLS`]). One refusal names the first such call.
    pub(super) fn refuse_kept_range_bounds(&mut self, iter: &Expression, variable: &str) {
        let ExpressionKind::Range(start, Some(end), kind) = &iter.node else {
            return;
        };
        if matches!(kind, RangeExpressionType::IterableObject) || !self.is_resource_expr(start) {
            return;
        }
        let Some(TypeKind::Custom(type_name, _)) = self.types.get(&start.id).map(|ty| &ty.kind)
        else {
            return;
        };
        let kept = BOUND_CALLS
            .into_iter()
            .find_map(|(method, position, bound)| {
                let targets = self.resolver().method_on(type_name, method);
                let summary = self.receiver_call_summary(&targets)?;
                summary
                    .directly_escapes(position)
                    .then(|| (self.method_sink(&targets), bound))
            });
        let Some((keeper, bound)) = kept else {
            return;
        };
        let name = match bound {
            Bound::Start => named_binding(start).unwrap_or(variable),
            Bound::End => named_binding(end).unwrap_or("the end of the range"),
        };
        self.errors
            .push(kept_bound_error(name, &keeper.to_string(), iter));
    }
}

/// The refusal of a loop whose call `keeper` keeps the bound `name` the loop
/// reads again, pointing at the range `iter`.
fn kept_bound_error(name: &str, keeper: &str, iter: &Expression) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnUseOfMovedValue,
            message: format!(
                "'{name}' was consumed by '{keeper}' and cannot be used again: the loop calls \
                 '{keeper}' on it and reads it again on the next pass\n  fix: keep nothing \
                 '{keeper}' is handed, so the loop only lends it its bounds"
            ),
            help: None,
            expected: None,
            actual: None,
        },
        span: iter.span,
        source_override: None,
        repair: None,
        related: Vec::new(),
    }
}
