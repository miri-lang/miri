// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value an operator applied to constants yields at compile time: float
//! arithmetic, string concatenation, `not`, `and`, `or` and the comparisons.
//! Integer arithmetic is folded by `try_eval_const_int_with_context`, which
//! [`TypeChecker::constant_literal`] asks first.
//!
//! A fold must give the value the program would compute, bit for bit, or give
//! none. Float arithmetic is computed at the width of the type it is computed
//! at: each operand is rounded to that width first and each operation rounds
//! its result to it, as an `f32` or `f64` instruction does, so `0.3 * 3.0` at
//! `f32` is `0.90000004` where the `f64` product rounded to `f32` is `0.9`. A
//! result that is NaN is not folded, because which NaN an operation produces
//! differs between processors. Strings concatenate and compare by content,
//! ordered by code point, as the run-time string operations do.

use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Rem, Sub};

use crate::ast::literal::{FloatLiteral, Literal};
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::types::TypeKind;
use crate::ast::Expression;
use crate::type_checker::context::Context;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The value `op` applied to the constant `operand` yields at `kind`, or
    /// `None` when `operand` has no compile-time value or `op` does not apply
    /// to it.
    pub(crate) fn folded_unary(
        &self,
        op: UnaryOp,
        operand: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Option<Literal> {
        let value = self.constant_literal(operand, kind, context)?;
        match op {
            UnaryOp::Negate => float_of(value).map(|float| Literal::Float(negated_float(float))),
            UnaryOp::Plus => float_of(value).map(Literal::Float),
            UnaryOp::Not => bool_of(value).map(|flag| Literal::Boolean(!flag)),
            UnaryOp::BitwiseNot | UnaryOp::Decrement | UnaryOp::Increment | UnaryOp::Await => None,
        }
    }

    /// The value `left op right` yields at `kind` when both sides are
    /// constants, or `None` when either has no compile-time value or `op` is
    /// not folded for them.
    pub(crate) fn folded_binary(
        &self,
        left: &Expression,
        op: BinaryOp,
        right: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Option<Literal> {
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                let l = self.constant_literal(left, kind, context)?;
                let r = self.constant_literal(right, kind, context)?;
                folded_arithmetic(op, l, r, kind)
            }
            BinaryOp::And | BinaryOp::Or => {
                let l = bool_of(self.constant_literal(left, kind, context)?)?;
                let r = bool_of(self.constant_literal(right, kind, context)?)?;
                Some(Literal::Boolean(if op == BinaryOp::And {
                    l && r
                } else {
                    l || r
                }))
            }
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::LessThan
            | BinaryOp::LessThanEqual
            | BinaryOp::GreaterThan
            | BinaryOp::GreaterThanEqual => self.folded_comparison(left, op, right, context),
            // TODO: integer `|`, `&` and `^` (and `~` among the unary
            // operators) are not folded, nor is `*` repeating a string or a
            // conditional with a constant condition, so a `const` bound to a
            // flag set such as `A | B` is refused as holding no compile-time
            // value. Folding them at the binding's width, as the run-time
            // operations compute them, makes each a valid `const`.
            BinaryOp::BitwiseOr
            | BinaryOp::BitwiseAnd
            | BinaryOp::BitwiseXor
            | BinaryOp::Not
            | BinaryOp::Range
            | BinaryOp::In
            | BinaryOp::NullCoalesce => None,
        }
    }

    /// Whether `left op right` holds, for a comparison `op` of two constants.
    /// Both sides are folded at the type the checker gave the left one, which
    /// is the type the two are compared at.
    fn folded_comparison(
        &self,
        left: &Expression,
        op: BinaryOp,
        right: &Expression,
        context: &Context,
    ) -> Option<Literal> {
        let kind = &self.get_type(left.id)?.kind;
        let l = self.constant_literal(left, kind, context)?;
        let r = self.constant_literal(right, kind, context)?;
        let order = literal_order(&l, &r, kind)?;
        let holds = match op {
            BinaryOp::Equal => order == Ordering::Equal,
            BinaryOp::NotEqual => order != Ordering::Equal,
            BinaryOp::LessThan => order == Ordering::Less,
            BinaryOp::LessThanEqual => order != Ordering::Greater,
            BinaryOp::GreaterThan => order == Ordering::Greater,
            BinaryOp::GreaterThanEqual => order != Ordering::Less,
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::BitwiseOr
            | BinaryOp::BitwiseAnd
            | BinaryOp::BitwiseXor
            | BinaryOp::Not
            | BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::Range
            | BinaryOp::In
            | BinaryOp::NullCoalesce => return None,
        };
        Some(Literal::Boolean(holds))
    }
}

