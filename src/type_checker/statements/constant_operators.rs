// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value an operator applied to constants yields at compile time: float
//! arithmetic, the bitwise operators, string concatenation and repetition,
//! `not`, `and`, `or`, the comparisons, and a conditional. Integer arithmetic
//! on its own is folded by `try_eval_const_int_with_context`, which
//! [`TypeChecker::constant_literal`] asks first; it is folded here when it
//! meets one of the others, as in `(2 if DEBUG else 5) * 10`.
//!
//! A fold must give the value the program would compute, bit for bit, or give
//! none. Float arithmetic is computed at the width of the type it is computed
//! at: each operand is rounded to that width first and each operation rounds
//! its result to it, as an `f32` or `f64` instruction does, so `0.3 * 3.0` at
//! `f32` is `0.90000004` where the `f64` product rounded to `f32` is `0.9`. A
//! result that is NaN is not folded, because which NaN an operation produces
//! differs between processors. Integer operations are computed on the
//! mathematical values and kept only when the result fits the binding's type,
//! where the program would stop on overflow; `~` flips every bit of that type,
//! so `~0` is `255` as a `u8` and `-1` as an `i8`. Strings concatenate,
//! repeat and compare by content, ordered by code point, as the run-time
//! string operations do.
//!
//! A fold that gives no value says why, as an [`Unfolded`], so a `const` it
//! leaves without one is refused for that reason.

use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Rem, Sub};

use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::statement::IfStatementType;
use crate::ast::types::TypeKind;
use crate::ast::Expression;
use crate::type_checker::context::Context;
use crate::type_checker::int_literals::integer_fits_width;
use crate::type_checker::utils::checked_integer_arithmetic;
use crate::type_checker::TypeChecker;

/// The longest string, in bytes, a repetition of a constant string folds to.
/// The compiler builds the string while it compiles, so a count read from the
/// source must not make it allocate without bound; a longer one has no
/// compile-time value.
const LONGEST_FOLDED_REPETITION: usize = 1 << 20;

/// Why an expression has no compile-time value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Unfolded {
    /// Its value is known only once the program runs: a call, a parameter,
    /// a `var`, or an operation the compiler does not fold.
    NotConstant,
    /// An integer operation in it overflows the type it computes at, and is
    /// refused for that where it is written.
    RefusedWhereWritten,
    /// The float operation `op` gives NaN, which has no one bit pattern.
    NotANumber(BinaryOp),
    /// The integer operation `op` gives `value` (`None` past 128 bits), which
    /// `kind` cannot hold.
    OutOfRange {
        op: BinaryOp,
        value: Option<i128>,
        kind: TypeKind,
    },
    /// The integer `/` or `%` `op` divides by zero.
    DivisionByZero(BinaryOp),
    /// A string repeated a negative number of times.
    NegativeCount(i128),
    /// A string repeated past [`LONGEST_FOLDED_REPETITION`] bytes: its
    /// length, `None` past `usize`.
    TooLong(Option<usize>),
}

/// A compile-time value, or why there is none.
pub(crate) type Folded<T = Literal> = Result<T, Unfolded>;

/// `value`, or [`Unfolded::NotConstant`] when there is none.
pub(crate) fn known<T>(value: Option<T>) -> Folded<T> {
    value.ok_or(Unfolded::NotConstant)
}

