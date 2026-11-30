// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Integers at the widths MIR declares, and the arithmetic on them as the
//! compiled program does it.
//!
//! An integer is held as its bits: the low `width.bits` of a `u128`, the
//! rest zero, read as a signed or an unsigned number by its width. So every
//! width up to `u128` holds every value it can, and an operation is checked
//! in the domain its width says: a signed `+` overflows past `i64::MAX`, an
//! unsigned one past `u64::MAX`. Two operands of different widths meet at
//! the wider, the narrower extended without its sign when either is
//! unsigned, as codegen extends them; a comparison across signedness
//! compares the two numbers.

use super::scalar::ScalarFault;
use crate::ast::literal::IntegerLiteral;
use crate::ast::types::TypeKind;
use crate::mir::rvalue::BinOp;

/// The integer types, with each one's width and sign.
const WIDTHS: [(TypeKind, u32, bool); 11] = [
    (TypeKind::Int, 64, true),
    (TypeKind::I64, 64, true),
    (TypeKind::I8, 8, true),
    (TypeKind::I16, 16, true),
    (TypeKind::I32, 32, true),
    (TypeKind::I128, 128, true),
    (TypeKind::U8, 8, false),
    (TypeKind::U16, 16, false),
    (TypeKind::U32, 32, false),
    (TypeKind::U64, 64, false),
    (TypeKind::U128, 128, false),
];

/// An integer's width and whether it is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Width {
    pub bits: u32,
    pub signed: bool,
}

/// An integer as a number: by its width's sign, signed or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    Signed(i128),
    Unsigned(u128),
}

impl Width {
    /// The width of the integer type `kind`; `None` for any other type.
    pub fn of(kind: &TypeKind) -> Option<Width> {
        (WIDTHS.iter())
            .find(|(candidate, _, _)| candidate == kind)
            .map(|(_, bits, signed)| Width {
                bits: *bits,
                signed: *signed,
            })
    }

    /// The bits of a value of this width.
    pub fn mask(self) -> u128 {
        if self.bits == 128 {
            u128::MAX
        } else {
            (1u128 << self.bits) - 1
        }
    }

    /// The least number a signed width holds.
    fn least(self) -> i128 {
        i128::MIN >> (128 - self.bits)
    }

    /// `bits` cut to this width, as a wrapping operation leaves them.
    pub fn wrap(self, bits: u128) -> u128 {
        bits & self.mask()
    }

    /// The number `bits` is at this width.
    pub fn number(self, bits: u128) -> Number {
        if !self.signed {
            return Number::Unsigned(bits);
        }
        let shift = 128 - self.bits;
        Number::Signed(((bits << shift) as i128) >> shift)
    }

    /// The bits of `number` at this width, when the width holds it.
    pub fn holding(self, number: Number) -> Option<u128> {
        let fits = match (number, self.signed) {
            (Number::Signed(value), true) => {
                let shift = 128 - self.bits;
                ((value << shift) >> shift) == value
            }
            (Number::Signed(value), false) => value >= 0 && (value as u128) <= self.mask(),
            (Number::Unsigned(value), true) => value <= (self.mask() >> 1),
            (Number::Unsigned(value), false) => value <= self.mask(),
        };
        fits.then(|| self.wrap(number.bits()))
    }

    /// The narrowest width both `self` and `other` meet at: the wider of
    /// the two, unsigned when either is.
    fn meeting(self, other: Width) -> Width {
        Width {
            bits: self.bits.max(other.bits),
            signed: self.signed && other.signed,
        }
    }

    /// `bits`, of this width, extended to `wider`: without the sign when
    /// `wider` is unsigned, as codegen extends a mixed pair.
    fn extended(self, bits: u128, wider: Width) -> u128 {
        if wider.signed {
            wider.wrap(self.number(bits).bits())
        } else {
            bits
        }
    }
}

impl Number {
    /// The number's two's-complement bits.
    pub fn bits(self) -> u128 {
        match self {
            Number::Signed(value) => value as u128,
            Number::Unsigned(value) => value,
        }
    }

    /// The number as a float.
    pub fn to_f64(self) -> f64 {
        match self {
            Number::Signed(value) => value as f64,
            Number::Unsigned(value) => value as f64,
        }
    }

    /// The number as a 32-bit float, rounded once.
    pub fn to_f32(self) -> f32 {
        match self {
            Number::Signed(value) => value as f32,
            Number::Unsigned(value) => value as f32,
        }
    }
}

/// The number a literal spells.
pub fn literal_number(literal: &IntegerLiteral) -> Number {
    match literal {
        IntegerLiteral::U128(value) => Number::Unsigned(*value),
        IntegerLiteral::U64(value) => Number::Unsigned(u128::from(*value)),
        IntegerLiteral::I8(_)
        | IntegerLiteral::I16(_)
        | IntegerLiteral::I32(_)
        | IntegerLiteral::I64(_)
        | IntegerLiteral::I128(_)
        | IntegerLiteral::U8(_)
        | IntegerLiteral::U16(_)
        | IntegerLiteral::U32(_) => Number::Signed(literal.to_i128()),
    }
}

/// The bits of the float `value` converted to `width`, saturating: past the
/// width's least or greatest value it is that value, and NaN is zero.
pub fn saturated(value: f64, width: Width) -> u128 {
    if width.signed {
        let shift = 128 - width.bits;
        let (low, high) = (i128::MIN >> shift, i128::MAX >> shift);
        width.wrap((value as i128).clamp(low, high) as u128)
    } else {
        (value as u128).min(width.mask())
    }
}

