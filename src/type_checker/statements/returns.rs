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

use crate::ast::factory::make_type;
use crate::ast::loop_exits::is_endless_loop;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

#[derive(Debug, PartialEq)]
pub(crate) enum ReturnStatus {
    None,
    Implicit,
    Explicit,
}

/// Whether a function falling off `stmt` is covered by returns already made.
fn return_status(checker: &TypeChecker, stmt: &Statement) -> ReturnStatus {
    match &stmt.node {
        StatementKind::Return(_) => ReturnStatus::Explicit,
        // Only a `return` leaves an endless loop, so the function cannot fall
        // off its end there; any other loop may finish without a value.
        StatementKind::While(..) if is_endless_loop(stmt) => ReturnStatus::Explicit,
        StatementKind::While(..) => ReturnStatus::None,
        StatementKind::Expression(expr) if checker.expression_never_ends(expr, false) => {
            ReturnStatus::Explicit
        }
        StatementKind::Expression(_) => ReturnStatus::Implicit,
        StatementKind::Block(stmts) => {
            for (i, s) in stmts.iter().enumerate() {
                let status = return_status(checker, s);
                if status == ReturnStatus::Explicit {
                    return ReturnStatus::Explicit;
                }
                if i == stmts.len() - 1 && status == ReturnStatus::Implicit {
                    return ReturnStatus::Implicit;
                }
            }
            ReturnStatus::None
        }
        StatementKind::If(_, then_block, else_block, _) => {
            if let Some(else_stmt) = else_block {
                let then_status = return_status(checker, then_block);
                let else_status = return_status(checker, else_stmt);

                match (then_status, else_status) {
                    (ReturnStatus::Explicit, ReturnStatus::Explicit) => ReturnStatus::Explicit,
                    (ReturnStatus::None, _) | (_, ReturnStatus::None) => ReturnStatus::None,
                    _ => ReturnStatus::Implicit,
                }
            } else {
                ReturnStatus::None
            }
        }
        // All other statement kinds (Variable, For, Break, Continue, FunctionDeclaration,
        // Struct, Enum, Class, Trait, Type, RuntimeFunctionDeclaration, Use, Empty)
        // do not contribute to return status analysis.
        StatementKind::Variable(_, _)
        | StatementKind::For(_, _, _)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(_, _, _)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::Type(_, _)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _)
        | StatementKind::Use(_, _)
        | StatementKind::Empty => ReturnStatus::None,
    }
}

impl TypeChecker {
    /// Whether a function falling off `stmt` is covered by returns already made.
    pub(crate) fn check_returns(&self, stmt: &Statement) -> ReturnStatus {
        return_status(self, stmt)
    }

