// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The math intrinsics, computed as the compiled program computes them.
//!
//! A call computes at 64 bits when any operand is a 64-bit float, and at
//! its first operand's type otherwise. A float operation is done at that
//! width, so an `f32` intrinsic rounds as the `f32` instruction does. The
//! functions the compiled program reaches through the C math library (the
//! trigonometric ones, `pow`, `exp`, the logarithms, `fmin` and `fmax`) are
//! reached through the same library here. `round` rounds a half to even, as
//! the instruction codegen emits does, and an integer passes `floor`, `ceil`,
//! `round` and `fract` unchanged. The arithmetic a device body proves fits
//! is the checked operator it stands for, which traps on an overflow its
//! proof missed.

use super::integer::Number;
use super::scalar::{ScalarFault, Value};
use crate::ast::math_intrinsic::MathIntrinsic;
use crate::mir::fitting_operator;

/// The float operations an intrinsic is made of, at one width.
trait Real: Copy + PartialOrd {
    const ZERO: Self;
    const ONE: Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, other: Self) -> Self;
    fn div(self, other: Self) -> Self;
    fn unary(self, intrinsic: MathIntrinsic) -> Option<Self>;
    fn binary(self, other: Self, intrinsic: MathIntrinsic) -> Option<Self>;
}

macro_rules! real {
    ($t:ty) => {
        impl Real for $t {
            const ZERO: Self = 0.0;
            const ONE: Self = 1.0;
            fn add(self, other: Self) -> Self {
                self + other
            }
            fn sub(self, other: Self) -> Self {
                self - other
            }
            fn mul(self, other: Self) -> Self {
                self * other
            }
            fn div(self, other: Self) -> Self {
                self / other
            }
            fn unary(self, intrinsic: MathIntrinsic) -> Option<Self> {
                Some(match intrinsic {
                    MathIntrinsic::Abs => self.abs(),
                    MathIntrinsic::Sqrt => self.sqrt(),
                    MathIntrinsic::Floor => self.floor(),
                    MathIntrinsic::Ceil => self.ceil(),
                    MathIntrinsic::Round => self.round_ties_even(),
                    MathIntrinsic::Sin => self.sin(),
                    MathIntrinsic::Cos => self.cos(),
                    MathIntrinsic::Tan => self.tan(),
                    MathIntrinsic::Ln => self.ln(),
                    MathIntrinsic::Exp => self.exp(),
                    MathIntrinsic::Tanh => self.tanh(),
                    MathIntrinsic::Exp2 => self.exp2(),
                    MathIntrinsic::Log2 => self.log2(),
                    MathIntrinsic::Fract => self - self.floor(),
                    MathIntrinsic::Sign => {
                        if self > 0.0 {
                            1.0
                        } else if self < 0.0 {
                            -1.0
                        } else {
                            0.0
                        }
                    }
                    MathIntrinsic::Min
                    | MathIntrinsic::Max
                    | MathIntrinsic::Pow
                    | MathIntrinsic::Atan2
                    | MathIntrinsic::Clamp
                    | MathIntrinsic::Mix
                    | MathIntrinsic::Smoothstep
                    | MathIntrinsic::Step
                    | MathIntrinsic::WrappingAdd
                    | MathIntrinsic::WrappingSub
                    | MathIntrinsic::WrappingMul
                    | MathIntrinsic::FittingAdd
                    | MathIntrinsic::FittingSub
                    | MathIntrinsic::FittingMul
                    | MathIntrinsic::VecDot
                    | MathIntrinsic::VecLength
                    | MathIntrinsic::VecNormalize
                    | MathIntrinsic::VecCross
                    | MathIntrinsic::VecReflect
                    | MathIntrinsic::VecMix
                    | MathIntrinsic::VecFloor
                    | MathIntrinsic::VecCeil
                    | MathIntrinsic::VecFract
                    | MathIntrinsic::VecSqrt
                    | MathIntrinsic::VecAbs
                    | MathIntrinsic::VecMin
                    | MathIntrinsic::VecMax
                    | MathIntrinsic::VecClamp => return None,
                })
            }
            fn binary(self, other: Self, intrinsic: MathIntrinsic) -> Option<Self> {
                Some(match intrinsic {
                    MathIntrinsic::Min => self.min(other),
                    MathIntrinsic::Max => self.max(other),
                    MathIntrinsic::Pow => self.powf(other),
                    MathIntrinsic::Atan2 => self.atan2(other),
                    MathIntrinsic::Step => {
                        if other >= self {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    MathIntrinsic::Abs
                    | MathIntrinsic::Sqrt
                    | MathIntrinsic::Floor
                    | MathIntrinsic::Ceil
                    | MathIntrinsic::Round
                    | MathIntrinsic::Sin
                    | MathIntrinsic::Cos
                    | MathIntrinsic::Tan
                    | MathIntrinsic::Ln
                    | MathIntrinsic::Exp
                    | MathIntrinsic::Tanh
                    | MathIntrinsic::Exp2
                    | MathIntrinsic::Log2
                    | MathIntrinsic::Fract
                    | MathIntrinsic::Sign
                    | MathIntrinsic::Clamp
                    | MathIntrinsic::Mix
                    | MathIntrinsic::Smoothstep
                    | MathIntrinsic::WrappingAdd
                    | MathIntrinsic::WrappingSub
                    | MathIntrinsic::WrappingMul
                    | MathIntrinsic::FittingAdd
                    | MathIntrinsic::FittingSub
                    | MathIntrinsic::FittingMul
                    | MathIntrinsic::VecDot
                    | MathIntrinsic::VecLength
                    | MathIntrinsic::VecNormalize
                    | MathIntrinsic::VecCross
                    | MathIntrinsic::VecReflect
                    | MathIntrinsic::VecMix
                    | MathIntrinsic::VecFloor
                    | MathIntrinsic::VecCeil
                    | MathIntrinsic::VecFract
                    | MathIntrinsic::VecSqrt
                    | MathIntrinsic::VecAbs
                    | MathIntrinsic::VecMin
                    | MathIntrinsic::VecMax
                    | MathIntrinsic::VecClamp => return None,
                })
            }
        }
    };
}

real!(f32);
real!(f64);

/// `intrinsic` applied to `args`.
pub fn apply(intrinsic: MathIntrinsic, args: &[Value]) -> Result<Value, ScalarFault> {
    let refused = || ScalarFault::Mismatch(format!("{intrinsic} of {args:?}"));
    if let (Some(op), &[lhs, rhs]) = (fitting_operator(intrinsic), args) {
        return lhs.binary(op, rhs);
    }
    let first = *args.first().ok_or_else(refused)?;
    if args.iter().any(|arg| matches!(arg, Value::F64(_))) {
        let wide = (args.iter().map(|arg| widened(*arg)))
            .collect::<Option<Vec<f64>>>()
            .ok_or_else(refused)?;
        return real(intrinsic, &wide).map(Value::F64).ok_or_else(refused);
    }
    match first {
        Value::F32(_) => {
            let narrow = (args.iter())
                .map(|arg| match arg {
                    Value::F32(x) => Some(*x),
                    Value::Int { .. }
                    | Value::F64(_)
                    | Value::Bool(_)
                    | Value::Unit
                    | Value::Addr(_) => None,
                })
                .collect::<Option<Vec<f32>>>()
                .ok_or_else(refused)?;
            real(intrinsic, &narrow).map(Value::F32).ok_or_else(refused)
        }
        Value::Int { .. } => integer(intrinsic, args).ok_or_else(refused)?,
        Value::F64(_) | Value::Bool(_) | Value::Unit | Value::Addr(_) => Err(refused()),
    }
}

/// A float operand at 64 bits.
fn widened(value: Value) -> Option<f64> {
    match value {
        Value::F64(x) => Some(x),
        Value::F32(x) => Some(f64::from(x)),
        Value::Int { .. } | Value::Bool(_) | Value::Unit | Value::Addr(_) => None,
    }
}

/// `intrinsic` over floats of one width.
fn real<T: Real>(intrinsic: MathIntrinsic, args: &[T]) -> Option<T> {
    if let (MathIntrinsic::Clamp, &[x, low, high]) = (intrinsic, args) {
        return x
            .binary(low, MathIntrinsic::Max)?
            .binary(high, MathIntrinsic::Min);
    }
    if let (MathIntrinsic::Mix, &[a, b, t]) = (intrinsic, args) {
        return Some(a.mul(T::ONE.sub(t)).add(b.mul(t)));
    }
    if let (MathIntrinsic::Smoothstep, &[low, high, x]) = (intrinsic, args) {
        let t = real(
            MathIntrinsic::Clamp,
            &[x.sub(low).div(high.sub(low)), T::ZERO, T::ONE],
        )?;
        let two = T::ONE.add(T::ONE);
        let three = two.add(T::ONE);
        return Some(t.mul(t).mul(three.sub(two.mul(t))));
    }
    if let &[x] = args {
        return x.unary(intrinsic);
    }
    if let &[a, b] = args {
        return a.binary(b, intrinsic);
    }
    None
}

/// `min` or `max` of two integers of `width`, ordered as its signedness
/// orders them; `None` for two values of different signedness.
fn integer_min_max(
    intrinsic: MathIntrinsic,
    width: super::integer::Width,
    bits: u128,
    other: u128,
) -> Option<u128> {
    let less = match (width.number(bits), width.number(other)) {
        (Number::Signed(a), Number::Signed(b)) => a < b,
        (Number::Unsigned(a), Number::Unsigned(b)) => a < b,
        (Number::Signed(_), Number::Unsigned(_)) | (Number::Unsigned(_), Number::Signed(_)) => {
            return None
        }
    };
    Some(if less == (intrinsic == MathIntrinsic::Min) {
        bits
    } else {
        other
    })
}

/// `intrinsic` over integers: the result, or why it has none; `None` for
/// an intrinsic that takes no integer.
fn integer(intrinsic: MathIntrinsic, args: &[Value]) -> Option<Result<Value, ScalarFault>> {
    let ints: Vec<(u128, super::integer::Width)> = (args.iter())
        .map(|arg| match arg {
            Value::Int { bits, width } => Some((*bits, *width)),
            Value::F32(_) | Value::F64(_) | Value::Bool(_) | Value::Unit | Value::Addr(_) => None,
        })
        .collect::<Option<_>>()?;
    let &(bits, width) = ints.first()?;
    let int = |bits: u128| Value::Int { bits, width };
    let passes_through = matches!(
        intrinsic,
        MathIntrinsic::Floor | MathIntrinsic::Ceil | MathIntrinsic::Round | MathIntrinsic::Fract
    );
    if let (true, [_]) = (passes_through, ints.as_slice()) {
        return Some(Ok(int(bits)));
    }
    if let (MathIntrinsic::Abs, [_]) = (intrinsic, ints.as_slice()) {
        return Some(match width.number(bits) {
            Number::Signed(value) => (value.checked_abs())
                .and_then(|value| width.holding(Number::Signed(value)))
                .map(int)
                .ok_or(ScalarFault::Overflow),
            Number::Unsigned(_) => Ok(int(bits)),
        });
    }
    if let (MathIntrinsic::Clamp, [_, (low, _), (high, _)]) = (intrinsic, ints.as_slice()) {
        let raised = integer_min_max(MathIntrinsic::Max, width, bits, *low)?;
        return integer_min_max(MathIntrinsic::Min, width, raised, *high).map(|bits| Ok(int(bits)));
    }
    let [_, (other, _)] = ints.as_slice() else {
        return None;
    };
    let other = *other;
    Some(Ok(int(match intrinsic {
        MathIntrinsic::Min | MathIntrinsic::Max => integer_min_max(intrinsic, width, bits, other)?,
        MathIntrinsic::WrappingAdd => width.wrap(bits.wrapping_add(other)),
        MathIntrinsic::WrappingSub => width.wrap(bits.wrapping_sub(other)),
        MathIntrinsic::WrappingMul => width.wrap(bits.wrapping_mul(other)),
        MathIntrinsic::Abs
        | MathIntrinsic::Pow
        | MathIntrinsic::Sqrt
        | MathIntrinsic::Floor
        | MathIntrinsic::Ceil
        | MathIntrinsic::Round
        | MathIntrinsic::Sin
        | MathIntrinsic::Cos
        | MathIntrinsic::Tan
        | MathIntrinsic::Ln
        | MathIntrinsic::Exp
        | MathIntrinsic::Tanh
        | MathIntrinsic::Exp2
        | MathIntrinsic::Log2
        | MathIntrinsic::Atan2
        | MathIntrinsic::Fract
        | MathIntrinsic::Clamp
        | MathIntrinsic::Mix
        | MathIntrinsic::Smoothstep
        | MathIntrinsic::Step
        | MathIntrinsic::Sign
        | MathIntrinsic::FittingAdd
        | MathIntrinsic::FittingSub
        | MathIntrinsic::FittingMul
        | MathIntrinsic::VecDot
        | MathIntrinsic::VecLength
        | MathIntrinsic::VecNormalize
        | MathIntrinsic::VecCross
        | MathIntrinsic::VecReflect
        | MathIntrinsic::VecMix
        | MathIntrinsic::VecFloor
        | MathIntrinsic::VecCeil
        | MathIntrinsic::VecFract
        | MathIntrinsic::VecSqrt
        | MathIntrinsic::VecAbs
        | MathIntrinsic::VecMin
        | MathIntrinsic::VecMax
        | MathIntrinsic::VecClamp => return None,
    })))
}
