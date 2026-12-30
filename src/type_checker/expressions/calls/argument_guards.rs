// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A parameter guard the compiler can decide at the call.
//!
//! A guard (`n int >= 0`, `d int not 0`) is checked on entry to the callee,
//! and a value it does not admit stops the program there. When the argument
//! is a constant and the guard compares it with a constant, the answer is
//! known before the program runs, so a refused constant is refused here, at
//! the argument, rather than left to stop the program. A guard on a
//! membership, or an argument computed at run time, is left to the entry
//! check.

use crate::ast::common::Parameter;
use crate::ast::literal::Literal;
use crate::ast::operator::{BinaryOp, GuardOp, UnaryOp};
use crate::ast::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Refuses `argument` for `param` when both it and the value `param`'s
    /// guard compares with are constants and the guard does not admit it.
    pub(crate) fn refuse_constant_outside_guard(
        &mut self,
        param: &Parameter,
        argument: &Expression,
        context: &Context,
    ) {
        let Some(guard) = &param.guard else {
            return;
        };
        let ExpressionKind::Guard(op, bound) = &guard.node else {
            return;
        };
        let (Some(value), Some(limit)) = (
            written_constant(argument, context),
            Self::try_eval_const_int_with_context(bound, context),
        ) else {
            return;
        };
        if admits(*op, value, limit) != Some(false) {
            return;
        }
        let bound_text = crate::ast::formatter::expression_text(bound);
        self.report_error_with_help(
            DiagnosticCode::TypArgumentOutsideGuard,
            format!(
                "the argument {value} is refused by the guard of parameter '{}': {} {} {bound_text}",
                param.name,
                param.name,
                op.requirement()
            ),
            argument.span,
            format!(
                "pass a value the guard admits, or check the value before the call and take \
                 another path when `{} {bound_text}` does not hold",
                crate::ast::formatter::helpers::guard_operator(*op)
            ),
        );
    }
}

/// The integer `expr` is whatever path reaches it: a literal, a `const`, or
/// arithmetic on them. A `let` is not read, though it holds one value: the
/// call may sit in a branch that tests it first (`if n > 0: half(n)`), which
/// a check made at the call alone can not see.
pub(crate) fn written_constant(expr: &Expression, context: &Context) -> Option<i128> {
    if let ExpressionKind::Literal(Literal::Integer(value)) = &expr.node {
        return value.as_i128();
    }
    if let ExpressionKind::Identifier(name, _) = &expr.node {
        let info = context.resolve_info(name).filter(|info| info.is_constant)?;
        let Some(Literal::Integer(value)) = &info.value else {
            return None;
        };
        return value.as_i128();
    }
    if let ExpressionKind::Unary(UnaryOp::Negate, inner) = &expr.node {
        if let ExpressionKind::Literal(Literal::Integer(value)) = &inner.node {
            return value.negated();
        }
        return written_constant(inner, context)?.checked_neg();
    }
    if let ExpressionKind::Unary(UnaryOp::Plus, inner) = &expr.node {
        return written_constant(inner, context);
    }
    let ExpressionKind::Binary(left, op, right) = &expr.node else {
        return None;
    };
    let (left, right) = (
        written_constant(left, context)?,
        written_constant(right, context)?,
    );
    if *op == BinaryOp::Add {
        return left.checked_add(right);
    }
    if *op == BinaryOp::Sub {
        return left.checked_sub(right);
    }
    if *op == BinaryOp::Mul {
        return left.checked_mul(right);
    }
    None
}

/// Whether a guard with `op` admits `value` against `limit`; `None` for a
/// membership guard, which compares with a collection rather than a number.
fn admits(op: GuardOp, value: i128, limit: i128) -> Option<bool> {
    match op {
        GuardOp::NotEqual | GuardOp::Not => Some(value != limit),
        GuardOp::LessThan => Some(value < limit),
        GuardOp::LessThanEqual => Some(value <= limit),
        GuardOp::GreaterThan => Some(value > limit),
        GuardOp::GreaterThanEqual => Some(value >= limit),
        GuardOp::In | GuardOp::NotIn => None,
    }
}
