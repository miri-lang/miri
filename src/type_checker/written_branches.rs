// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The width a conditional or a match takes when every branch is a number
//! written in the source.
//!
//! `0.25 if on else 1.0`, `SLOW if on else 1.0` with `SLOW` a `const`
//! declared without a type, and a match whose every arm yields such a number
//! each yield a number the source wrote, only not which one. Such an
//! expression is one written number. Beside an operand of a width it takes
//! that width, as a lone literal does, and every branch moves to the width
//! with it, so `x * (0.25 if on else 1.0)` with `x f32` computes at `f32`.
//! Where nothing gives it a width it takes the width a written number takes
//! on the target, so in a kernel, which holds no `float`, a conditional of
//! untyped `const`s is an `f32` as a conditional of fractions is.
//!
//! A branch takes the width only where it would alone: a branch whose value
//! already has a width, or a whole number the width cannot hold, leaves the
//! whole expression at the type its branches agreed on.

use crate::ast::types::Type;
use crate::ast::*;
use crate::type_checker::context::Context;
use crate::type_checker::expressions::types::yielded_expression;
use crate::type_checker::float_literals::width_for_target;
use crate::type_checker::TypeChecker;

/// The values the branches of `expr` yield, when it is a conditional with an
/// `else` or a match whose every arm yields one; `None` for any other
/// expression.
pub(crate) fn branch_values(expr: &Expression) -> Option<Vec<&Expression>> {
    if let ExpressionKind::Conditional(then_expr, _, Some(else_expr), _) = &expr.node {
        return Some(vec![then_expr, else_expr]);
    }
    let ExpressionKind::Match(_, branches) = &expr.node else {
        return None;
    };
    (branches.iter())
        .map(|branch| yielded_expression(&branch.body))
        .collect()
}

impl TypeChecker {
    /// The type the conditional or match `operand` takes at `width` when
    /// every branch is a number written in the source that takes it, recorded
    /// on each branch and on `operand`; `None`, with nothing recorded, for
    /// any other operand.
    pub(crate) fn branches_at_width(
        &mut self,
        operand: &Expression,
        width: &Type,
        context: &Context,
    ) -> Option<Type> {
        let values = branch_values(operand)?;
        if !self.every_value_takes_width(&values, width, context) {
            return None;
        }
        let taken = self.record_values_at_width(&values, width, context)?;
        let taken = Type::new(taken.kind, operand.span);
        self.type_table.types.insert(operand.id, taken.clone());
        Some(taken)
    }

    /// The type the branches `values` of a conditional or a match are held
    /// at where no place declares one, given the type `joined` they agree
    /// on: the width a written number takes on the target when every branch
    /// is one that takes it, recorded on each branch, else `joined`.
    pub(crate) fn written_branches_at_target(
        &mut self,
        values: &[&Expression],
        joined: Type,
        context: &Context,
    ) -> Type {
        let target = width_for_target(&joined.kind, context);
        if target == joined.kind {
            return joined;
        }
        let target = Type::new(target, joined.span);
        if !self.every_value_takes_width(values, &target, context) {
            return joined;
        }
        self.record_values_at_width(values, &target, context)
            .map_or(joined, |_| target)
    }

    /// Whether there is a branch among `values` and each one takes `width`
    /// as a number written in the source would beside an operand of that
    /// type.
    fn every_value_takes_width(
        &self,
        values: &[&Expression],
        width: &Type,
        context: &Context,
    ) -> bool {
        !values.is_empty()
            && (values.iter()).all(|value| self.takes_operand_width(value, width, context))
    }

    /// Whether `operand` takes `width` beside an operand of that type, as
    /// [`Self::number_at_width`] records it: a conditional or match when
    /// every branch does, any other operand when it is a number written in
    /// the source, of `width`'s family, whose value is one of `width`'s.
    fn takes_operand_width(&self, operand: &Expression, width: &Type, context: &Context) -> bool {
        if let Some(values) = branch_values(operand) {
            return self.every_value_takes_width(&values, width, context);
        }
        let same_family = self
            .get_type(operand.id)
            .is_some_and(|own| Self::is_float_kind(&own.kind) == Self::is_float_kind(&width.kind));
        same_family
            && self.is_written_number_at(operand, &width.kind, context)
            && self.number_literal_fits(operand, width)
    }

    /// Records each of `values` at `width`, returning the type the first
    /// takes there, or `None` when none takes it.
    fn record_values_at_width(
        &mut self,
        values: &[&Expression],
        width: &Type,
        context: &Context,
    ) -> Option<Type> {
        let mut taken = None;
        for value in values {
            let own = self
                .get_type(value.id)
                .cloned()
                .unwrap_or_else(|| width.clone());
            let adapted = self.number_at_width(value, width, &own, context);
            taken = taken.or(adapted);
        }
        taken
    }
}
