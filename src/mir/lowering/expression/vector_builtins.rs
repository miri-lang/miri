// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The vector builtins `dot`, `length`, `normalize`, `cross`, `reflect` and
//! `mix` on a compiler-known vector.
//!
//! Where a vector operator is lowered component by component (always in host
//! code, which holds a vector as its bytes, and in device code for a vector of
//! integers), a builtin is too: each is spelled here, once, as the formula WGSL
//! gives it, over the scalar operations every backend already computes. So the
//! host's value is the device's to float rounding, and a function a kernel and
//! `main` both call computes the same arithmetic in both:
//!
//! - `dot(a, b)` is `a.x * b.x + a.y * b.y + …`, summed in component order;
//! - `length(a)` is `sqrt(dot(a, a))`, so a vector whose squared components
//!   pass the component's range has an infinite length, as WGSL's accuracy
//!   rule for it allows;
//! - `normalize(a)` divides each component by `length(a)`, so the zero vector
//!   normalizes to NaN components, one of the values WGSL leaves open;
//! - `cross(a, b)` is `(a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z,
//!   a.x * b.y - a.y * b.x)`, each product and difference an operation of the
//!   component's type, which an integer component overflowing traps;
//! - `reflect(e1, e2)` is `e1 - 2 * dot(e2, e1) * e2`;
//! - `mix(a, b, t)` is the scalar `mix` of each pair of components, weighed by
//!   a scalar `t` converted once to the component type or by `t`'s component
//!   at the same index.
//!
//! A float vector in device code keeps the whole builtin, which WGSL computes
//! natively.

use crate::ast::expression::Expression;
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::types::{vec_type_dim, Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{BinOp, Constant, MathIntrinsic, Operand, Place, Rvalue, StatementKind};

use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::expression::binary_expr::{
    combined_components, component_source, componentwise_component_type, gathered_vector,
    ComponentSource,
};
use crate::mir::lowering::helpers::{ensure_place, resolve_type};
use crate::mir::lowering::sequencing::lower_operand;

/// A vector builtin, named by the function a program calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VectorBuiltin {
    Dot,
    Length,
    Normalize,
    Cross,
    Reflect,
    Mix,
}

impl VectorBuiltin {
    /// The builtin a call of the function `name` reaches, when its first
    /// argument is a compiler-known vector.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "dot" => Self::Dot,
            "length" => Self::Length,
            "normalize" => Self::Normalize,
            "cross" => Self::Cross,
            "reflect" => Self::Reflect,
            "mix" => Self::Mix,
            _ => return None,
        })
    }

    /// The intrinsic a device body computes the whole builtin with.
    fn whole_vector_intrinsic(self) -> MathIntrinsic {
        match self {
            Self::Dot => MathIntrinsic::VecDot,
            Self::Length => MathIntrinsic::VecLength,
            Self::Normalize => MathIntrinsic::VecNormalize,
            Self::Cross => MathIntrinsic::VecCross,
            Self::Reflect => MathIntrinsic::VecReflect,
            Self::Mix => MathIntrinsic::VecMix,
        }
    }

    /// How many arguments the builtin takes, as the type checker accepted it.
    fn arity(self) -> usize {
        match self {
            Self::Length | Self::Normalize => 1,
            Self::Dot | Self::Cross | Self::Reflect => 2,
            Self::Mix => 3,
        }
    }
}

/// The component type and count of the vector a builtin computes over, and
/// where the call is written.
#[derive(Clone, Copy)]
struct Components<'t> {
    ty: &'t Type,
    dim: u8,
    span: Span,
}

/// Lower a call of the function `name` with `args` as a vector builtin, into
/// `dest` or a fresh temp of the call's type. `None` when `name` names no
/// builtin or the first argument is no compiler-known vector: a program's own
/// `Vec3` and its own `normalize` are ordinary code.
pub(crate) fn try_lower_vector_builtin(
    ctx: &mut LoweringContext,
    name: &str,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some(builtin) = VectorBuiltin::named(name) else {
        return Ok(None);
    };
    let Some(first) = args.first() else {
        return Ok(None);
    };
    let vector_ty = resolve_type(ctx.type_checker, first);
    let Some(dim) = vec_type_dim(&vector_ty.kind) else {
        return Ok(None);
    };
    if args.len() != builtin.arity() {
        return Err(LoweringError::unsupported_expression(
            format!("`{name}` called with {} arguments", args.len()),
            expr.span,
        ));
    }
    let mut operands = Vec::with_capacity(args.len());
    for arg in args {
        operands.push(lower_operand(ctx, arg)?);
    }
    let result_ty = ctx.resolved_type(expr);
    let Some(ty) = componentwise_component_type(ctx, &vector_ty) else {
        let rvalue = Rvalue::MathIntrinsic(builtin.whole_vector_intrinsic(), operands);
        return Ok(Some(assign_result(ctx, result_ty, rvalue, expr.span, dest)));
    };
    let at = Components {
        ty: &ty,
        dim,
        span: expr.span,
    };
    let weight_ty = args
        .get(2)
        .map(|weight| resolve_type(ctx.type_checker, weight));
    let call = BuiltinCall {
        builtin,
        operands,
        weight_ty,
    };
    let result = lower_componentwise(ctx, call, at, (result_ty, dest))?;
    Ok(Some(result))
}

