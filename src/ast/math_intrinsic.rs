// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! High-level math intrinsic operations.
//!
//! These operations are lowered to either CPU libm/Cranelift intrinsics
//! or GPU built-in functions depending on the backend.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MathIntrinsic {
    Abs,
    Min,
    Max,
    Pow,
    Sqrt,
    Floor,
    Ceil,
    Round,
    Sin,
    Cos,
    Tan,
    Ln,
    Exp,
    Tanh,
    Exp2,
    Log2,
    Atan2,
    Fract,
    Clamp,
    Mix,
    Smoothstep,
    Step,
    Sign,
    /// Integer `+`, `-` and `*` that wrap at the result width instead of
    /// trapping on overflow, for code that means to wrap — a hash, a checksum.
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    /// The program's checked integer `+`, `-` and `*` on operands a device
    /// body's value ranges prove keep the exact result inside the values the
    /// device computes its type in: emitted as the plain operator there,
    /// since it cannot wrap, and as the checked operator anywhere else.
    /// Never spelled by a program; `--verify-mir` re-derives each proof.
    FittingAdd,
    FittingSub,
    FittingMul,
    /// A vector builtin computed on the whole vector, which only a device
    /// body holds: host code, and device code on an integer vector, computes
    /// the builtin over the vector's components instead.
    VecDot,
    VecLength,
    VecNormalize,
    VecCross,
    VecReflect,
    VecMix,
    /// A scalar function a vector applies to each component of, computed on
    /// the whole vector, which only a device body holds a float vector for:
    /// host code, and device code on an integer vector, applies the scalar
    /// function to each component instead.
    VecFloor,
    VecCeil,
    VecFract,
    VecSqrt,
    VecAbs,
    VecMin,
    VecMax,
    VecClamp,
}

/// How a scalar math function applies to each component of a
/// compiler-known vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentwiseForm {
    /// The intrinsic a device body computes the function with on a whole
    /// float vector.
    pub whole_vector: MathIntrinsic,
    /// How many arguments the function takes.
    pub arity: usize,
    /// How many leading arguments may be the vector: the other arguments are
    /// the same vector or a number, which applies to every component.
    pub vector_positions: usize,
    /// Whether the function takes only floats, as `floor` does, rather than
    /// any number, as `abs` does.
    pub floats_only: bool,
}

impl MathIntrinsic {
    /// How `self` applies to each component of a vector, for a function a
    /// vector takes; `None` for any other.
    pub fn componentwise(self) -> Option<ComponentwiseForm> {
        let (whole_vector, arity, vector_positions, floats_only) = match self {
            Self::Floor => (Self::VecFloor, 1, 1, true),
            Self::Ceil => (Self::VecCeil, 1, 1, true),
            Self::Fract => (Self::VecFract, 1, 1, true),
            Self::Sqrt => (Self::VecSqrt, 1, 1, true),
            Self::Abs => (Self::VecAbs, 1, 1, false),
            Self::Min => (Self::VecMin, 2, 2, false),
            Self::Max => (Self::VecMax, 2, 2, false),
            Self::Clamp => (Self::VecClamp, 3, 1, false),
            Self::Pow
            | Self::Round
            | Self::Sin
            | Self::Cos
            | Self::Tan
            | Self::Ln
            | Self::Exp
            | Self::Tanh
            | Self::Exp2
            | Self::Log2
            | Self::Atan2
            | Self::Mix
            | Self::Smoothstep
            | Self::Step
            | Self::Sign
            | Self::WrappingAdd
            | Self::WrappingSub
            | Self::WrappingMul
            | Self::FittingAdd
            | Self::FittingSub
            | Self::FittingMul
            | Self::VecDot
            | Self::VecLength
            | Self::VecNormalize
            | Self::VecCross
            | Self::VecReflect
            | Self::VecMix
            | Self::VecFloor
            | Self::VecCeil
            | Self::VecFract
            | Self::VecSqrt
            | Self::VecAbs
            | Self::VecMin
            | Self::VecMax
            | Self::VecClamp => return None,
        };
        Some(ComponentwiseForm {
            whole_vector,
            arity,
            vector_positions,
            floats_only,
        })
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "abs" => Some(MathIntrinsic::Abs),
            "min" => Some(MathIntrinsic::Min),
            "max" => Some(MathIntrinsic::Max),
            "pow" => Some(MathIntrinsic::Pow),
            "sqrt" => Some(MathIntrinsic::Sqrt),
            "floor" => Some(MathIntrinsic::Floor),
            "ceil" => Some(MathIntrinsic::Ceil),
            "round" => Some(MathIntrinsic::Round),
            "sin" => Some(MathIntrinsic::Sin),
            "cos" => Some(MathIntrinsic::Cos),
            "tan" => Some(MathIntrinsic::Tan),
            "log" => Some(MathIntrinsic::Ln),
            "exp" => Some(MathIntrinsic::Exp),
            "tanh" => Some(MathIntrinsic::Tanh),
            "exp2" => Some(MathIntrinsic::Exp2),
            "log2" => Some(MathIntrinsic::Log2),
            "atan2" => Some(MathIntrinsic::Atan2),
            "fract" => Some(MathIntrinsic::Fract),
            "clamp" => Some(MathIntrinsic::Clamp),
            "mix" => Some(MathIntrinsic::Mix),
            "smoothstep" => Some(MathIntrinsic::Smoothstep),
            "step" => Some(MathIntrinsic::Step),
            "sign" => Some(MathIntrinsic::Sign),
            "wrapping_add" => Some(MathIntrinsic::WrappingAdd),
            "wrapping_sub" => Some(MathIntrinsic::WrappingSub),
            "wrapping_mul" => Some(MathIntrinsic::WrappingMul),
            _ => None,
        }
    }
}

