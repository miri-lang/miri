// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which loops never finish.
//!
//! A loop whose condition is a constant that never stops it (`forever`,
//! `while true`, `do … while true`, `until false`) and whose body holds no
//! `break` of its own runs until something leaves the function: a `return`, or
//! a call that does not come back. Control never reaches the statement after
//! it, so a function ending in one needs no value after it.
//!
//! A `while let` is parsed as a `forever` whose body breaks when the pattern
//! stops matching, so it is never endless.
//!
//! A `break` belongs to the innermost loop around it. One inside a nested
//! loop's body leaves that loop, and one inside a lambda, a nested
//! declaration or a kernel body (`forall`, `gpu frame`) cannot reach the loop
//! at all; none of those count. Every other `break` in the body, however deep
//! in a `match` arm or a block expression, leaves the loop.

use crate::ast::expression::{Expression, ExpressionKind, LeftHandSideExpression};
use crate::ast::literal::Literal;
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration, WhileStatementType};

/// Whether `stmt` is a loop that only a `return` (or a call that never comes
/// back) leaves: its condition never stops it and no `break` leaves it.
pub fn is_endless_loop(stmt: &Statement) -> bool {
    let StatementKind::While(condition, body, form) = &stmt.node else {
        return false;
    };
    condition_never_stops(condition, form) && !breaks_out_of(body)
}

/// Whether a loop of `form` testing `condition` repeats on every pass, so
/// that only a jump out of its body ends it.
pub fn condition_never_stops(condition: &Expression, form: &WhileStatementType) -> bool {
    let repeats_on = match form {
        WhileStatementType::Forever => return true,
        WhileStatementType::While | WhileStatementType::DoWhile => true,
        WhileStatementType::Until | WhileStatementType::DoUntil => false,
    };
    matches!(&condition.node, ExpressionKind::Literal(Literal::Boolean(value)) if *value == repeats_on)
}

/// Whether a `break` in `body` leaves the loop `body` belongs to.
fn breaks_out_of(body: &Statement) -> bool {
    statement(body)
}

fn statement(stmt: &Statement) -> bool {
    match &stmt.node {
        StatementKind::Break => true,
        StatementKind::Block(stmts) => stmts.iter().any(statement),
        StatementKind::Expression(expr) => expression(expr),
        StatementKind::Return(value) => value.as_deref().is_some_and(expression),
        StatementKind::Variable(decls, _) => initializers(decls),
        StatementKind::If(cond, then_branch, else_branch, _) => {
            expression(cond)
                || statement(then_branch)
                || else_branch.as_deref().is_some_and(statement)
        }
        // A nested loop's own body breaks out of that loop, not this one; its
        // header runs as part of this loop's pass.
        StatementKind::While(cond, _, _) => expression(cond),
        StatementKind::For(decls, iterable, _) => initializers(decls) || expression(iterable),
        StatementKind::Forall { iterable, .. } => expression(iterable),
        StatementKind::GpuFrame(_, frame, _) => expression(frame),
        StatementKind::Empty
        | StatementKind::Continue
        | StatementKind::GpuFrameBlock(_)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Use(..)
        | StatementKind::Type(..)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => false,
    }
}

fn initializers(decls: &[VariableDeclaration]) -> bool {
    decls
        .iter()
        .any(|decl| decl.initializer.as_deref().is_some_and(expression))
}

/// Reach the statements an expression carries: a `match` arm's body and a
/// block expression's statements. Everything else only holds expressions.
fn expression(expr: &Expression) -> bool {
    match &expr.node {
        ExpressionKind::Match(subject, branches) => {
            expression(subject)
                || branches.iter().any(|branch| {
                    branch.guard.as_deref().is_some_and(expression) || statement(&branch.body)
                })
        }
        ExpressionKind::Block(stmts, tail) => stmts.iter().any(statement) || expression(tail),
        ExpressionKind::Binary(lhs, _, rhs)
        | ExpressionKind::Logical(lhs, _, rhs)
        | ExpressionKind::Member(lhs, rhs)
        | ExpressionKind::Index(lhs, rhs)
        | ExpressionKind::StructMember(lhs, rhs) => expression(lhs) || expression(rhs),
        ExpressionKind::Unary(_, operand)
        | ExpressionKind::Guard(_, operand)
        | ExpressionKind::NamedArgument(_, operand)
        | ExpressionKind::Cast(operand, _) => expression(operand),
        ExpressionKind::Assignment(target, _, value) => {
            assignment_target(target) || expression(value)
        }
        ExpressionKind::Conditional(then_value, cond, else_value, _) => {
            expression(then_value)
                || expression(cond)
                || else_value.as_deref().is_some_and(expression)
        }
        ExpressionKind::Range(start, end, _) => {
            expression(start) || end.as_deref().is_some_and(expression)
        }
        ExpressionKind::Call(callee, args) => expression(callee) || args.iter().any(expression),
        ExpressionKind::EnumValue(callee, args) => {
            expression(callee) || args.iter().any(expression)
        }
        ExpressionKind::List(elems)
        | ExpressionKind::Tuple(elems)
        | ExpressionKind::Set(elems)
        | ExpressionKind::FormattedString(elems, _)
        | ExpressionKind::Array(elems, _) => elems.iter().any(expression),
        ExpressionKind::Map(entries) => entries
            .iter()
            .any(|(key, value)| expression(key) || expression(value)),
        ExpressionKind::Lambda(_)
        | ExpressionKind::Type(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::Literal(_)
        | ExpressionKind::Identifier(..)
        | ExpressionKind::Super => false,
    }
}

fn assignment_target(target: &LeftHandSideExpression) -> bool {
    match target {
        LeftHandSideExpression::Identifier(expr)
        | LeftHandSideExpression::Member(expr)
        | LeftHandSideExpression::Index(expr) => expression(expr),
    }
}
