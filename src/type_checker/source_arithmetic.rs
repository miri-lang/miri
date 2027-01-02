// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The width arithmetic takes when every number in it was written in the source.
//!
//! A literal has no width of its own, and neither does a binding that names
//! one (a `const` or `let` declared without a type, bound to a number). Each
//! takes the width of the place it is used. Arithmetic built only from such
//! numbers — `2.0 * e`, `x / (2.0 * 0.04)` — has no width of its own either,
//! so it takes a width as one number: every operand in it moves to the width
//! together, and the operations compute there. Without this, `2.0 * e` beside
//! an `f32` would compute at the default `float`, and storing the result back
//! into an `f32` would be refused as a narrowing store.
//!
//! An integer expression takes a width only when every value it computes on
//! the way fits that width: `200 * 2 / 4` folds to 100, but at `u8` its
//! product would already have wrapped. The bitwise operators take an integer
//! width the same way. `~` is the one whose value depends on the width it
//! takes, so its value is judged there: `~0` is `255` at `u8` and `-1` at
//! `i8`, each a value of its width.

use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::expressions::binary::{is_arithmetic_op, is_number_literal};
use crate::type_checker::float_literal_ranges::float_width_holds;
use crate::type_checker::float_literals::{is_float_width, width_for_target};
use crate::type_checker::int_literals::{integer_fits_width, is_integer_width, literal_fits_width};
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The type the arithmetic `expr` takes at `width` when every number in it
    /// was written in the source, recorded on `expr` and on every operand in
    /// it; `None`, with nothing recorded, for any other expression.
    pub(crate) fn source_arithmetic_at_width(
        &mut self,
        expr: &Expression,
        width: &Type,
        context: &Context,
    ) -> Option<Type> {
        // A bare literal or binding is adapted where literals are; this is
        // for the arithmetic around them, signed or not.
        if !matches!(
            expr.node,
            ExpressionKind::Binary(..)
                | ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus | UnaryOp::BitwiseNot, _)
        ) {
            return None;
        }
        if !self.takes_width_whole(expr, &width.kind, context) {
            return None;
        }
        let width = Type::new(width_for_target(&width.kind, context), width.span);
        self.record_width_throughout(expr, &width);
        Some(Type::new(width.kind, expr.span))
    }

    /// Whether `expr` is a number written in the source that takes `width`
    /// where it is stored, judged as `widen_int_literals` and
    /// `narrow_float_literals` record it: a literal of any value, whose range
    /// is judged at the width afterwards, or a sign in front of a written
    /// number, or an untyped `const` or `let`, or arithmetic of written
    /// numbers, whose every value is one of `width`'s.
    pub(crate) fn is_written_number_at(
        &self,
        expr: &Expression,
        width: &TypeKind,
        context: &Context,
    ) -> bool {
        match &expr.node {
            ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand) => {
                self.is_written_number_at(operand, width, context)
            }
            ExpressionKind::Identifier(name, _) => self.binding_fits_width(name, width, context),
            _ => is_number_literal(expr) || self.takes_width_whole(expr, width, context),
        }
    }

    /// Whether every number in `expr` was written in the source and every
    /// value it computes is a value of `width`.
    fn takes_width_whole(&self, expr: &Expression, width: &TypeKind, context: &Context) -> bool {
        let fits = if is_float_width(width) {
            true
        } else if is_integer_width(width) {
            self.folded_value_fits(expr, width, context)
        } else {
            return false;
        };
        fits && match &expr.node {
            ExpressionKind::Binary(left, op, right) => {
                (is_arithmetic_op(op) || is_bitwise_op(op) && is_integer_width(width))
                    && self.takes_width_whole(left, width, context)
                    && self.takes_width_whole(right, width, context)
            }
            ExpressionKind::Unary(UnaryOp::Negate | UnaryOp::Plus, operand) => {
                self.takes_width_whole(operand, width, context)
            }
            ExpressionKind::Unary(UnaryOp::BitwiseNot, operand) => {
                is_integer_width(width) && self.takes_width_whole(operand, width, context)
            }
            ExpressionKind::Literal(literal) => is_number_of_family(literal, width),
            ExpressionKind::Identifier(name, _) => self.binding_fits_width(name, width, context),
            _ => false,
        }
    }

    /// Records `width` as the type of `expr` and of every operand inside it.
    fn record_width_throughout(&mut self, expr: &Expression, width: &Type) {
        match &expr.node {
            ExpressionKind::Binary(left, _, right) => {
                self.record_width_throughout(left, width);
                self.record_width_throughout(right, width);
            }
            ExpressionKind::Unary(_, operand) => self.record_width_throughout(operand, width),
            _ => {}
        }
        self.type_table
            .types
            .insert(expr.id, Type::new(width.kind.clone(), expr.span));
    }
}

