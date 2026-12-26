// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Scalar values and the arithmetic on them, at the widths MIR declares.

use super::frame::POINTER;
pub use super::integer::Width;
use super::integer::{integer, literal_number, saturated, Number};
use crate::ast::literal::{FloatLiteral, Literal};
use crate::ast::types::TypeKind;
use crate::mir::rvalue::{BinOp, UnOp};
use crate::mir::type_facts::payload_layout::{word_of, Word};

/// A value a local holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    /// An integer of `width`, held as its bits: the low `width.bits` of
    /// the number's two's complement, the rest zero.
    Int {
        bits: u128,
        width: Width,
    },
    /// A 32-bit float.
    F32(f32),
    /// A 64-bit float.
    F64(f64),
    Bool(bool),
    /// The value of a `void` call.
    Unit,
    /// The address of a counted block, or null. No other address is one: a
    /// frame slot's, a field's inside one, or a function's is a
    /// [`Value::pointer`].
    Addr(u64),
}

/// Why a scalar operation has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarFault {
    Overflow,
    DivisionByZero,
    RemainderByZero,
    /// The operation does not apply to the values it was given.
    Mismatch(String),
}

impl Value {
    /// The value as one machine word, as a runtime call passes it: an integer
    /// as its two's-complement bits, a float as its IEEE bits.
    pub fn word(self) -> u64 {
        match self {
            Value::Int { bits, .. } => bits as u64,
            Value::F32(x) => u64::from(x.to_bits()),
            Value::F64(x) => x.to_bits(),
            Value::Bool(b) => u64::from(b),
            Value::Unit => 0,
            Value::Addr(address) => address,
        }
    }

    /// The address `address` of no counted block (a frame slot's, a field's
    /// inside one, a function's) as the pointer-width word it travels as,
    /// which no liveness check takes for a block.
    pub fn pointer(address: u64) -> Value {
        Value::Int {
            bits: u128::from(address),
            width: Width {
                bits: POINTER * 8,
                signed: false,
            },
        }
    }

    /// The value the word `word` is, at the type `kind`; `counted` when the
    /// type is a counted block's.
    pub fn of_word(word: u64, kind: &TypeKind, counted: bool) -> Value {
        if let Some(width) = Width::of(kind) {
            let bits = width.wrap(u128::from(word));
            return Value::Int { bits, width };
        }
        if matches!(kind, TypeKind::Boolean) {
            return Value::Bool(word & 1 == 1);
        }
        if matches!(kind, TypeKind::F32) {
            return Value::F32(f32::from_bits(word as u32));
        }
        if matches!(kind, TypeKind::Float | TypeKind::F64) {
            return Value::F64(f64::from_bits(word));
        }
        if matches!(kind, TypeKind::Void) {
            return Value::Unit;
        }
        if counted {
            return Value::Addr(word);
        }
        Value::Int {
            bits: u128::from(word),
            width: Width {
                bits: 64,
                signed: true,
            },
        }
    }

    /// The integer the value holds, as a signed number; `None` for any
    /// other value.
    pub fn integer(self) -> Option<i128> {
        match self {
            Value::Int { bits, width } => Some(width.number(bits).bits() as i128),
            Value::F32(_) | Value::F64(_) | Value::Bool(_) | Value::Unit | Value::Addr(_) => None,
        }
    }

    /// The value `literal` spells, at the type `kind` it is declared with.
    pub fn of_literal(literal: &Literal, kind: &TypeKind) -> Result<Value, ScalarFault> {
        match literal {
            Literal::Integer(integer) => {
                let width = Width::of(kind).unwrap_or(Width {
                    bits: 64,
                    signed: true,
                });
                // The type checker decided the literal fits its slot, a bit
                // pattern filling the slot's width included; the slot holds
                // its bits, as the constant codegen emits does.
                let bits = width.wrap(literal_number(integer).bits());
                Ok(Value::Int { bits, width })
            }
            Literal::Float(literal) => {
                let value = match literal {
                    FloatLiteral::F32(bits) => f64::from(f32::from_bits(*bits)),
                    FloatLiteral::F64(bits) => f64::from_bits(*bits),
                };
                Ok(Value::float_at(value, kind, literal))
            }
            Literal::Boolean(value) => Ok(Value::Bool(*value)),
            // An optional held as a word, its payload's own pointer or the
            // absent placeholder, is absent as the null word.
            Literal::None => Ok(Value::Addr(0)),
            other => Err(ScalarFault::Mismatch(format!(
                "no scalar is spelled {other:?}"
            ))),
        }
    }

