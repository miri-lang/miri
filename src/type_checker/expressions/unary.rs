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
use crate::ast::formatter::expression_text;
use crate::ast::types::{common_numeric_type, is_signed_number, Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::{spelled, spelled_kind};
use crate::type_checker::operators::vector_shape;
use crate::type_checker::type_mismatch::{binds_tighter_than_a_cast, TypeSides};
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

        self.warn_about_repeated_minus(op, operand, span);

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
        if self.refuse_unsigned_negation(op, operand, &expr_ty, context) {
            return ast_factory::make_type(TypeKind::Error);
        }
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

    /// Warns where a program writes two minus signs: `-(-x)`, whose negations
    /// cancel, and `--x`, which reads as a decrement Miri does not have.
    fn warn_about_repeated_minus(&mut self, op: &UnaryOp, operand: &Expression, span: Span) {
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
    }

    /// Refuses `-` on an unsigned operand, a scalar or a vector of unsigned
    /// components, and answers whether it did. The type holds no negative
    /// number, so the negation has a value only at zero and would stop every
    /// other run. A negated literal is a number written with its sign, and its
    /// range is the literal's to judge.
    ///
    /// Judged here rather than in [`check_unary_op_types`](Self::check_unary_op_types),
    /// which a generic body's instantiation replays: what an unsigned
    /// instantiation of a negating body owes is not decided by this rule.
    fn refuse_unsigned_negation(
        &mut self,
        op: &UnaryOp,
        operand: &Expression,
        operand_ty: &Type,
        context: &Context,
    ) -> bool {
        if *op != UnaryOp::Negate || matches!(operand.node, ExpressionKind::Literal(_)) {
            return false;
        }
        let shape = vector_shape(operand_ty);
        let component = shape.map_or(&operand_ty.kind, |(_, component)| component);
        if is_signed_number(component) != Some(false) {
            return false;
        }
        let text = expression_text(operand);
        let written = WrittenNegation {
            operand: &text,
            parenthesize: !binds_tighter_than_a_cast(operand),
            component,
            is_vector: shape.is_some(),
            on_device: context.is_device_code(),
        };
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "Cannot negate an unsigned value: `{text}` is `{}`, which holds no negative number",
                spelled(operand_ty)
            ),
            operand.span,
            TypeSides::wanting("a signed number", operand_ty),
            written.help(),
        );
        true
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

/// A refused negation of an unsigned value, as its help spells the repairs.
struct WrittenNegation<'a> {
    /// The operand as the program wrote it.
    operand: &'a str,
    /// Whether the operand needs parentheses to be read whole by a cast, an
    /// operator or a field access written after it.
    parenthesize: bool,
    /// The unsigned type negated: the operand's, or its components'.
    component: &'a TypeKind,
    is_vector: bool,
    on_device: bool,
}

impl WrittenNegation<'_> {
    /// The forms that mean something: the two's-complement negation, where
    /// the wrapping operations take the type, and the negation at a signed type
    /// that holds the value. A vector is negated component by component, so
    /// its help writes them for its first component.
    fn help(&self) -> String {
        let (argument, operand) = self.spellings();
        let signed = format!(
            "negate it at a signed type: `-({operand} as {})`",
            self.signed_type()
        );
        let repairs = if self.has_wrapping_operations() {
            format!(
                "for the two's-complement negation write `wrapping_sub(0, {argument})` from \
                 `system.math`, as in `{operand} & wrapping_sub(0, {argument})` for the lowest \
                 set bit, or {signed}"
            )
        } else {
            signed
        };
        if self.is_vector {
            format!("a vector is negated component by component; {repairs}")
        } else {
            repairs
        }
    }

    /// The value the repairs negate, spelled as an argument and as the operand
    /// of a cast or an operator: the operand itself, or its first component.
    fn spellings(&self) -> (String, String) {
        let whole = if self.parenthesize {
            format!("({})", self.operand)
        } else {
            self.operand.to_string()
        };
        if self.is_vector {
            let component = format!("{whole}.x");
            (component.clone(), component)
        } else {
            (self.operand.to_string(), whole)
        }
    }

    /// The narrowest signed type that holds every value of the component, on
    /// the host; the device's widest signed integer in kernel code.
    fn signed_type(&self) -> String {
        let signed = if self.on_device {
            TypeKind::I32
        } else {
            common_numeric_type(self.component, &TypeKind::I8).unwrap_or(TypeKind::I128)
        };
        spelled_kind(&signed)
    }

    /// Whether `wrapping_sub` takes the component type: the wrapping
    /// operations stop at 64 bits.
    fn has_wrapping_operations(&self) -> bool {
        *self.component != TypeKind::U128
    }
}