    /// Whether control can never reach the end of `stmt`: it returns, leaves
    /// its loop, runs an endless loop, or calls a function that never comes
    /// back on every path. Any other loop is counted as finishing, since its
    /// condition or a `break` inside it would end it.
    pub(crate) fn statement_never_finishes(&self, stmt: &Statement) -> bool {
        match &stmt.node {
            StatementKind::Return(_) | StatementKind::Break | StatementKind::Continue => true,
            StatementKind::While(..) if is_endless_loop(stmt) => true,
            StatementKind::Block(stmts) => stmts.iter().any(|s| self.statement_never_finishes(s)),
            StatementKind::If(_, then_block, Some(else_block), _) => {
                self.statement_never_finishes(then_block)
                    && self.statement_never_finishes(else_block)
            }
            StatementKind::Expression(expr) => self.expression_never_ends(expr, true),
            StatementKind::If(_, _, None, _)
            | StatementKind::While(_, _, _)
            | StatementKind::Variable(_, _)
            | StatementKind::For(_, _, _)
            | StatementKind::Forall { .. }
            | StatementKind::GpuFrame(_, _, _)
            | StatementKind::GpuFrameBlock(_)
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Struct(_, _, _, _, _, _)
            | StatementKind::Enum(_, _, _, _, _, _)
            | StatementKind::Class(_)
            | StatementKind::Trait(..)
            | StatementKind::Type(_, _)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _)
            | StatementKind::Use(_, _)
            | StatementKind::Empty => false,
        }
    }

    /// Whether `expr` never yields control back: every path through it calls a
    /// function that does not return, or, for a `match`, leaves through its
    /// arms. `counts_jumps` also accepts `break` and `continue` as leaving,
    /// which stay inside the function and so do not satisfy a return.
    pub(crate) fn expression_never_ends(&self, expr: &Expression, counts_jumps: bool) -> bool {
        let leaves = |stmt: &Statement| {
            if counts_jumps {
                self.statement_never_finishes(stmt)
            } else {
                self.check_returns(stmt) == ReturnStatus::Explicit
            }
        };
        if let ExpressionKind::Match(_, branches) = &expr.node {
            return !branches.is_empty() && branches.iter().all(|branch| leaves(&branch.body));
        }
        if let ExpressionKind::Call(callee, _) = &expr.node {
            return self.callee_never_returns(callee);
        }
        if let ExpressionKind::Conditional(then_expr, _, Some(else_expr), _) = &expr.node {
            return self.expression_never_ends(then_expr, counts_jumps)
                && self.expression_never_ends(else_expr, counts_jumps);
        }
        if let ExpressionKind::Block(stmts, last) = &expr.node {
            return stmts.iter().any(leaves) || self.expression_never_ends(last, counts_jumps);
        }
        false
    }

    pub(crate) fn resolve_implicit_return_type(&self, stmt: &Statement) -> Option<Type> {
        match &stmt.node {
            StatementKind::Expression(expr) => self.get_type(expr.id).cloned(),
            StatementKind::Block(stmts) => {
                if let Some(last) = stmts.last() {
                    self.resolve_implicit_return_type(last)
                } else {
                    None
                }
            }
            StatementKind::If(_, then_block, else_block, _) => {
                let t1 = self.resolve_implicit_return_type(then_block);
                let t2 = if let Some(else_stmt) = else_block {
                    self.resolve_implicit_return_type(else_stmt)
                } else {
                    None
                };

                match (t1, t2) {
                    (Some(a), Some(_)) => Some(a), // Assume compatible
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn register_implicit_main_return(
        &mut self,
        name: &str,
        expr_type: Type,
        context: &mut Context,
    ) {
        if context.return_types.pop().is_some() {
            let last = expr_type.clone();
            context.return_types.push(last);
        }

        // Update global symbol as well
        if let Some(info) = self.type_table.global_scope.get_mut(name) {
            if let TypeKind::Function(func_data) = &info.ty.kind {
                let type_expr = crate::ast::factory::type_expr_non_null(expr_type.clone());
                self.type_table
                    .types
                    .insert(type_expr.id, expr_type.clone());

                info.ty = make_type(TypeKind::Function(Box::new(FunctionTypeData {
                    generics: func_data.generics.clone(),
                    params: func_data.params.clone(),
                    return_type: Some(Box::new(type_expr)),
                })));
            }
        }
    }
}

/// Collects the statements in tail position within a statement.
///
/// Tail position means:
/// - For a block, the last statement only (recursively into its tail).
/// - For an if/else with both branches, both branches' tails recursively.
/// - For an if without else, no tail (cannot produce a value).
/// - For other statements (loops, declarations, etc.), no tail.
///
/// This walk identifies which statements can produce implicit return values.
/// It must stay consistent with `check_returns` about what counts as value-producing.
pub(crate) fn collect_tail_statements<'a>(stmt: &'a Statement, out: &mut Vec<&'a Statement>) {
    match &stmt.node {
        StatementKind::Expression(_) => {
            out.push(stmt);
        }
        StatementKind::If(_cond, then_stmt, Some(else_stmt), _if_type) => {
            collect_tail_statements(then_stmt, out);
            collect_tail_statements(else_stmt, out);
        }
        StatementKind::Block(stmts) => {
            if let Some(last_stmt) = stmts.last() {
                collect_tail_statements(last_stmt, out);
            }
        }
        // All other statement kinds do not contribute to tail statement analysis.
        StatementKind::Return(_)
        | StatementKind::While(_, _, _)
        | StatementKind::If(_, _, None, _)
        | StatementKind::Variable(_, _)
        | StatementKind::For(_, _, _)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(_, _, _)
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::Type(_, _)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _)
        | StatementKind::Use(_, _)
        | StatementKind::Empty => {}
    }
}

/// Collects the spans of expression statements in tail position within a statement.
///
/// Tail position means:
/// - For a block, the last statement only (recursively into its tail).
/// - For an if/else with both branches, both branches' tails recursively.
/// - For an if without else, no tail (cannot produce a value).
/// - For other statements (loops, declarations, etc.), no tail.
///
/// When an expression statement is in tail position, its span is collected so that
/// the must_use check can exempt it (the value is implicitly returned, not discarded).
/// This must stay consistent with `check_returns` about what counts as value-producing.
pub(crate) fn collect_tail_expression_spans(stmt: &Statement, out: &mut Vec<Span>) {
    let mut tail_stmts = Vec::new();
    collect_tail_statements(stmt, &mut tail_stmts);
    for tail_stmt in tail_stmts {
        out.push(tail_stmt.span);
    }
}
