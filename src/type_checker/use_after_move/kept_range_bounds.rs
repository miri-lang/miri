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
//!
//! A range value (`for d in r`) lends its bounds as `r.start..r.end` does,
//! and is refused the same way. Bounds of a type open in a body compiled
//! once per copy are refused at each copy whose type's method keeps them
//! ([`OpenRefusal`]).

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::ast::type_arguments::argument_type;
use crate::ast::types::{
    range_element_expression, Type, TypeKind, ORDERING_METHOD_NAME, RANGE_END_FIELD,
    RANGE_START_FIELD, STEPPABLE_METHOD_NAME,
};
use crate::diagnostics::DiagnosticCode;
use crate::error::type_error::{TypeError, TypeErrorKind};

use super::super::open_consumption::{OpenHandOff, OpenRefusal};
use super::{named_binding, place_spelling, UseAfterMoveChecker};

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

/// The bounds of the range a stepping loop walks: the type of each, and the
/// names a refusal calls the start and the end by.
struct SteppedBounds<'e> {
    element: &'e Type,
    start: String,
    end: String,
}

impl SteppedBounds<'_> {
    /// The name a refusal calls `bound` by.
    fn name(&self, bound: Bound) -> &str {
        match bound {
            Bound::Start => &self.start,
            Bound::End => &self.end,
        }
    }
}

impl<'a> UseAfterMoveChecker<'a> {
    /// Refuses the loop stepping through the range `iter` walks, with
    /// `variable` as its loop variable, when a call it makes on a bound, a
    /// value whose release runs a drop hook, keeps that bound
    /// ([`BOUND_CALLS`]). One refusal names the first such call; a bound of
    /// an open type is refused at each copy whose type's method keeps it.
    pub(super) fn refuse_kept_range_bounds(&mut self, iter: &Expression, variable: &str) {
        let Some(bounds) = self.stepped_bounds(iter, variable) else {
            return;
        };
        let open = (self.open_body.as_ref())
            .and_then(|body| body.parameter_of(&bounds.element.kind, self.type_definitions));
        match open {
            Some(parameter) => self.refuse_open_kept_bounds(&bounds, &parameter, iter),
            None => self.refuse_kept_bounds(&bounds, iter),
        }
    }

    /// The bounds of the range `iter` walks when the loop steps through it:
    /// a range written in the header, or a range value, whose bounds are
    /// named as its fields when it names a place.
    fn stepped_bounds(&self, iter: &Expression, variable: &str) -> Option<SteppedBounds<'a>> {
        let ExpressionKind::Range(first, end, kind) = &iter.node else {
            return None;
        };
        let types = self.types;
        match (kind, end) {
            (RangeExpressionType::Exclusive | RangeExpressionType::Inclusive, Some(end)) => {
                Some(SteppedBounds {
                    element: types.get(&first.id)?,
                    start: named_binding(first).unwrap_or(variable).to_string(),
                    end: named_binding(end).unwrap_or(UNNAMED_END).to_string(),
                })
            }
            (RangeExpressionType::Exclusive | RangeExpressionType::Inclusive, None) => None,
            (RangeExpressionType::IterableObject, _) => {
                let range = types.get(&first.id)?;
                let element = argument_type(range_element_expression(&range.kind)?)?;
                let place = place_spelling(first);
                let field = |field: &str| place.as_ref().map(|place| format!("{place}.{field}"));
                Some(SteppedBounds {
                    element,
                    start: field(RANGE_START_FIELD).unwrap_or_else(|| variable.to_string()),
                    end: field(RANGE_END_FIELD).unwrap_or_else(|| UNNAMED_END.to_string()),
                })
            }
        }
    }

    /// Refuses the loop over `bounds`, pointing at `iter`, when they are
    /// values whose release runs a drop hook and the first call of
    /// [`BOUND_CALLS`] that keeps its bound does.
    fn refuse_kept_bounds(&mut self, bounds: &SteppedBounds<'_>, iter: &Expression) {
        if !self.resources.holds(&bounds.element.kind) {
            return;
        }
        let TypeKind::Custom(type_name, _) = &bounds.element.kind else {
            return;
        };
        let kept = BOUND_CALLS
            .into_iter()
            .find_map(|(method, position, bound)| {
                let targets = self.resolver().method_on(type_name, method);
                let summary = self.receiver_call_summary(&targets)?;
                summary
                    .directly_escapes(position)
                    .then(|| (self.method_sink(&targets, position), bound))
            });
        if let Some((keeper, bound)) = kept {
            let named = (keeper.to_string(), keeper.callee.to_string());
            let error = kept_bound_error(bounds.name(bound), (&named.0, &named.1), iter);
            self.errors.push(error);
        }
    }

    /// Records, for each call of [`BOUND_CALLS`], the refusal of the loop
    /// over `bounds`, values of the open type `parameter`, pointing at
    /// `iter`, at the copies whose type's method keeps the bound it is
    /// handed: the first such call is reported, naming the copy.
    fn refuse_open_kept_bounds(
        &mut self,
        bounds: &SteppedBounds<'_>,
        parameter: &str,
        iter: &Expression,
    ) {
        let Some(body) = self.open_body.clone() else {
            return;
        };
        let refusals = BOUND_CALLS.map(|(method, operand, bound)| {
            let keeper = format!("{parameter}.{method}");
            OpenRefusal {
                error: kept_bound_error(bounds.name(bound), (&keeper, &keeper), iter),
                body: body.clone(),
                parameter: parameter.to_string(),
                handed_to: Some(OpenHandOff {
                    method: method.to_string(),
                    operand,
                    argument_of: None,
                }),
            }
        });
        self.open_refusals.extend(refusals);
    }
}

/// The name a refusal calls the end of a range by when no binding names it.
const UNNAMED_END: &str = "the end of the range";

/// The refusal of a loop whose call `called`, named `keeper` for what keeps
/// it, keeps the bound `name` the loop reads again, pointing at the range
/// `iter`.
fn kept_bound_error(name: &str, (keeper, called): (&str, &str), iter: &Expression) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnUseOfMovedValue,
            message: format!(
                "'{name}' was consumed by '{keeper}' and cannot be used again: the loop calls \
                 '{called}' on it and reads it again on the next pass\n  fix: keep nothing \
                 '{called}' is handed, so the loop only lends it its bounds"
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
