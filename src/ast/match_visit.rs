// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A walk reaching every `match` a run of statements holds, so a pass that
//! has decided what some arms mean can write that decision into them.
//!
//! Only the places a value is written are walked: a type, an import path and
//! a declared name hold no `match`.

use crate::ast::common::Parameter;
use crate::ast::expression::{Expression, ExpressionKind, LeftHandSideExpression};
use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{Statement, StatementKind};

/// Calls `visit` with the id and the arms of every `match` in `statements`,
/// at any depth, each `match` before the ones nested in its arms.
pub fn visit_matches_mut(
    statements: &mut [Statement],
    visit: &mut dyn FnMut(usize, &mut [MatchBranch]),
) {
    MatchWalk { visit }.statements(statements);
}

/// The state of one [`visit_matches_mut`] walk.
struct MatchWalk<'v> {
    visit: &'v mut dyn FnMut(usize, &mut [MatchBranch]),
}

impl MatchWalk<'_> {
    fn statements(&mut self, statements: &mut [Statement]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, statement: &mut Statement) {
        match &mut statement.node {
            StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Use(..)
            | StatementKind::Type(..) => {}
            StatementKind::Expression(expression) => self.expression(expression),
            StatementKind::Return(value) => self.optional(value.as_deref_mut()),
            StatementKind::Block(statements) => self.statements(statements),
            StatementKind::Variable(declarations, _) => {
                for declaration in declarations {
                    self.optional(declaration.initializer.as_deref_mut());
                }
            }
            StatementKind::If(condition, then_branch, else_branch, _) => {
                self.expression(condition);
                self.statement(then_branch);
                if let Some(else_branch) = else_branch {
                    self.statement(else_branch);
                }
            }
            StatementKind::While(condition, body, _) => {
                self.expression(condition);
                self.statement(body);
            }
            StatementKind::For(_, iterable, body)
            | StatementKind::GpuFrame(_, iterable, body)
            | StatementKind::Forall { iterable, body, .. } => {
                self.expression(iterable);
                self.statement(body);
            }
            StatementKind::GpuFrameBlock(body) => self.statement(body),
            StatementKind::FunctionDeclaration(declaration) => {
                self.parameters(&mut declaration.params);
                if let Some(body) = &mut declaration.body {
                    self.statement(body);
                }
            }
            StatementKind::RuntimeFunctionDeclaration(_, _, _, params, _, _)
            | StatementKind::IntrinsicFunctionDeclaration(_, _, params, _, _) => {
                self.parameters(params)
            }
            StatementKind::Enum(_, _, _, members, _, _)
            | StatementKind::Struct(_, _, _, members, _, _)
            | StatementKind::Trait(_, _, _, members, _, _) => self.statements(members),
            StatementKind::Class(class) => self.statements(&mut class.body),
        }
    }

    fn parameters(&mut self, parameters: &mut [Parameter]) {
        for parameter in parameters {
            self.optional(parameter.guard.as_deref_mut());
            self.optional(parameter.default_value.as_deref_mut());
        }
    }

    fn optional(&mut self, expression: Option<&mut Expression>) {
        if let Some(expression) = expression {
            self.expression(expression);
        }
    }

    fn expressions(&mut self, expressions: &mut [Expression]) {
        for expression in expressions {
            self.expression(expression);
        }
    }

    fn expression(&mut self, expression: &mut Expression) {
        let id = expression.id;
        match &mut expression.node {
            ExpressionKind::Literal(_)
            | ExpressionKind::Identifier(..)
            | ExpressionKind::Super
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..) => {}
            ExpressionKind::Binary(left, _, right)
            | ExpressionKind::Logical(left, _, right)
            | ExpressionKind::Member(left, right)
            | ExpressionKind::Index(left, right)
            | ExpressionKind::Cast(left, right) => {
                self.expression(left);
                self.expression(right);
            }
            ExpressionKind::Unary(_, operand)
            | ExpressionKind::Guard(_, operand)
            | ExpressionKind::NamedArgument(_, operand) => self.expression(operand),
            ExpressionKind::Assignment(target, _, value) => {
                self.left_hand_side(target);
                self.expression(value);
            }
            ExpressionKind::Conditional(then_value, condition, else_value, _) => {
                self.expression(then_value);
                self.expression(condition);
                self.optional(else_value.as_deref_mut());
            }
            ExpressionKind::Range(start, end, _) => {
                self.expression(start);
                self.optional(end.as_deref_mut());
            }
            ExpressionKind::Call(callee, arguments) => {
                self.expression(callee);
                self.expressions(arguments);
            }
            ExpressionKind::EnumValue(callee, arguments) => {
                self.expression(callee);
                self.expressions(arguments);
            }
            ExpressionKind::Lambda(lambda) => {
                self.parameters(&mut lambda.params);
                self.statement(&mut lambda.body);
            }
            ExpressionKind::List(items)
            | ExpressionKind::Tuple(items)
            | ExpressionKind::Set(items)
            | ExpressionKind::FormattedString(items, _) => self.expressions(items),
            ExpressionKind::Array(items, size) => {
                self.expressions(items);
                self.expression(size);
            }
            ExpressionKind::Map(entries) => {
                for (key, value) in entries {
                    self.expression(key);
                    self.expression(value);
                }
            }
            ExpressionKind::Match(subject, branches) => {
                self.expression(subject);
                self.arms(id, branches);
            }
            ExpressionKind::Block(statements, tail) => {
                self.statements(statements);
                self.expression(tail);
            }
        }
    }

    /// Visits the arms of the `match` `id`, then walks what they hold.
    fn arms(&mut self, id: usize, branches: &mut [MatchBranch]) {
        (self.visit)(id, branches);
        for branch in branches {
            self.optional(branch.guard.as_deref_mut());
            self.statement(&mut branch.body);
        }
    }

    fn left_hand_side(&mut self, target: &mut LeftHandSideExpression) {
        match target {
            LeftHandSideExpression::Identifier(target)
            | LeftHandSideExpression::Member(target)
            | LeftHandSideExpression::Index(target) => self.expression(target),
        }
    }
}