    /// The float `value` at `kind`: an `f32` slot holds it rounded to 32
    /// bits and an `f64` one as it is; any other slot holds it at the width
    /// `literal` was written at.
    fn float_at(value: f64, kind: &TypeKind, literal: &FloatLiteral) -> Value {
        let narrow = if matches!(kind, TypeKind::F16 | TypeKind::F32) {
            true
        } else if matches!(kind, TypeKind::F64 | TypeKind::Float) {
            false
        } else {
            matches!(literal, FloatLiteral::F32(_))
        };
        if narrow {
            Value::F32(value as f32)
        } else {
            Value::F64(value)
        }
    }

    /// Whether the value is the one a branch's `target` names: an integer
    /// compared at its own width, a boolean as 0 or 1; `None` for a value no
    /// branch tests.
    pub fn selects(self, target: u128) -> Option<bool> {
        match self {
            Value::Int { bits, width } => Some(bits == width.wrap(target)),
            Value::Bool(value) => Some(u128::from(value) == target),
            Value::Addr(address) => Some(u128::from(address) == target),
            Value::F32(_) | Value::F64(_) | Value::Unit => None,
        }
    }

    /// `op` applied to `self` and `other`. Integers of two widths meet at
    /// the wider and floats of two widths at 64 bits, as codegen widens a
    /// mixed pair.
    pub fn binary(self, op: BinOp, other: Value) -> Result<Value, ScalarFault> {
        match (self, other) {
            (Value::Int { bits: a, width: wa }, Value::Int { bits: b, width: wb }) => {
                Ok(match integer(op, (a, wa), (b, wb))? {
                    Ok((bits, width)) => Value::Int { bits, width },
                    Err(answer) => Value::Bool(answer),
                })
            }
            (Value::F32(a), Value::F32(b)) => float(op, f64::from(a), f64::from(b))
                .map(|v| v.map_or_else(Value::Bool, |x| Value::F32(x as f32))),
            (Value::F64(_) | Value::F32(_), Value::F64(_) | Value::F32(_)) => {
                let wide = |value: Value| match value {
                    Value::F32(x) => f64::from(x),
                    Value::F64(x) => x,
                    Value::Int { .. } | Value::Bool(_) | Value::Unit | Value::Addr(_) => f64::NAN,
                };
                float(op, wide(self), wide(other)).map(|v| v.map_or_else(Value::Bool, Value::F64))
            }
            (Value::Bool(a), Value::Bool(b)) => boolean(op, a, b),
            (Value::Addr(a), Value::Addr(b)) if op == BinOp::Eq => Ok(Value::Bool(a == b)),
            (Value::Addr(a), Value::Addr(b)) if op == BinOp::Ne => Ok(Value::Bool(a != b)),
            (a, b) => Err(ScalarFault::Mismatch(format!("{op:?} of {a:?} and {b:?}"))),
        }
    }