impl fmt::Display for MathIntrinsic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            MathIntrinsic::Abs => "abs",
            MathIntrinsic::Min => "min",
            MathIntrinsic::Max => "max",
            MathIntrinsic::Pow => "pow",
            MathIntrinsic::Sqrt => "sqrt",
            MathIntrinsic::Floor => "floor",
            MathIntrinsic::Ceil => "ceil",
            MathIntrinsic::Round => "round",
            MathIntrinsic::Sin => "sin",
            MathIntrinsic::Cos => "cos",
            MathIntrinsic::Tan => "tan",
            MathIntrinsic::Ln => "ln",
            MathIntrinsic::Exp => "exp",
            MathIntrinsic::Tanh => "tanh",
            MathIntrinsic::Exp2 => "exp2",
            MathIntrinsic::Log2 => "log2",
            MathIntrinsic::Atan2 => "atan2",
            MathIntrinsic::Fract => "fract",
            MathIntrinsic::Clamp => "clamp",
            MathIntrinsic::Mix => "mix",
            MathIntrinsic::Smoothstep => "smoothstep",
            MathIntrinsic::Step => "step",
            MathIntrinsic::Sign => "sign",
            MathIntrinsic::WrappingAdd => "wrapping_add",
            MathIntrinsic::WrappingSub => "wrapping_sub",
            MathIntrinsic::WrappingMul => "wrapping_mul",
            MathIntrinsic::FittingAdd => "fitting_add",
            MathIntrinsic::FittingSub => "fitting_sub",
            MathIntrinsic::FittingMul => "fitting_mul",
            MathIntrinsic::VecDot => "dot",
            MathIntrinsic::VecLength => "length",
            MathIntrinsic::VecNormalize => "normalize",
            MathIntrinsic::VecCross => "cross",
            MathIntrinsic::VecReflect => "reflect",
            MathIntrinsic::VecMix => "mix",
            MathIntrinsic::VecFloor => "floor",
            MathIntrinsic::VecCeil => "ceil",
            MathIntrinsic::VecFract => "fract",
            MathIntrinsic::VecSqrt => "sqrt",
            MathIntrinsic::VecAbs => "abs",
            MathIntrinsic::VecMin => "min",
            MathIntrinsic::VecMax => "max",
            MathIntrinsic::VecClamp => "clamp",
        };
        write!(f, "{}", s)
    }
}
