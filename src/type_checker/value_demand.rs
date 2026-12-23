// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one rule for where a value must exist.
//!
//! A call that returns nothing has the type `void` and leaves no bytes behind,
//! so an expression that reads such a result has nothing to read. The operands
//! each expression form reads are listed once, in
//! [`for_each_value_operand`]; the forms that read a value without being an
//! expression's operand (a binding's initializer, a returned value) call
//! [`TypeChecker::demand_value`] themselves. An empty literal such as `{}` is
//! typed `Map<void, void>`, which is a value and does not trip the rule.

use super::diagnostics::spelled;
use super::expressions::types::{yielded_expression, yielded_span};
use super::type_mismatch::TypeSides;
use super::TypeChecker;
use crate::ast::factory::make_type;
use crate::ast::operator::BinaryOp;
use crate::ast::types::TypeKind;
use crate::ast::{Expression, ExpressionKind, Statement, StatementKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;

/// Calls `visit` on every operand `kind` reads as a value. A form's other
/// children are named here too, so a new form has to say what it reads.
fn for_each_value_operand<'a>(kind: &'a ExpressionKind, visit: &mut impl FnMut(&'a Expression)) {
    match kind {
        ExpressionKind::Binary(left, _, right)
        | ExpressionKind::Logical(left, _, right)
        | ExpressionKind::Index(left, right) => {
            visit(left);
            visit(right);
        }
        ExpressionKind::Unary(_, operand)
        | ExpressionKind::Cast(operand, _)
        | ExpressionKind::Member(operand, _)
        | ExpressionKind::Match(operand, _)
        | ExpressionKind::Assignment(_, _, operand) => visit(operand),
        ExpressionKind::Range(start, end, _) => {
            visit(start);
            if let Some(end) = end {
                visit(end);
            }
        }
        ExpressionKind::Call(_, operands)
        | ExpressionKind::EnumValue(_, operands)
        | ExpressionKind::List(operands)
        | ExpressionKind::Set(operands)
        | ExpressionKind::Tuple(operands)
        | ExpressionKind::Array(operands, _)
        | ExpressionKind::FormattedString(operands, _) => operands.iter().for_each(visit),
        ExpressionKind::Map(entries) => entries.iter().for_each(|(key, value)| {
            visit(key);
            visit(value);
        }),
        ExpressionKind::Conditional(_, condition, _, _) => visit(condition),
        ExpressionKind::Literal(_)
        | ExpressionKind::Identifier(_, _)
        | ExpressionKind::Guard(_, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::Lambda(_)
        | ExpressionKind::NamedArgument(_, _)
        | ExpressionKind::Super
        | ExpressionKind::Block(_, _) => {}
    }
}

impl TypeChecker {
    /// Refuses every operand `expr` reads that produces no value. The default
    /// of a `??` that never finishes supplies nothing to read, as a branch of
    /// an `if` that never finishes supplies nothing, and needs no value.
    pub(crate) fn demand_value_operands(&mut self, expr: &Expression) {
        let unread = if let ExpressionKind::Logical(_, BinaryOp::NullCoalesce, default) = &expr.node
        {
            self.coalesce_default_never_finishes(default)
                .then_some(default.id)
        } else {
            None
        };
        for_each_value_operand(&expr.node, &mut |operand| {
            if unread != Some(operand.id) {
                self.demand_value(operand);
            }
        });
    }

    /// Refuses `value` when it, or a branch that can supply it, produces no
    /// value. Each branch is examined because a branch returning nothing is
    /// skipped when the type of the whole `if` or `match` is worked out. A
    /// branch that can never finish supplies nothing to read and needs no
    /// value, but one branch must supply a value for the whole to have a type.
    pub(crate) fn demand_value(&mut self, value: &Expression) {
        match &value.node {
            ExpressionKind::Conditional(then_branch, _, Some(else_branch), _) => {
                let finishing: Vec<&Expression> = [&**then_branch, &**else_branch]
                    .into_iter()
                    .filter(|branch| !self.expression_never_ends(branch, true))
                    .collect();
                self.demand_some_branch(finishing.is_empty(), value);
                finishing
                    .into_iter()
                    .for_each(|branch| self.demand_value(branch));
            }
            ExpressionKind::Match(_, branches) => {
                let finishing: Vec<&Statement> = branches
                    .iter()
                    .map(|branch| &*branch.body)
                    .filter(|body| !self.statement_never_finishes(body))
                    .collect();
                self.demand_some_branch(finishing.is_empty(), value);
                finishing.into_iter().for_each(|body| self.demand_arm(body));
            }
            ExpressionKind::Block(_, last) | ExpressionKind::NamedArgument(_, last) => {
                self.demand_value(last);
            }
            ExpressionKind::Conditional(_, _, None, _)
            | ExpressionKind::Literal(_)
            | ExpressionKind::Identifier(_, _)
            | ExpressionKind::Binary(_, _, _)
            | ExpressionKind::Logical(_, _, _)
            | ExpressionKind::Unary(_, _)
            | ExpressionKind::Assignment(_, _, _)
            | ExpressionKind::Range(_, _, _)
            | ExpressionKind::Guard(_, _)
            | ExpressionKind::Member(_, _)
            | ExpressionKind::Index(_, _)
            | ExpressionKind::Call(_, _)
            | ExpressionKind::ImportPath(_, _)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::EnumValue(_, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::Lambda(_)
            | ExpressionKind::List(_)
            | ExpressionKind::Array(_, _)
            | ExpressionKind::Map(_)
            | ExpressionKind::Tuple(_)
            | ExpressionKind::Set(_)
            | ExpressionKind::FormattedString(_, _)
            | ExpressionKind::Super
            | ExpressionKind::Cast(_, _) => {
                self.refuse_void_value(value);
            }
        }
    }

    /// Refuses an `if` or `match` read as a value when no branch can finish:
    /// the others are what give the whole expression its type.
    fn demand_some_branch(&mut self, every_branch_leaves: bool, value: &Expression) {
        if every_branch_leaves {
            self.report_no_value(value.span);
        }
    }

    /// Demands a value of a `match` arm `body` that can finish: the expression
    /// it ends on, else each branch that can finish of the `if` with an `else`
    /// it ends on, else a refusal at the statement it ends on.
    fn demand_arm(&mut self, body: &Statement) {
        match yielded_expression(body) {
            Some(yielded) => self.demand_value(yielded),
            None => self.demand_if_branches(body),
        }
    }

    /// Demands a value of each branch that can finish of the `if` with an
    /// `else` that `body` ends on, or refuses the statement it ends on.
    fn demand_if_branches(&mut self, body: &Statement) {
        let StatementKind::If(_, then_block, Some(else_block), _) = &last_statement(body).node
        else {
            return self.report_no_value(yielded_span(body));
        };
        let finishing: Vec<&Statement> = [&**then_block, &**else_block]
            .into_iter()
            .filter(|branch| !self.statement_never_finishes(branch))
            .collect();
        finishing
            .into_iter()
            .for_each(|branch| self.demand_if_branch(branch));
    }

    /// Demands a value of one branch of an `if` statement read as a value. A
    /// branch ending on an assignment is refused: the `if` statement's type
    /// leaves it out, as an assignment there yields nothing a reader can take.
    // TODO: the same `if` read elsewhere escapes this rule: bound by `let` it
    // binds a `void` unrefused, and ending a function that returns `int` it
    // returns the assigned value. One rule for every place an `if` is read
    // needs deciding first, as the function-tail form compiles today.
    fn demand_if_branch(&mut self, branch: &Statement) {
        match yielded_expression(branch) {
            Some(
                assignment @ Expression {
                    node: ExpressionKind::Assignment(..),
                    ..
                },
            ) => self.report_assignment_yields_no_value(assignment.span),
            Some(yielded) => self.demand_value(yielded),
            None => self.demand_if_branches(branch),
        }
    }

    /// Reports `value` when its type is `void`.
    fn refuse_void_value(&mut self, value: &Expression) {
        let is_void = self
            .type_table
            .types
            .get(&value.id)
            .is_some_and(|found| matches!(found.kind, TypeKind::Void));
        if is_void {
            self.report_no_value(value.span);
        }
    }

    /// Reports the absence of a value at `span`, unless an error at the same
    /// place already says so, as a mismatch against a declared type does.
    fn report_no_value(&mut self, span: Span) {
        let void = make_type(TypeKind::Void);
        self.report_absent_value(
            span,
            format!(
                "this expression produces no value: its type is `{}`",
                spelled(&void)
            ),
            "call it on a line of its own, or make it return the value this place needs",
        );
    }

    /// Reports an assignment at `span` ending a branch whose value is read.
    fn report_assignment_yields_no_value(&mut self, span: Span) {
        self.report_absent_value(
            span,
            "this assignment produces no value: it ends a branch whose value is read, \
             and an assignment only writes"
                .to_string(),
            "after the assignment, end this branch on the value it should yield",
        );
    }

    /// Reports `message` with `help` at `span`, a place that needs a value,
    /// unless an error at the same place already says so.
    fn report_absent_value(&mut self, span: Span, message: String, help: &str) {
        if self.diagnostics.errors.iter().any(|e| e.span == span) {
            return;
        }
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            message,
            span,
            TypeSides::wanting("a value", &make_type(TypeKind::Void)),
            help.to_string(),
        );
    }
}

/// The statement `body` ends on: its last statement, through nested blocks.
fn last_statement(body: &Statement) -> &Statement {
    if let StatementKind::Block(stmts) = &body.node {
        return stmts.last().map_or(body, last_statement);
    }
    body
}