/// Whether `literal` is a number of the family `width` belongs to: a float for
/// a float width, a whole number for an integer width.
fn is_number_of_family(literal: &Literal, width: &TypeKind) -> bool {
    match literal {
        Literal::Float(_) => is_float_width(width),
        Literal::Integer(_) => is_integer_width(width),
        Literal::String(_)
        | Literal::Boolean(_)
        | Literal::Identifier(_)
        | Literal::Regex(_)
        | Literal::None => false,
    }
}

impl TypeChecker {
    /// Whether `name` is a `const` or `let` declared without a type, bound
    /// to a number that is a value of `width`: the one judge of whether such
    /// a binding takes a width, asked by every position where a number
    /// written in the source takes one. A whole number is judged at
    /// `width`'s range, a negative one never fitting an unsigned width; a
    /// fraction at the width the target takes for `width`, which only an
    /// `f32` can fail to hold. A fraction past the largest `f32` therefore
    /// keeps `float` beside an `f32` operand, so it is computed at `float`
    /// and never becomes infinity, and an `f32` store refuses it with the
    /// `as f32` repair.
    pub(crate) fn binding_fits_width(
        &self,
        name: &str,
        width: &TypeKind,
        context: &Context,
    ) -> bool {
        (context.resolve_info(name)).is_some_and(|info| takes_width(info, width, context))
    }
}

/// Whether `info` describes a `const` or `let` declared without a type, bound
/// to a number that is a value of `width`, as
/// [`TypeChecker::binding_fits_width`] judges one it finds by its name.
pub(crate) fn takes_width(info: &SymbolInfo, width: &TypeKind, context: &Context) -> bool {
    info.untyped_constant
        && match &info.value {
            Some(Literal::Integer(value)) => literal_fits_width(value, width),
            Some(Literal::Float(value)) if is_float_width(width) => {
                float_width_holds(&width_for_target(width, context), value.value())
            }
            Some(_) | None => false,
        }
}

/// Whether every value `expr` can yield is a number written in the source: a
/// number literal, an untyped `const` or `let` bound to one, an operator
/// applied to such numbers, or a conditional whose branches are both such
/// numbers, whatever its condition. A binding initialized with one names a
/// number written in the source; one initialized with anything that has a
/// width of its own, such as a constant declared `f64`, alone, in arithmetic
/// or in either branch of a conditional, has that width even when its value
/// is known.
pub(crate) fn is_written_in_source(expr: &Expression, context: &Context) -> bool {
    match &expr.node {
        ExpressionKind::Literal(_) => is_number_literal(expr),
        ExpressionKind::Identifier(name, _) => context
            .resolve_info(name)
            .is_some_and(|info| info.untyped_constant),
        ExpressionKind::Unary(_, operand) => is_written_in_source(operand, context),
        ExpressionKind::Binary(left, _, right)
        | ExpressionKind::Conditional(left, _, Some(right), _) => {
            is_written_in_source(left, context) && is_written_in_source(right, context)
        }
        ExpressionKind::Conditional(_, _, None, _)
        | ExpressionKind::Logical(..)
        | ExpressionKind::Assignment(..)
        | ExpressionKind::Range(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::Member(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::EnumValue(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Tuple(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Super
        | ExpressionKind::Block(..)
        | ExpressionKind::Cast(..) => false,
    }
}

/// Whether `op` is one of the bitwise operators `|`, `&` and `^`.
fn is_bitwise_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::BitwiseOr | BinaryOp::BitwiseAnd | BinaryOp::BitwiseXor
    )
}

impl TypeChecker {
    /// Whether the integer `expr` folds to a value of `width`.
    ///
    /// Arithmetic folds on the mathematical values, and fits when that value
    /// is one of `width`'s. A bitwise operator folds at `width` itself, where
    /// `~` takes its value; every operand under it is judged on its own as
    /// well, by the walk that asks this of each.
    fn folded_value_fits(&self, expr: &Expression, width: &TypeKind, context: &Context) -> bool {
        match Self::try_eval_const_int_with_context(expr, context) {
            Some(value) => integer_fits_width(value, width),
            None => matches!(
                self.constant_literal(expr, width, context),
                Some(Literal::Integer(_))
            ),
        }
    }
}