/// A builtin, its lowered arguments, and the type of `mix`'s weight.
struct BuiltinCall {
    builtin: VectorBuiltin,
    operands: Vec<Operand>,
    weight_ty: Option<Type>,
}

/// Lower `call` over the components `at` describes, into `dest` or a fresh
/// temp of `result_ty`.
fn lower_componentwise(
    ctx: &mut LoweringContext,
    call: BuiltinCall,
    at: Components,
    (result_ty, dest): (Type, Option<Place>),
) -> Result<Operand, LoweringError> {
    let BuiltinCall {
        builtin,
        mut operands,
        weight_ty,
    } = call;
    let weight = (operands.len() == 3).then(|| operands.pop()).flatten();
    let mut vectors = operands
        .into_iter()
        .map(|operand| ComponentSource::Vector(ensure_place(ctx, operand, at.span)));
    let a = vectors
        .next()
        .ok_or_else(|| missing_argument(builtin, at))?;
    let b = vectors.next();
    let second = || b.as_ref().ok_or_else(|| missing_argument(builtin, at));
    let span = at.span;
    let gathered = match builtin {
        VectorBuiltin::Dot => {
            let product = dot_product(ctx, (&a, second()?), at)?;
            return Ok(assign_result(
                ctx,
                result_ty,
                Rvalue::Use(product),
                span,
                dest,
            ));
        }
        VectorBuiltin::Length => {
            let length = vector_length(ctx, &a, at)?;
            return Ok(assign_result(
                ctx,
                result_ty,
                Rvalue::Use(length),
                span,
                dest,
            ));
        }
        VectorBuiltin::Normalize => normalized(ctx, &a, at)?,
        VectorBuiltin::Cross => cross_product(ctx, (&a, second()?), at),
        VectorBuiltin::Reflect => reflection(ctx, (&a, second()?), at)?,
        VectorBuiltin::Mix => {
            let weight = weight
                .zip(weight_ty)
                .ok_or_else(|| missing_argument(builtin, at))?;
            blend(ctx, (&a, second()?), weight, at)
        }
    };
    Ok(gathered_vector(ctx, result_ty, gathered, span, dest))
}

/// The internal error for a builtin reaching lowering without the arguments
/// the type checker requires of it.
fn missing_argument(builtin: VectorBuiltin, at: Components) -> LoweringError {
    LoweringError::unsupported_expression(
        format!("`{builtin:?}` lowered without its arguments"),
        at.span,
    )
}

/// `dot(a, b)`: the products of the components at each index, summed in
/// index order.
fn dot_product(
    ctx: &mut LoweringContext,
    sides: (&ComponentSource, &ComponentSource),
    at: Components,
) -> Result<Operand, LoweringError> {
    let products = combined_components(ctx, BinOp::Mul, sides, (at.ty, at.dim), at.span);
    let sum = products.into_iter().reduce(|sum, term| {
        let added = Rvalue::BinaryOp(BinOp::Add, Box::new(sum), Box::new(term));
        Operand::Copy(scalar(ctx, at.ty, added, at.span))
    });
    sum.ok_or_else(|| LoweringError::unsupported_expression("a vector of no components", at.span))
}

/// `length(a)`: the square root of `dot(a, a)`.
fn vector_length(
    ctx: &mut LoweringContext,
    a: &ComponentSource,
    at: Components,
) -> Result<Operand, LoweringError> {
    let squared = dot_product(ctx, (a, a), at)?;
    let root = Rvalue::MathIntrinsic(MathIntrinsic::Sqrt, vec![squared]);
    Ok(Operand::Copy(scalar(ctx, at.ty, root, at.span)))
}

