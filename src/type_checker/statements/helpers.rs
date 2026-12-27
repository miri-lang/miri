// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statement type checking for the type checker.
//!
//! This module implements type checking for all statement kinds in Miri.
//! The main entry point is [`TypeChecker::check_statement`], which validates
//! statements and registers type information in the context.
//!
//! # Supported Statements
//!
//! ## Declarations
//! - Variable declarations: `let x = 1`, `var y: int = 2`
//! - Function declarations with generics and return type validation
//! - Struct, enum, class, and trait definitions
//! - Type aliases
//!
//! ## Control Flow
//! - If/else statements with condition type checking
//! - While loops (including forever loops)
//! - For loops with iterator type inference
//! - Match statements with exhaustiveness checking
//! - Return statements with type compatibility validation
//!
//! ## Expressions
//! - Expression statements (side effects)
//! - Assignment validation
//!
//! ## Type Definitions
//! - Structs with fields and generic parameters
//! - Enums with variants and associated values
//! - Classes with fields, methods, and inheritance
//! - Traits with method signatures
//!
//! # Return Type Analysis
//!
//! The module includes return status analysis (`check_returns`) to determine:
//! - Whether all code paths return a value
//! - Implicit vs explicit returns
//! - Return type compatibility

use crate::ast::types::Type;
use crate::ast::*;
use crate::type_checker::int_literals::{is_integer_width, literal_fits_width};
use crate::type_checker::TypeChecker;

impl TypeChecker {
    pub(crate) fn check_integer_list_literal(
        &self,
        elements: &[Expression],
        target_type: &Type,
    ) -> bool {
        is_integer_width(&target_type.kind)
            && elements.iter().all(|element| {
                matches!(
                    &element.node,
                    ExpressionKind::Literal(Literal::Integer(value))
                        if literal_fits_width(value, &target_type.kind)
                )
            })
    }

    /// Checks if a statement (typically a method body) contains a call to `super.init()`
    /// on **all** code paths — i.e., the call is guaranteed to execute regardless of
    /// runtime conditions.
    ///
    /// Rules:
    /// - Block: guaranteed if any statement in the block is guaranteed (short-circuits).
    /// - `if`/`else`: guaranteed only when **both** branches guarantee the call.
    ///   An `if` without an `else` is **not** guaranteed (the else path skips it).
    /// - `while`/`for`/`until`/`do-while`: never guaranteed — the loop body may not
    ///   execute at all (zero iterations).
    /// - Expression statement: guaranteed when the expression itself is `super.init(…)`.
    pub(crate) fn contains_super_init_call(&self, stmt: &Statement) -> bool {
        match &stmt.node {
            StatementKind::Block(stmts) => stmts.iter().any(|s| self.contains_super_init_call(s)),
            StatementKind::Expression(expr) => self.expression_contains_super_init(expr),
            StatementKind::Return(opt_expr) => opt_expr
                .as_ref()
                .is_some_and(|e| self.expression_contains_super_init(e)),
            StatementKind::If(cond, then_branch, else_branch, _) => {
                // If the condition expression is super.init() itself (unusual but possible).
                if self.expression_contains_super_init(cond) {
                    return true;
                }
                // super.init() is guaranteed only when BOTH the then-branch and the
                // else-branch call it. A missing else means the call is skipped on that path.
                let then_has = self.contains_super_init_call(then_branch);
                let else_has = else_branch
                    .as_ref()
                    .is_some_and(|e| self.contains_super_init_call(e));
                then_has && else_has
            }
            // Loop bodies are not guaranteed to execute (zero iterations possible).
            // Only a super.init() in the loop condition expression itself is guaranteed.
            StatementKind::While(cond, _body, _) => self.expression_contains_super_init(cond),
            StatementKind::For(_, iter, _body) | StatementKind::GpuFrame(_, iter, _body) => {
                self.expression_contains_super_init(iter)
            }
            StatementKind::Forall { iterable, .. } => self.expression_contains_super_init(iterable),
            StatementKind::Variable(decls, _) => decls.iter().any(|d| {
                d.initializer
                    .as_ref()
                    .is_some_and(|e| self.expression_contains_super_init(e))
            }),
            _ => false,
        }
    }

    /// Checks if an expression contains a call to super.init()
    #[allow(clippy::only_used_in_recursion)]
    pub(crate) fn expression_contains_super_init(&self, expr: &Expression) -> bool {
        match &expr.node {
            ExpressionKind::Call(callee, _args) => {
                // Check if callee is super.init
                if let ExpressionKind::Member(obj, prop) = &callee.node {
                    if matches!(obj.node, ExpressionKind::Super) {
                        if let ExpressionKind::Identifier(name, _) = &prop.node {
                            if name == "init" {
                                return true;
                            }
                        }
                    }
                }
                false
            }
            // Binary is (left, op, right)
            ExpressionKind::Binary(left, _op, right)
            | ExpressionKind::Logical(left, _op, right) => {
                self.expression_contains_super_init(left)
                    || self.expression_contains_super_init(right)
            }
            ExpressionKind::Unary(_, operand) => self.expression_contains_super_init(operand),
            ExpressionKind::Member(obj, _) => self.expression_contains_super_init(obj),
            _ => false,
        }
    }
}