impl TypeChecker {
    /// The value `op` applied to the constant `operand` yields at `kind`, or
    /// why there is none: `operand` has none, or `op` does not apply to it.
    pub(crate) fn folded_unary(
        &self,
        op: UnaryOp,
        operand: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Folded {
        let value = self.constant_fold(operand, kind, context)?;
        known(match op {
            UnaryOp::Negate => float_of(value).map(|float| Literal::Float(negated_float(float))),
            UnaryOp::Plus => float_of(value).map(Literal::Float),
            UnaryOp::Not => bool_of(value).map(|flag| Literal::Boolean(!flag)),
            UnaryOp::BitwiseNot => integer_of(&value).and_then(|v| wrapped_integer(kind, !v)),
            UnaryOp::Decrement | UnaryOp::Increment | UnaryOp::Await => None,
        })
    }

    /// The branch of `then if condition else otherwise` (or `unless`) a
    /// constant `condition` chooses, at `kind`. Both branches must be
    /// constants, so whether the declaration holds a value does not depend
    /// on which way the condition goes.
    pub(crate) fn folded_conditional(
        &self,
        then: &Expression,
        condition: &Expression,
        otherwise: &Expression,
        form: &IfStatementType,
        kind: &TypeKind,
        context: &Context,
    ) -> Folded {
        let holds = known(bool_of(self.constant_fold(
            condition,
            &TypeKind::Boolean,
            context,
        )?))?;
        let then = self.constant_fold(then, kind, context)?;
        let otherwise = self.constant_fold(otherwise, kind, context)?;
        let takes_then = match form {
            IfStatementType::If => holds,
            IfStatementType::Unless => !holds,
        };
        Ok(if takes_then { then } else { otherwise })
    }

    /// The value `left op right` yields at `kind` when both sides are
    /// constants, or why there is none: a side has none, the operation has
    /// none, or `op` is not folded for them.
    pub(crate) fn folded_binary(
        &self,
        left: &Expression,
        op: BinaryOp,
        right: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Folded {
        match op {
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::BitwiseOr
            | BinaryOp::BitwiseAnd
            | BinaryOp::BitwiseXor => {
                let l = self.constant_fold(left, kind, context)?;
                // A string is repeated by a count, which is not a string.
                let right_kind = match l {
                    Literal::String(_) => &known(self.get_type(right.id))?.kind,
                    Literal::Integer(_)
                    | Literal::Float(_)
                    | Literal::Boolean(_)
                    | Literal::Identifier(_)
                    | Literal::Regex(_)
                    | Literal::None => kind,
                };
                let r = self.constant_fold(right, right_kind, context)?;
                folded_arithmetic(op, l, r, kind)
            }
            BinaryOp::And | BinaryOp::Or => {
                let l = known(bool_of(self.constant_fold(left, kind, context)?))?;
                let r = known(bool_of(self.constant_fold(right, kind, context)?))?;
                Ok(Literal::Boolean(if op == BinaryOp::And {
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
            BinaryOp::Not | BinaryOp::Range | BinaryOp::In | BinaryOp::NullCoalesce => {
                Err(Unfolded::NotConstant)
            }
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
    ) -> Folded {
        let kind = &known(self.get_type(left.id))?.kind;
        let l = self.constant_fold(left, kind, context)?;
        let r = self.constant_fold(right, kind, context)?;
        let order = known(literal_order(&l, &r, kind))?;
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
            | BinaryOp::NullCoalesce => return Err(Unfolded::NotConstant),
        };
        Ok(Literal::Boolean(holds))
    }
}

/// `l op r` for an arithmetic or bitwise `op`: integer or float arithmetic at
/// the width of `kind`, `+` on two strings, which concatenates them, or `*`
/// of a string by a count, which repeats it.
fn folded_arithmetic(op: BinaryOp, l: Literal, r: Literal, kind: &TypeKind) -> Folded {
    if let (Literal::Integer(a), Literal::Integer(b)) = (&l, &r) {
        return folded_integer(op, known(a.as_i128())?, known(b.as_i128())?, kind);
    }
    if let (Literal::Float(a), Literal::Float(b)) = (&l, &r) {
        return float_arithmetic(op, a, b, kind).map(Literal::Float);
    }
    if let (BinaryOp::Mul, Literal::String(text), Literal::Integer(count)) = (op, &l, &r) {
        return repeated(text, known(count.as_i128())?).map(Literal::String);
    }
    if let (BinaryOp::Add, Literal::String(a), Literal::String(b)) = (op, l, r) {
        return Ok(Literal::String(a + &b));
    }
    Err(Unfolded::NotConstant)
}

/// `a op b` for an integer arithmetic or bitwise `op`, as an integer of
/// `kind`, or why the program would stop computing it: a zero divisor, or a
/// result `kind` cannot hold.
fn folded_integer(op: BinaryOp, a: i128, b: i128, kind: &TypeKind) -> Folded {
    let Some(value) = integer_operation(op, a, b) else {
        let divides = matches!(op, BinaryOp::Div | BinaryOp::Mod);
        return Err(if divides && b == 0 {
            Unfolded::DivisionByZero(op)
        } else {
            out_of_range(op, None, kind)
        });
    };
    let integer = known(IntegerLiteral::from_type_kind(kind, value))?;
    if integer_fits_width(value, kind) {
        Ok(Literal::Integer(integer))
    } else {
        Err(out_of_range(op, Some(value), kind))
    }
}

fn out_of_range(op: BinaryOp, value: Option<i128>, kind: &TypeKind) -> Unfolded {
    Unfolded::OutOfRange {
        op,
        value,
        kind: kind.clone(),
    }
}

/// `a op b` for an integer arithmetic or bitwise `op`, on the mathematical
/// values.
fn integer_operation(op: BinaryOp, a: i128, b: i128) -> Option<i128> {
    match op {
        BinaryOp::BitwiseOr => Some(a | b),
        BinaryOp::BitwiseAnd => Some(a & b),
        BinaryOp::BitwiseXor => Some(a ^ b),
        BinaryOp::Add
        | BinaryOp::Sub
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::Mod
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
        | BinaryOp::NullCoalesce => checked_integer_arithmetic(op, a, b),
    }
}

/// The bit pattern `value` names at the width of `kind`: the bits of the
/// two's-complement `value` that type holds, which is what an integer
/// operation computed at that width leaves.
fn wrapped_integer(kind: &TypeKind, value: i128) -> Option<Literal> {
    IntegerLiteral::from_type_kind(kind, value).map(Literal::Integer)
}

/// `text` written `count` times over, as the run-time repetition builds it.
/// No value for a negative count, which stops the program, or a result
/// longer than [`LONGEST_FOLDED_REPETITION`].
fn repeated(text: &str, count: i128) -> Folded<String> {
    let times = usize::try_from(count).map_err(|_| Unfolded::NegativeCount(count))?;
    match text.len().checked_mul(times) {
        Some(length) if length <= LONGEST_FOLDED_REPETITION => Ok(text.repeat(times)),
        length => Err(Unfolded::TooLong(length)),
    }
}

/// `a op b` computed at the float width `kind` names, each operand rounded to
/// that width first. No value when `kind` is not `f32`, `f64` or `float`, or
/// when the result is NaN, which says so.
fn float_arithmetic(
    op: BinaryOp,
    a: &FloatLiteral,
    b: &FloatLiteral,
    kind: &TypeKind,
) -> Folded<FloatLiteral> {
    let not_a_number = || Unfolded::NotANumber(op);
    if matches!(kind, TypeKind::F32) {
        let result = known(arithmetic(op, single(a), single(b)))?;
        return (!result.is_nan())
            .then(|| FloatLiteral::F32(result.to_bits()))
            .ok_or_else(not_a_number);
    }
    if matches!(kind, TypeKind::Float | TypeKind::F64) {
        let result = known(arithmetic(op, double(a), double(b)))?;
        return (!result.is_nan())
            .then(|| FloatLiteral::F64(result.to_bits()))
            .ok_or_else(not_a_number);
    }
    Err(Unfolded::NotConstant)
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

/// The value `literal` is once held at `kind`: a float rounded to `f32` when
/// `kind` is `f32`, as storing it there rounds it, and anything else as it is.
/// So every reader of a constant, a pattern as much as an expression, reads
/// the value its declared type holds rather than the number written.
pub(crate) fn held_at(kind: &TypeKind, literal: Literal) -> Literal {
    if let (TypeKind::F32, Literal::Float(float)) = (kind, &literal) {
        return Literal::Float(FloatLiteral::F32(single(float).to_bits()));
    }
    literal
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

fn integer_of(literal: &Literal) -> Option<i128> {
    if let Literal::Integer(integer) = literal {
        integer.as_i128()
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