    /// `op` applied to `self`.
    pub fn unary(self, op: UnOp) -> Result<Value, ScalarFault> {
        match (op, self) {
            (UnOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
            (UnOp::Neg, Value::Int { bits, width }) => {
                let negated = match width.number(bits) {
                    Number::Signed(value) => value.checked_neg().map(Number::Signed),
                    Number::Unsigned(0) => Some(Number::Unsigned(0)),
                    Number::Unsigned(_) => None,
                };
                (negated.and_then(|number| width.holding(number)))
                    .map(|bits| Value::Int { bits, width })
                    .ok_or(ScalarFault::Overflow)
            }
            (UnOp::Neg, Value::F64(x)) => Ok(Value::F64(-x)),
            (UnOp::Neg, Value::F32(x)) => Ok(Value::F32(-x)),
            (UnOp::BitwiseNot | UnOp::Not, Value::Int { bits, width }) => Ok(Value::Int {
                bits: width.wrap(!bits),
                width,
            }),
            (op, value) => Err(ScalarFault::Mismatch(format!("{op:?} of {value:?}"))),
        }
    }

    /// `self` converted to the type `kind`, as a cast converts it: an
    /// integer cut or extended to the new width, a float to an integer
    /// saturating at the width's bounds with NaN as zero, an integer to a
    /// float rounded once.
    pub fn cast(self, kind: &TypeKind) -> Result<Value, ScalarFault> {
        if let Some(width) = Width::of(kind) {
            let bits = match self {
                Value::Int { bits, width: from } => width.wrap(from.number(bits).bits()),
                Value::Bool(b) => u128::from(b),
                Value::F64(x) => saturated(x, width),
                Value::F32(x) => saturated(f64::from(x), width),
                Value::Addr(address) => width.wrap(u128::from(address)),
                Value::Unit => return Err(ScalarFault::Mismatch("a cast of no value".to_string())),
            };
            return Ok(Value::Int { bits, width });
        }
        let narrow = matches!(kind, TypeKind::F16 | TypeKind::F32);
        if let (Value::Addr(_), Word::Pointer) = (self, word_of(kind)) {
            // A pointer cast to another pointer-held type, an instance seen
            // as its base class say, is the same word.
            return Ok(self);
        }
        if let (Value::Int { width, .. }, Word::Pointer) = (self, word_of(kind)) {
            // A word cast to a type held in a word, a type parameter a
            // collection's shared body hands an element back as, is the
            // same word.
            if width.bits == usize::BITS {
                return Ok(self);
            }
        }
        if !narrow && !matches!(kind, TypeKind::Float | TypeKind::F64) {
            return Err(ScalarFault::Mismatch(format!("a cast to {kind:?}")));
        }
        match self {
            Value::Int { bits, width } if narrow => Ok(Value::F32(width.number(bits).to_f32())),
            Value::Int { bits, width } => Ok(Value::F64(width.number(bits).to_f64())),
            Value::F64(x) if narrow => Ok(Value::F32(x as f32)),
            Value::F32(x) if narrow => Ok(Value::F32(x)),
            Value::F64(x) => Ok(Value::F64(x)),
            Value::F32(x) => Ok(Value::F64(f64::from(x))),
            Value::Bool(_) | Value::Unit | Value::Addr(_) => Err(ScalarFault::Mismatch(format!(
                "a cast of {self:?} to {kind:?}"
            ))),
        }
    }
}

/// A float result, or a comparison's boolean.
fn float(op: BinOp, a: f64, b: f64) -> Result<Result<f64, bool>, ScalarFault> {
    Ok(match op {
        BinOp::Add => Ok(a + b),
        BinOp::Sub => Ok(a - b),
        BinOp::Mul => Ok(a * b),
        BinOp::Div => Ok(a / b),
        BinOp::Rem => Ok(a % b),
        BinOp::Eq => Err(a == b),
        BinOp::Ne => Err(a != b),
        BinOp::Lt => Err(a < b),
        BinOp::Le => Err(a <= b),
        BinOp::Gt => Err(a > b),
        BinOp::Ge => Err(a >= b),
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr | BinOp::Offset => {
            return Err(ScalarFault::Mismatch(format!("{op:?} of two floats")))
        }
    })
}

fn boolean(op: BinOp, a: bool, b: bool) -> Result<Value, ScalarFault> {
    Ok(Value::Bool(match op {
        BinOp::Eq => a == b,
        BinOp::Ne => a != b,
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Lt => !a & b,
        BinOp::Le => a <= b,
        BinOp::Gt => a & !b,
        BinOp::Ge => a >= b,
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Div
        | BinOp::Rem
        | BinOp::Shl
        | BinOp::Shr
        | BinOp::Offset => return Err(ScalarFault::Mismatch(format!("{op:?} of two booleans"))),
    }))
}