/// `op` applied to the integers `a` of `width_a` and `b` of `width_b`: the
/// result's bits and width, or a comparison's answer.
pub fn integer(
    op: BinOp,
    (a, width_a): (u128, Width),
    (b, width_b): (u128, Width),
) -> Result<Result<(u128, Width), bool>, ScalarFault> {
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        return Ok(Ok((shift(op, a, b, width_a), width_a)));
    }
    let comparison = compare(op, (a, width_a), (b, width_b));
    if let Some(answer) = comparison {
        return Ok(Err(answer));
    }
    let width = width_a.meeting(width_b);
    let (a, b) = (width_a.extended(a, width), width_b.extended(b, width));
    let bits = match op {
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Add => arithmetic(Arith::Add, (a, b), width)?,
        BinOp::Sub => arithmetic(Arith::Sub, (a, b), width)?,
        BinOp::Mul => arithmetic(Arith::Mul, (a, b), width)?,
        BinOp::Div => arithmetic(Arith::Div, (a, b), width)?,
        BinOp::Rem => arithmetic(Arith::Rem, (a, b), width)?,
        BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::Shl
        | BinOp::Shr
        | BinOp::Offset => {
            return Err(ScalarFault::Mismatch(format!("{op:?} of two integers")));
        }
    };
    Ok(Ok((bits, width)))
}

/// `a` shifted by `b` bits, taken modulo the width as the machine takes it:
/// a right shift keeps the sign of a signed value.
fn shift(op: BinOp, a: u128, b: u128, width: Width) -> u128 {
    let amount = (b % u128::from(width.bits)) as u32;
    if op != BinOp::Shr {
        return width.wrap(a << amount);
    }
    let shifted = match width.number(a) {
        Number::Signed(value) => (value >> amount) as u128,
        Number::Unsigned(value) => value >> amount,
    };
    width.wrap(shifted)
}

/// The answer of a comparison `op` of two integers, by their numbers;
/// `None` when `op` compares nothing.
fn compare(op: BinOp, (a, width_a): (u128, Width), (b, width_b): (u128, Width)) -> Option<bool> {
    let ordering = order(width_a.number(a), width_b.number(b));
    Some(match op {
        BinOp::Eq => ordering.is_eq(),
        BinOp::Ne => ordering.is_ne(),
        BinOp::Lt => ordering.is_lt(),
        BinOp::Le => ordering.is_le(),
        BinOp::Gt => ordering.is_gt(),
        BinOp::Ge => ordering.is_ge(),
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Div
        | BinOp::Rem
        | BinOp::BitAnd
        | BinOp::BitOr
        | BinOp::BitXor
        | BinOp::Shl
        | BinOp::Shr
        | BinOp::Offset => return None,
    })
}

/// How two numbers order, whatever their signs.
fn order(a: Number, b: Number) -> std::cmp::Ordering {
    match (a, b) {
        (Number::Signed(a), Number::Signed(b)) => a.cmp(&b),
        (Number::Unsigned(a), Number::Unsigned(b)) => a.cmp(&b),
        (Number::Signed(a), Number::Unsigned(b)) => {
            if a < 0 {
                std::cmp::Ordering::Less
            } else {
                (a as u128).cmp(&b)
            }
        }
        (Number::Unsigned(_), Number::Signed(_)) => order(b, a).reverse(),
    }
}

/// An arithmetic operator, checked in the domain its operands' width says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl Arith {
    fn signed(self, a: i128, b: i128) -> Option<i128> {
        match self {
            Arith::Add => a.checked_add(b),
            Arith::Sub => a.checked_sub(b),
            Arith::Mul => a.checked_mul(b),
            Arith::Div => a.checked_div(b),
            Arith::Rem => a.checked_rem(b),
        }
    }

    fn unsigned(self, a: u128, b: u128) -> Option<u128> {
        match self {
            Arith::Add => a.checked_add(b),
            Arith::Sub => a.checked_sub(b),
            Arith::Mul => a.checked_mul(b),
            Arith::Div => a.checked_div(b),
            Arith::Rem => a.checked_rem(b),
        }
    }

    /// The fault a zero divisor is, when the operator divides.
    fn by_zero(self) -> Option<ScalarFault> {
        match self {
            Arith::Div => Some(ScalarFault::DivisionByZero),
            Arith::Rem => Some(ScalarFault::RemainderByZero),
            Arith::Add | Arith::Sub | Arith::Mul => None,
        }
    }
}

/// `op` applied to the bits `a` and `b`, both at `width`, checked in the
/// width's domain: the result's bits, or why it has none.
fn arithmetic(op: Arith, (a, b): (u128, u128), width: Width) -> Result<u128, ScalarFault> {
    if b == 0 {
        if let Some(fault) = op.by_zero() {
            return Err(fault);
        }
    }
    let result = match (width.number(a), width.number(b)) {
        // `MIN % -1` is the remainder of a division that overflows, so it
        // overflows with it rather than being zero.
        (Number::Signed(a), Number::Signed(-1)) if op == Arith::Rem && a == width.least() => None,
        (Number::Signed(a), Number::Signed(b)) => op.signed(a, b).map(Number::Signed),
        (Number::Unsigned(a), Number::Unsigned(b)) => op.unsigned(a, b).map(Number::Unsigned),
        (Number::Signed(_), Number::Unsigned(_)) | (Number::Unsigned(_), Number::Signed(_)) => {
            return Err(ScalarFault::Mismatch(format!("{op:?} across signedness")));
        }
    };
    (result.and_then(|number| width.holding(number))).ok_or(ScalarFault::Overflow)
}
