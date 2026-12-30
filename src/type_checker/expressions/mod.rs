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

use crate::ast::types::Type;
use crate::ast::*;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

pub mod access;
pub mod binary;
pub mod branch_values;
pub mod calls;
pub mod cast;
pub mod collections;
pub mod compared_values;
pub mod constant_guards;
pub mod constant_patterns;
pub mod control_flow;
pub mod declared_values;
pub mod functions;
pub mod identifiers;
pub mod literals;
pub mod match_alternatives;
pub mod optional_arms;
pub mod position_joins;
pub mod range;
pub mod repeated_arms;
pub mod types;
pub mod unary;

impl TypeChecker {
    /// Infers the type of an expression.
    ///
    /// This is the main entry point for expression type checking. It delegates to specific
    /// handler methods based on the expression kind.
    pub(crate) fn infer_expression(&mut self, expr: &Expression, context: &mut Context) -> Type {
        let withheld = if builds_the_declared_literal(&expr.node) {
            None
        } else {
            context.declared_literal.take()
        };
        let ty = self.infer_expression_kind(&expr.node, expr.span, expr.id, context);
        if withheld.is_some() {
            context.declared_literal = withheld;
        }
        self.type_table.types.insert(expr.id, ty.clone());
        self.note_field_binding(expr, &ty, context);
        self.record_classes_held_in_body(&ty, expr.span, context);
        self.demand_value_operands(expr);
        ty
    }

    /// Infers `expr`, a value stored where `declared` is declared (`None`
    /// where nothing is), so a literal it builds is built at that type.
    pub(crate) fn infer_expression_at(
        &mut self,
        expr: &Expression,
        declared: Option<Type>,
        context: &mut Context,
    ) -> Type {
        let outer = std::mem::replace(&mut context.declared_literal, declared);
        let ty = self.infer_expression(expr, context);
        context.declared_literal = outer;
        ty
    }