/// `l op r` for an arithmetic `op`: float arithmetic at the width of `kind`,
/// or `+` on two strings, which concatenates them.
fn folded_arithmetic(op: BinaryOp, l: Literal, r: Literal, kind: &TypeKind) -> Option<Literal> {
    if let (Literal::Float(a), Literal::Float(b)) = (&l, &r) {
        return float_arithmetic(op, a, b, kind).map(Literal::Float);
    }
    if let (BinaryOp::Add, Literal::String(a), Literal::String(b)) = (op, l, r) {
        return Some(Literal::String(a + &b));
    }
    None
}

/// `a op b` computed at the float width `kind` names, each operand rounded to
/// that width first. `None` when `kind` is not `f32`, `f64` or `float`, or the
/// result is NaN.
///
/// TODO: a `const` whose arithmetic gives NaN (`INF - INF`) is therefore
/// refused with the message for a value not known at compile time, which is
/// not why it is refused. Either fold NaN to one canonical quiet NaN, stated
/// in the spec, or refuse it with a message that names the NaN.
fn float_arithmetic(
    op: BinaryOp,
    a: &FloatLiteral,
    b: &FloatLiteral,
    kind: &TypeKind,
) -> Option<FloatLiteral> {
    if matches!(kind, TypeKind::F32) {
        let result = arithmetic(op, single(a), single(b))?;
        return (!result.is_nan()).then(|| FloatLiteral::F32(result.to_bits()));
    }
    if matches!(kind, TypeKind::Float | TypeKind::F64) {
        let result = arithmetic(op, double(a), double(b))?;
        return (!result.is_nan()).then(|| FloatLiteral::F64(result.to_bits()));
    }
    None
}

/// `a op b` for an arithmetic `op`, in the IEEE arithmetic of `T`. `%` keeps
/// the sign of `a`, as the run-time remainder does.
fn arithmetic<T>(op: BinaryOp, a: T, b: T) -> Option<T>
where
    T: Add<Output = T> + Sub<Output = T> + Mul<Output = T> + Div<Output = T> + Rem<Output = T>,
{
    match op {
        BinaryOp::Add => Some(a + b),
        BinaryOp::Sub => Some(a - b),
        BinaryOp::Mul => Some(a * b),
        BinaryOp::Div => Some(a / b),
        BinaryOp::Mod => Some(a % b),
        BinaryOp::BitwiseOr
        | BinaryOp::BitwiseAnd
        | BinaryOp::BitwiseXor
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::LessThan
        | BinaryOp::LessThanEqual
        | BinaryOp::GreaterThan
        | BinaryOp::GreaterThanEqual
        | BinaryOp::Not
        | BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::Range
        | BinaryOp::In
        | BinaryOp::NullCoalesce => None,
    }
}

/// How the constant `l` orders against `r`, compared at `kind`: integers by
/// value, floats at the width `kind` names, strings by code point, and bools
/// with `false` first. `None` when the two cannot be compared at compile time,
/// including a float comparison involving NaN.
fn literal_order(l: &Literal, r: &Literal, kind: &TypeKind) -> Option<Ordering> {
    if let (Literal::Integer(a), Literal::Integer(b)) = (l, r) {
        return Some(a.as_i128()?.cmp(&b.as_i128()?));
    }
    if let (Literal::Float(a), Literal::Float(b)) = (l, r) {
        return if matches!(kind, TypeKind::F32) {
            single(a).partial_cmp(&single(b))
        } else {
            double(a).partial_cmp(&double(b))
        };
    }
    if let (Literal::String(a), Literal::String(b)) = (l, r) {
        return Some(a.as_str().cmp(b.as_str()));
    }
    if let (Literal::Boolean(a), Literal::Boolean(b)) = (l, r) {
        return Some(a.cmp(b));
    }
    None
}

/// `float` rounded to `f32`.
fn single(float: &FloatLiteral) -> f32 {
    match float {
        FloatLiteral::F32(bits) => f32::from_bits(*bits),
        FloatLiteral::F64(bits) => f64::from_bits(*bits) as f32,
    }
}

/// `float` as an `f64`, which holds every `f32` exactly.
fn double(float: &FloatLiteral) -> f64 {
    match float {
        FloatLiteral::F32(bits) => f64::from(f32::from_bits(*bits)),
        FloatLiteral::F64(bits) => f64::from_bits(*bits),
    }
}

/// `float` with its sign flipped, at the same width.
fn negated_float(float: FloatLiteral) -> FloatLiteral {
    match float {
        FloatLiteral::F32(bits) => FloatLiteral::F32((-f32::from_bits(bits)).to_bits()),
        FloatLiteral::F64(bits) => FloatLiteral::F64((-f64::from_bits(bits)).to_bits()),
    }
}

fn float_of(literal: Literal) -> Option<FloatLiteral> {
    if let Literal::Float(float) = literal {
        Some(float)
    } else {
        None
    }
}

fn bool_of(literal: Literal) -> Option<bool> {
    if let Literal::Boolean(flag) = literal {
        Some(flag)
    } else {
        None
    }
}