/// `normalize(a)`: each component divided by `length(a)`.
fn normalized(
    ctx: &mut LoweringContext,
    a: &ComponentSource,
    at: Components,
) -> Result<Vec<Operand>, LoweringError> {
    let length = vector_length(ctx, a, at)?;
    let length = ComponentSource::Broadcast(ensure_place(ctx, length, at.span));
    Ok(combined_components(
        ctx,
        BinOp::Div,
        (a, &length),
        (at.ty, at.dim),
        at.span,
    ))
}

/// `cross(a, b)`: each component the difference of the two products of the
/// other two components.
fn cross_product(
    ctx: &mut LoweringContext,
    (a, b): (&ComponentSource, &ComponentSource),
    at: Components,
) -> Vec<Operand> {
    let product = |ctx: &mut LoweringContext, l: usize, r: usize| {
        let rvalue = Rvalue::BinaryOp(
            BinOp::Mul,
            Box::new(a.component(l)),
            Box::new(b.component(r)),
        );
        Operand::Copy(scalar(ctx, at.ty, rvalue, at.span))
    };
    [(1, 2), (2, 0), (0, 1)]
        .into_iter()
        .map(|(i, j)| {
            let (left, right) = (product(ctx, i, j), product(ctx, j, i));
            let difference = Rvalue::BinaryOp(BinOp::Sub, Box::new(left), Box::new(right));
            Operand::Copy(scalar(ctx, at.ty, difference, at.span))
        })
        .collect()
}

/// `reflect(e1, e2)`: `e1 - 2 * dot(e2, e1) * e2`.
fn reflection(
    ctx: &mut LoweringContext,
    (incident, normal): (&ComponentSource, &ComponentSource),
    at: Components,
) -> Result<Vec<Operand>, LoweringError> {
    let along = dot_product(ctx, (normal, incident), at)?;
    let two = Rvalue::Cast(Box::new(int_constant(2, at.span)), at.ty.clone());
    let two = Operand::Copy(scalar(ctx, at.ty, two, at.span));
    let twice = Rvalue::BinaryOp(BinOp::Mul, Box::new(two), Box::new(along));
    let scale = ComponentSource::Broadcast(scalar(ctx, at.ty, twice, at.span));
    let offsets = combined_components(ctx, BinOp::Mul, (&scale, normal), (at.ty, at.dim), at.span);
    Ok(offsets
        .into_iter()
        .enumerate()
        .map(|(index, offset)| {
            let rvalue = Rvalue::BinaryOp(
                BinOp::Sub,
                Box::new(incident.component(index)),
                Box::new(offset),
            );
            Operand::Copy(scalar(ctx, at.ty, rvalue, at.span))
        })
        .collect())
}

/// `mix(a, b, t)`: the scalar `mix` of each pair of components, weighed by a
/// scalar weight converted to the component type or by the weight vector's
/// component at the same index.
fn blend(
    ctx: &mut LoweringContext,
    (a, b): (&ComponentSource, &ComponentSource),
    (weight, weight_ty): (Operand, Type),
    at: Components,
) -> Vec<Operand> {
    let weight = component_source(ctx, (&weight_ty, &weight), at.ty, at.span);
    (0..usize::from(at.dim))
        .map(|index| {
            let parts = vec![
                a.component(index),
                b.component(index),
                weight.component(index),
            ];
            let rvalue = Rvalue::MathIntrinsic(MathIntrinsic::Mix, parts);
            Operand::Copy(scalar(ctx, at.ty, rvalue, at.span))
        })
        .collect()
}

/// A fresh temp of `ty` assigned `rvalue`.
fn scalar(ctx: &mut LoweringContext, ty: &Type, rvalue: Rvalue, span: Span) -> Place {
    let temp = Place::new(ctx.push_temp(ty.clone(), span));
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(temp.clone(), rvalue),
        span,
    });
    temp
}

/// The `int` constant `value`.
fn int_constant(value: i32, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: Literal::Integer(IntegerLiteral::I32(value)),
    }))
}

/// `rvalue`, of type `ty`, assigned to `dest` or a fresh temp, and read.
fn assign_result(
    ctx: &mut LoweringContext,
    ty: Type,
    rvalue: Rvalue,
    span: Span,
    dest: Option<Place>,
) -> Operand {
    let target = dest.unwrap_or_else(|| Place::new(ctx.push_temp(ty, span)));
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(target.clone(), rvalue),
        span,
    });
    Operand::Copy(target)
}