    /// Dispatches expression type inference based on expression kind.
    fn infer_expression_kind(
        &mut self,
        kind: &ExpressionKind,
        span: Span,
        expr_id: usize,
        context: &mut Context,
    ) -> Type {
        match kind {
            ExpressionKind::Literal(lit) => {
                self.check_integer_literal_range(lit, expr_id, span, context);
                self.hold_float_literal_range(lit, expr_id, span, context);
                self.check_regex_literal(lit, span, context);
                self.infer_literal(lit, context)
            }
            ExpressionKind::Binary(left, op, right) => {
                let ty = self.infer_binary(left, op, right, span, context);
                if !matches!(ty.kind, TypeKind::Error) {
                    self.hold_constant_arithmetic(expr_id, (left, op, right), span, context);
                }
                ty
            }
            ExpressionKind::Logical(left, op, right) => {
                self.infer_logical(left, op, right, span, context)
            }
            ExpressionKind::Unary(op, operand) => {
                let ty = self.infer_unary(op, operand, span, context);
                if *op == UnaryOp::Negate && !matches!(ty.kind, TypeKind::Error) {
                    self.hold_constant_negation(expr_id, operand, span, context);
                }
                ty
            }
            ExpressionKind::Identifier(name, _) => {
                self.infer_identifier(name, span, expr_id, context)
            }
            ExpressionKind::Assignment(lhs, op, rhs) => {
                self.infer_assignment(lhs, op, rhs, span, context)
            }
            ExpressionKind::Call(func, args) => self.infer_call(func, args, span, context, expr_id),
            ExpressionKind::Range(start, end, kind) => {
                self.infer_range(start, end, kind, span, context)
            }
            ExpressionKind::List(elements) => {
                self.with_declared_literal(context, |this, d, c| this.infer_list(elements, d, c))
            }
            ExpressionKind::Map(entries) => {
                self.with_declared_literal(context, |this, d, c| this.infer_map(entries, d, c))
            }
            ExpressionKind::Set(elements) => {
                self.with_declared_literal(context, |this, d, c| this.infer_set(elements, d, c))
            }
            ExpressionKind::Tuple(elements) => {
                self.with_declared_literal(context, |this, d, c| this.infer_tuple(elements, d, c))
            }
            ExpressionKind::Index(obj, index) => self.infer_index(obj, index, span, context),
            ExpressionKind::Member(obj, prop) => self.infer_member(obj, prop, span, context),
            ExpressionKind::Match(subject, branches) => {
                if context.unread_values.remove(&expr_id) {
                    self.infer_unread_match(subject, branches, (expr_id, span), context)
                } else {
                    self.infer_match(subject, branches, (expr_id, span), context)
                }
            }
            ExpressionKind::Conditional(then_expr, cond_expr, else_expr, _) => {
                let read = !context.unread_values.remove(&expr_id);
                self.infer_conditional((then_expr, cond_expr, else_expr), read, span, context)
            }
            ExpressionKind::FormattedString(parts, specs) => {
                let ty = self.infer_formatted_string(parts, context);
                self.check_format_specs(parts, specs);
                ty
            }
            ExpressionKind::Lambda(lambda) => self.infer_lambda(lambda, (expr_id, span), context),
            ExpressionKind::TypeDeclaration(expr, generics, kind, target) => {
                self.infer_generic_instantiation(expr, generics, kind, target, span, context)
            }
            ExpressionKind::NamedArgument(_, value) => self.infer_expression(value, context),
            ExpressionKind::EnumValue(name, values) => {
                self.infer_enum_value(name, values, span, context)
            }
            ExpressionKind::Super => self.infer_super(span, context),
            ExpressionKind::Block(statements, final_expr) => {
                self.infer_block(statements, final_expr, context)
            }
            ExpressionKind::Array(elements, size) => self
                .with_declared_literal(context, |this, d, c| {
                    this.infer_array(elements, size, d, c)
                }),
            ExpressionKind::Cast(value_expr, target_type_expr) => {
                self.infer_cast(value_expr, target_type_expr, span, context)
            }
            ExpressionKind::Guard(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::ImportPath(_, _) => Self::error_type(),
        }
    }

    /// Infers the type of a block expression, the body of a block-valued `if`
    /// branch. The block is a scope of its own, as an `if` statement's body
    /// is: a binding it declares shadows an outer one until the block ends,
    /// and is not visible after it, and a linear one must be consumed in it.
    fn infer_block(
        &mut self,
        statements: &[Statement],
        final_expr: &Expression,
        context: &mut Context,
    ) -> Type {
        // Only the block's value goes to the place a declared type is for.
        let declared = context.declared_literal.take();
        context.enter_scope();
        for stmt in statements {
            self.infer_statement_type(stmt, context);
        }
        let value = self.infer_expression_at(final_expr, declared, context);
        self.exit_block_scope(context);
        value
    }
}

/// Whether an expression of `kind` builds its value at the type declared for
/// it, so a literal it is made of may be built at that type: a collection or
/// tuple literal, a call (a collection constructor hands it to its arguments,
/// any other call to none), a named argument, and the branches, arms and
/// final value of an `if`, a `match` and a block. Any other expression only
/// reads the values it is made of (an index, a receiver, an operand), and a
/// literal among them is built at its own type.
fn builds_the_declared_literal(kind: &ExpressionKind) -> bool {
    match kind {
        ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Tuple(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Conditional(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::Block(..) => true,
        ExpressionKind::Literal(..)
        | ExpressionKind::Binary(..)
        | ExpressionKind::Logical(..)
        | ExpressionKind::Unary(..)
        | ExpressionKind::Identifier(..)
        | ExpressionKind::Assignment(..)
        | ExpressionKind::Range(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Member(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::EnumValue(..)
        | ExpressionKind::Super
        | ExpressionKind::Cast(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::ImportPath(..) => false,
    }
}
