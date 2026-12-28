// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression type inference for the type checker.
//!
//! This module implements type inference for all expression kinds in Miri.
//! The main entry point is [`TypeChecker::infer_expression`], which dispatches
//! to specialized inference methods based on the expression kind.
//!
//! # Supported Expressions
//!
//! ## Literals
//! - Integer, float, string, boolean, and none literals
//!
//! ## Operators
//! - Binary: arithmetic (`+`, `-`, `*`, `/`, `%`), comparison (`<`, `>`, `==`, etc.)
//! - Logical: `and`, `or`
//! - Unary: `-`, `+`, `not`, `~`, `await`
//!
//! ## Collections
//! - Lists: `[1, 2, 3]` → `List<int>`
//! - Maps: `{"a": 1}` → `Map<string, int>`
//! - Sets: `{1, 2, 3}` → `Set<int>`
//! - Tuples: `(1, "a")` → `(int, string)`
//! - Ranges: `1..10` → `Range<int>`
//!
//! ## Access
//! - Member access: `obj.field`
//! - Index access: `list[0]`, `map["key"]`
//!
//! ## Functions
//! - Function calls with generic type inference
//! - Lambda expressions with type inference
//! - Method calls on objects
//!
//! ## Control Flow
//! - Conditional expressions: `x if cond else y`
//! - Match expressions with pattern matching
//!
//! ## Types
//! - Struct instantiation: `Point { x: 1, y: 2 }`
//! - Enum variant construction: `Ok(value)`, `Err(error)`
//! - Generic type instantiation

use crate::ast::factory as ast_factory;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    pub(crate) fn infer_unary(
        &mut self,
        op: &UnaryOp,
        operand: &Expression,
        span: Span,
        context: &mut Context,
    ) -> Type {
        // A directly-negated integer literal may reach |i64::MIN| = i64::MAX + 1
        // (i64::MIN is spelled `-9223372036854775808`). Mark it so its literal
        // range check, run when the operand is visited below, is relaxed.
        if matches!(op, UnaryOp::Negate) {
            if let ExpressionKind::Literal(Literal::Integer(_)) = &operand.node {
                self.negated_int_literals.insert(operand.id);
            }
        }

        // Check for double negation pattern (--x)
        if matches!(op, UnaryOp::Negate) {
            if let ExpressionKind::Unary(UnaryOp::Negate, _) = &operand.node {
                self.report_warning(
                    DiagnosticCode::TypUnnecessaryDoubleNegation,
                    "Unnecessary Double Negation".to_string(),
                    "Unnecessary double negation".to_string(),
                    span,
                    Some(
                        "The two negations cancel out. If this is intentional, consider simplifying to just the inner expression."
                            .to_string(),
                    ),
                );
            }
        } else if matches!(op, UnaryOp::Decrement) {
            self.report_warning(
                DiagnosticCode::TypDecrementOperatorNotSupported,
                "Decrement Operator Not Supported".to_string(),
                "Decrement operator not supported".to_string(),
                span,
                Some(
                    "`--x` is parsed as two negations (`-(-x)`), not as a decrement. Miri does not have a decrement operator — use `x = x - 1` instead."
                        .to_string(),
                ),
            );
        }

        // Validate await context: allowed outside functions or inside async functions
        if matches!(op, UnaryOp::Await) && context.in_function && !context.in_async_function {
            self.report_error(
                DiagnosticCode::TypAsyncAwait,
                "'await' can only be used in async functions or at the top level".to_string(),
                span,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        let expr_ty = self.infer_expression(operand, context);
        match self.check_unary_op_types(op, &expr_ty) {
            Ok(t) => {
                self.record_unary_requirement(op, &expr_ty, context);
                self.refuse_await(op, &expr_ty, span);
                t
            }
            Err(msg) => {
                let operator = crate::ast::formatter::helpers::unary_operator(*op);
                self.report_type_mismatch(
                    DiagnosticCode::TypTypeMismatch,
                    msg,
                    operand.span,
                    TypeSides::wanting(&format!("a type `{operator}` applies to"), &expr_ty),
                    format!("apply `{operator}` to a value of a type it is defined for"),
                );
                ast_factory::make_type(TypeKind::Error)
            }
        }
    }

    /// Refuses an `await` of a `Future`, an operand of the error type having
    /// been reported where it failed. Nothing a program writes produces a
    /// value to wait for and no backend compiles the wait: a kernel launch,
    /// the one expression typed as a `Future`, is already ordered before the
    /// copy that brings its buffer to the host. The awaited type stays the
    /// expression's type, so nothing around the `await` reports again.
    fn refuse_await(&mut self, op: &UnaryOp, operand: &Type, span: Span) {
        if !matches!(op, UnaryOp::Await) || operand.kind == TypeKind::Error {
            return;
        }
        self.report_error_with_help(
            DiagnosticCode::TypAsyncAwait,
            "'await' has nothing to wait for: no expression produces a value that can be awaited"
                .to_string(),
            span,
            "remove `await`: the copy that brings a launch's buffer to the host already waits \
             for the launch, and a call returns its value directly"
                .to_string(),
        );
    }
}
