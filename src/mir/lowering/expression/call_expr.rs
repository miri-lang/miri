// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{
    is_atomic_integer_buffer, shuffle_offset_past_every_subgroup, vec_type_dim, Type, TypeKind,
    MAX_SUBGROUP_LANES,
};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::{AtomicOnHost, LoweringError};
use crate::error::syntax::Span;
use crate::mir::backend::gpu::GpuAtomicOp;
use crate::mir::backend::BackendMetadata;
use crate::mir::{
    AggregateKind, Constant, Dimension, GpuIntrinsic, MathIntrinsic, Operand, Place, PlaceElem,
    Rvalue, StatementKind as MirStatementKind,
};
use crate::type_checker::atomic_buffers::atomic_buffer_mismatch;

use std::rc::Rc;

use crate::mir::lowering::context::{LoweringContext, NameBinding};
use crate::mir::lowering::control_flow::lower_call;
use crate::mir::lowering::dispatch;
use crate::mir::lowering::expression::field_intrinsic;
use crate::mir::lowering::expression::index_expr::ensure_index_local;
use crate::mir::lowering::expression::testing_intrinsic;
use crate::mir::lowering::helpers::{ensure_place, index_at_int, resolve_type};
use crate::mir::lowering::sequencing::lower_operand;
use crate::mir::lowering::variable;

pub(crate) fn lower_call_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Call(func, args) = &expr.node else {
        unreachable!()
    };
    let result = lower_call_form(ctx, expr, func, args, dest)?;
    end_consumed_arguments(ctx, func, args, expr.span)?;
    Ok(result)
}

/// End every binding the call consumed, where the call consumed it.
///
/// The type checker decides which arguments a call consumes: a resource the
/// callee keeps (`type_checker::use_after_move::ConsumedArguments`). A callee
/// owning the parameter took the binding's reference by `move`, and the call
/// ended the binding where it handed it over (`lowering::kept_parameters`),
/// so nothing is left here. Any other call — a method, a function value, a
/// runtime entry point storing the value — lends it, and whatever keeps it
/// funds a reference of its own, so the binding is released here, as
/// `let b = a` releases `a`'s.
fn end_consumed_arguments(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    for (_, local) in variable::consumed_argument_locals(ctx, func, args)? {
        variable::end_consumed_binding(ctx, local, span);
    }
    Ok(())
}

/// Lower the call through the first form that recognises it.
fn lower_call_form(
    ctx: &mut LoweringContext,
    expr: &Expression,
    func: &Expression,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(op) = try_lower_option_some(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    if let Some(op) = try_lower_testing_intrinsic(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    if let Some(op) = try_lower_field_intrinsic(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    if let Some(op) = try_lower_gpu_barrier(ctx, func, expr)? {
        return Ok(op);
    }

    if let Some(op) = crate::mir::lowering::frame_keys::try_lower_frame_key_query(
        ctx,
        func,
        args,
        expr,
        dest.clone(),
    )? {
        return Ok(op);
    }

    if let Some(op) = try_lower_gpu_shuffle_down(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    if let Some(op) = try_lower_gpu_or_math_intrinsic(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    if let Some(op) = try_lower_enum_variant(ctx, func, args, expr, dest.clone())? {
        return Ok(op);
    }

    lower_call(ctx, &expr.span, expr.id, func, args, dest)
}

/// Whether the callee `func` is the present variant of the enum marked
/// `@optional`, however it is spelled (`Some`, `Option.Some`,
/// `Option<int>.Some`): the variant the type checker resolved the callee to.
fn names_present_optional_variant(ctx: &LoweringContext, func: &Expression) -> bool {
    let Some(optional) = ctx.type_checker.optional_enum() else {
        return false;
    };
    let callee_id = match &func.node {
        ExpressionKind::Member(_, variant) => variant.id,
        _ => func.id,
    };
    ctx.type_checker
        .variant_callee(callee_id)
        .is_some_and(|(enum_name, variant)| {
            enum_name == optional.name && variant == optional.present_variant
        })
}

fn try_lower_option_some(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let is_option_some = names_present_optional_variant(ctx, func);
    if !is_option_some || args.len() != 1 {
        return Ok(None);
    }

    let arg_watermark = ctx.body.local_decls.len();
    let inner_val = lower_operand(ctx, &args[0])?;
    let inner_val = widen_some_payload(ctx, inner_val, &args[0], expr);
    let optional = some_optional_type(ctx, &args[0], expr);
    let target = if let Some(d) = dest {
        d
    } else {
        let ty = ctx.resolved_type(expr);
        Place::new(ctx.push_temp(ty, expr.span))
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::Aggregate(AggregateKind::Option(optional), vec![inner_val.clone()]),
        ),
        span: expr.span,
    });
    if let Operand::Copy(ref p) | Operand::Move(ref p) = inner_val {
        ctx.emit_temp_drop(p.local, arg_watermark, expr.span);
    }
    Ok(Some(Operand::Copy(target)))
}

/// The optional `some_expr` builds, at the instantiation being lowered.
///
/// The type checker records it on the `Some(..)` expression itself, so it holds
/// wherever the value is written — a field of `self` as much as a local. Where
/// nothing is recorded, the optional is the one wrapping the payload `arg`.
fn some_optional_type(ctx: &LoweringContext, arg: &Expression, some_expr: &Expression) -> Type {
    let recorded = ctx
        .recorded_type(some_expr.id)
        .map(|ty| crate::mir::lowering::variable::canonical_declared_type(ctx.type_checker, &ty))
        .filter(|ty| matches!(ty.kind, TypeKind::Option(_)));
    if let Some(optional) = recorded {
        return optional;
    }
    let payload = ctx
        .recorded_type(arg.id)
        .unwrap_or_else(|| ctx.resolved_type(arg));
    Type::new(TypeKind::Option(Box::new(payload)), some_expr.span)
}

/// A number handed to `Some` where a wider optional is declared
/// (`let o i64? = Some(b)` with `b i8`) widened to the payload type the
/// optional was recorded at, as `let x i64 = b` widens it. Stored at its own
/// width, the payload would be read back at the wider one: `-5` as `251`.
fn widen_some_payload(
    ctx: &mut LoweringContext,
    payload: Operand,
    arg: &Expression,
    some_expr: &Expression,
) -> Operand {
    let Some(recorded) = ctx.recorded_type(some_expr.id) else {
        return payload;
    };
    let recorded =
        crate::mir::lowering::variable::canonical_declared_type(ctx.type_checker, &recorded);
    let TypeKind::Option(payload_ty) = recorded.kind else {
        return payload;
    };
    let Some(arg_ty) = ctx.recorded_type(arg.id) else {
        return payload;
    };
    let numbers = ctx.type_checker.is_numeric_type(&arg_ty.kind)
        && ctx.type_checker.is_numeric_type(&payload_ty.kind);
    if !numbers || arg_ty.kind == payload_ty.kind {
        return payload;
    }
    let widened = ctx.push_temp(payload_ty.as_ref().clone(), arg.span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(widened),
            Rvalue::Cast(Box::new(payload), payload_ty.as_ref().clone()),
        ),
        span: arg.span,
    });
    Operand::Copy(Place::new(widened))
}

fn try_lower_testing_intrinsic(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let callee = crate::mir::lowering::dispatch::aliased_function(ctx, func).unwrap_or(func);
    let Some(intrinsic) = testing_intrinsic::testing_intrinsic_callee(ctx, callee) else {
        return Ok(None);
    };
    testing_intrinsic::lower_testing_intrinsic(ctx, expr, intrinsic, args, dest).map(Some)
}

fn try_lower_field_intrinsic(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let callee = crate::mir::lowering::dispatch::aliased_function(ctx, func).unwrap_or(func);
    let Some(intrinsic) = field_intrinsic::field_intrinsic_callee(ctx, callee) else {
        return Ok(None);
    };
    field_intrinsic::lower_field_intrinsic(ctx, expr, intrinsic, args, dest).map(Some)
}

fn try_lower_gpu_or_math_intrinsic(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    if let ExpressionKind::Identifier(name, _) = &func.node {
        if let Some(op) = try_lower_gpu_intrinsic(ctx, name, expr, dest.clone())? {
            return Ok(Some(op));
        }

        if let Some(op) = try_lower_atomic_builtin(ctx, name, args, expr, dest.clone())? {
            return Ok(Some(op));
        }

        if let Some(op) = try_lower_vector_builtin(ctx, name, args, expr, dest.clone())? {
            return Ok(Some(op));
        }

        if let Some(op) = try_lower_math_intrinsic(ctx, func, args, expr, dest)? {
            return Ok(Some(op));
        }
    }
    Ok(None)
}

/// Lowers `kernel.barrier()` to a `SyncThreads` intrinsic statement. The call
/// returns `void`, so it is emitted purely for its workgroup-synchronization
/// side effect; the assignment target is a throwaway void temp the WGSL backend
/// renders as a bare `workgroupBarrier();`.
fn try_lower_gpu_barrier(
    ctx: &mut LoweringContext,
    func: &Expression,
    expr: &Expression,
) -> Result<Option<Operand>, LoweringError> {
    let ExpressionKind::Member(obj, prop) = &func.node else {
        return Ok(None);
    };
    let ExpressionKind::Identifier(obj_name, _) = &obj.node else {
        return Ok(None);
    };
    if obj_name != crate::ast::types::KERNEL_CONTEXT_IDENT
        && obj_name != crate::ast::types::GPU_CONTEXT_DEPRECATED_IDENT
    {
        return Ok(None);
    }
    let ExpressionKind::Identifier(prop_name, _) = &prop.node else {
        return Ok(None);
    };
    if prop_name != "barrier" {
        return Ok(None);
    }

    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, expr.span), expr.span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(void_temp),
            Rvalue::GpuIntrinsic(GpuIntrinsic::SyncThreads),
        ),
        span: expr.span,
    });
    Ok(Some(Operand::Copy(Place::new(void_temp))))
}

/// Lowers `kernel.warp.shuffle_down(value, offset)` to a `ShuffleDown` intrinsic.
/// The offset MUST be a compile-time integer literal (validated here).
fn try_lower_gpu_shuffle_down(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let ExpressionKind::Member(obj, prop) = &func.node else {
        return Ok(None);
    };
    let ExpressionKind::Member(kernel_expr, warp_expr) = &obj.node else {
        return Ok(None);
    };
    let ExpressionKind::Identifier(kernel_name, _) = &kernel_expr.node else {
        return Ok(None);
    };
    if kernel_name != crate::ast::types::KERNEL_CONTEXT_IDENT
        && kernel_name != crate::ast::types::GPU_CONTEXT_DEPRECATED_IDENT
    {
        return Ok(None);
    }
    let ExpressionKind::Identifier(warp_name, _) = &warp_expr.node else {
        return Ok(None);
    };
    if warp_name != "warp" {
        return Ok(None);
    }
    let ExpressionKind::Identifier(prop_name, _) = &prop.node else {
        return Ok(None);
    };
    if prop_name != "shuffle_down" {
        return Ok(None);
    }

    if args.len() != 2 {
        return Err(LoweringError::unsupported_expression(
            "kernel.warp.shuffle_down requires 2 arguments (value, offset)".to_string(),
            expr.span,
        ));
    }

    // Lower the value operand
    let value_op = lower_operand(ctx, &args[0])?;

    // Extract the compile-time literal offset
    let offset = match &args[1].node {
        ExpressionKind::Literal(lit) => {
            use crate::ast::literal::Literal;
            match lit {
                Literal::Integer(i) => {
                    let val = i.to_i128();
                    match u32::try_from(val) {
                        Ok(offset) if val < MAX_SUBGROUP_LANES => offset,
                        Ok(_) | Err(_) => {
                            return Err(LoweringError::coded(
                                DiagnosticCode::TarShuffleOffsetTooLarge,
                                shuffle_offset_past_every_subgroup(val),
                                args[1].span,
                                None,
                            ))
                        }
                    }
                }
                _ => {
                    return Err(LoweringError::unsupported_expression(
                        "shuffle offset must be a compile-time literal".to_string(),
                        args[1].span,
                    ));
                }
            }
        }
        _ => {
            return Err(LoweringError::unsupported_expression(
                "shuffle offset must be a compile-time literal".to_string(),
                args[1].span,
            ));
        }
    };

    let result_ty = ctx.resolved_type(&args[0]);
    let (target, ret_op) = if let Some(ref d) = dest {
        (d.clone(), Operand::Copy(d.clone()))
    } else {
        let temp = ctx.push_temp(result_ty, expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target,
            Rvalue::GpuIntrinsic(GpuIntrinsic::ShuffleDown(Box::new(value_op), offset)),
        ),
        span: expr.span,
    });

    Ok(Some(ret_op))
}

fn try_lower_gpu_intrinsic(
    ctx: &mut LoweringContext,
    name: &str,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let intrinsic_rvalue = match name {
        "gpu_thread_idx_x" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::ThreadIdx(Dimension::X))),
        "gpu_thread_idx_y" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::ThreadIdx(Dimension::Y))),
        "gpu_thread_idx_z" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::ThreadIdx(Dimension::Z))),
        "gpu_block_idx_x" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::BlockIdx(Dimension::X))),
        "gpu_block_idx_y" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::BlockIdx(Dimension::Y))),
        "gpu_block_idx_z" => Some(Rvalue::GpuIntrinsic(GpuIntrinsic::BlockIdx(Dimension::Z))),
        _ => None,
    };

    let Some(rvalue) = intrinsic_rvalue else {
        return Ok(None);
    };

    let (target, ret_op) = if let Some(ref d) = dest {
        (d.clone(), Operand::Copy(d.clone()))
    } else {
        let temp = ctx.push_temp(Type::new(TypeKind::Int, expr.span), expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(target, rvalue),
        span: expr.span,
    });
    Ok(Some(ret_op))
}

/// Records that the current kernel body needs 32-bit integer atomics.
fn mark_atomic_capability(ctx: &mut LoweringContext) {
    use crate::mir::backend::gpu::GpuCapability;
    if let Some(BackendMetadata::Gpu(gpu_meta)) = &mut ctx.body.backend_metadata {
        if !gpu_meta
            .required_capabilities
            .contains(&GpuCapability::AtomicInt32)
        {
            gpu_meta
                .required_capabilities
                .push(GpuCapability::AtomicInt32);
        }
    }
}

/// Lowers a compiler-recognized atomic builtin (`atomic_add`, …,
/// `atomic_compare_exchange`) into an `Rvalue::AtomicOp`. Dispatched by name
/// and by the first-argument type, which must be `Array<Atomic<u32|i32>, N>`.
fn try_lower_atomic_builtin(
    ctx: &mut LoweringContext,
    name: &str,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some(op) = GpuAtomicOp::from_builtin_name(name) else {
        return Ok(None);
    };

    // `compare_exchange` takes (buffer, index, expected, new); the rest take
    // (buffer, index, value).
    let min_args = if op == GpuAtomicOp::CompareExchange {
        4
    } else {
        3
    };
    if args.len() < min_args {
        return Ok(None);
    }

    // The type checker refuses every buffer type it can see; an instantiation
    // can still settle a generic buffer on one that holds no atomics.
    let buffer_ty = resolve_type(ctx.type_checker, &args[0]);
    if !is_atomic_integer_buffer(&buffer_ty.kind) {
        let refusal = atomic_buffer_mismatch(name, &args[0], &buffer_ty);
        return Err(LoweringError::coded(
            DiagnosticCode::TypAtomicBufferTypeMismatch,
            refusal.message,
            expr.span,
            Some(refusal.help),
        ));
    }
    if !ctx.body.is_gpu() {
        return Err(atomic_on_host(ctx, name, &args[0], expr.span));
    }

    let element = lower_atomic_element(ctx, &args[0], &args[1])?;
    let value_op = lower_operand(ctx, &args[2])?;
    let compare_expected = if op == GpuAtomicOp::CompareExchange {
        Some(Box::new(lower_operand(ctx, &args[3])?))
    } else {
        None
    };

    // The result is the old value (or the CAS result).
    let return_ty = ctx.resolved_type(expr);
    let (target, ret_op) = if let Some(ref d) = dest {
        (d.clone(), Operand::Copy(d.clone()))
    } else {
        let temp = ctx.push_temp(return_ty, expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target,
            Rvalue::AtomicOp {
                op,
                element,
                value: Box::new(value_op),
                compare_expected,
            },
        ),
        span: expr.span,
    });

    mark_atomic_capability(ctx);
    Ok(Some(ret_op))
}

/// The refusal of the atomic builtin `builtin` on `buffer` in a body that runs
/// on the host, saying whether the buffer is one of the body's parameters.
fn atomic_on_host(
    ctx: &LoweringContext,
    builtin: &str,
    buffer: &Expression,
    span: Span,
) -> LoweringError {
    let name = if let ExpressionKind::Identifier(name, _) = &buffer.node {
        Some(name.as_str())
    } else {
        None
    };
    let is_parameter = |binding: &NameBinding| match binding {
        NameBinding::Local(local) => (1..=ctx.body.arg_count).contains(&local.0),
        // An element slot is an element of a collection the body iterates.
        NameBinding::ElementSlot(_) => false,
    };
    LoweringError::atomic_on_host(
        AtomicOnHost {
            builtin: builtin.to_string(),
            buffer: name.map(str::to_string),
            is_parameter: (name.and_then(|name| ctx.resolve_name(name))).is_some_and(is_parameter),
        },
        span,
    )
}

/// The element `buffer[index]` an atomic builtin operates on, lowered as an
/// ordinary index expression lowers its element: the index converted to
/// `int` and held in a local, its projection marked checked until the
/// in-bounds pass proves otherwise.
fn lower_atomic_element(
    ctx: &mut LoweringContext,
    buffer: &Expression,
    index: &Expression,
) -> Result<Place, LoweringError> {
    let buffer_op = lower_operand(ctx, buffer)?;
    let mut element = ensure_place(ctx, buffer_op, buffer.span);
    let index_op = lower_operand(ctx, index)?;
    let index_op = index_at_int(ctx, index_op, index);
    element
        .projection
        .push(PlaceElem::index(ensure_index_local(ctx, index, index_op)));
    Ok(element)
}

fn try_lower_vector_builtin(
    ctx: &mut LoweringContext,
    name: &str,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    // Vector builtins are dispatched by name and first-argument type, not module.
    // The type checker has already validated that these are vector operations.
    let intrinsic_opt = match name {
        "dot" => Some(MathIntrinsic::VecDot),
        "length" => Some(MathIntrinsic::VecLength),
        "normalize" => Some(MathIntrinsic::VecNormalize),
        "cross" => Some(MathIntrinsic::VecCross),
        "reflect" => Some(MathIntrinsic::VecReflect),
        "mix" => Some(MathIntrinsic::VecMix),
        _ => None,
    };

    let Some(intrinsic) = intrinsic_opt else {
        return Ok(None);
    };

    // Verify the first argument is a vector type (type checker already validates this)
    if args.is_empty() {
        return Ok(None);
    }

    // Only the compiler's own vector, written with its component, reaches a
    // builtin: a program's own `Vec3` and its own `normalize` are ordinary code.
    let first_arg_ty = resolve_type(ctx.type_checker, &args[0]);
    if vec_type_dim(&first_arg_ty.kind).is_none() {
        return Ok(None);
    }

    let mut arg_ops = Vec::with_capacity(args.len());
    for arg in args {
        arg_ops.push(lower_operand(ctx, arg)?);
    }

    // The checker already gave the result its type: a vector for `normalize`,
    // `cross`, `reflect` and `mix`, the component for `dot` and `length`. The
    // scalar intrinsics' f32 narrowing does not apply, since `mix`'s scalar
    // weight would otherwise retype its vector result as that scalar.
    let return_ty = ctx.resolved_type(expr);
    let (target, ret_op) = if let Some(ref d) = dest {
        (d.clone(), Operand::Copy(d.clone()))
    } else {
        let temp = ctx.push_temp(return_ty, expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(target, Rvalue::MathIntrinsic(intrinsic, arg_ops)),
        span: expr.span,
    });
    Ok(Some(ret_op))
}

fn try_lower_math_intrinsic(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some(intrinsic) = dispatch::math_intrinsic_callee(ctx, func) else {
        return Ok(None);
    };
    let call = dispatch::MathCall {
        signature_id: func.id,
        call_expr_id: expr.id,
        span: expr.span,
    };
    dispatch::lower_math_intrinsic_call(ctx, call, intrinsic, args, dest).map(Some)
}

fn try_lower_enum_variant(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let ExpressionKind::Member(enum_expr, variant_expr) = &func.node else {
        return Ok(None);
    };
    // The enum is named bare (`GE.Has`) or with its arguments (`GE<String>.Has`);
    // either way the checker recorded which type it names.
    let ExpressionKind::Identifier(variant_name, _) = &variant_expr.node else {
        return Ok(None);
    };
    let Some(type_name) = ctx.type_checker.type_identity_named_by(enum_expr) else {
        return Ok(None);
    };
    let Some(discriminant) = enum_call_discriminant(ctx, type_name, variant_name) else {
        return Ok(None);
    };

    let op = emit_enum_variant_call(ctx, type_name, variant_name, discriminant, args, expr, dest)?;
    Ok(Some(op))
}

/// Find the discriminant index of `variant_name` within enum `type_name`.
fn enum_call_discriminant(
    ctx: &LoweringContext,
    type_name: &str,
    variant_name: &str,
) -> Option<usize> {
    let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(type_name)
    else {
        return None;
    };
    enum_def
        .variants
        .iter()
        .position(|(name, _)| name.as_str() == variant_name)
}

/// Lower the variant args and emit the enum `Aggregate`, dropping each fresh
/// arg temp (the args' RC is donated into the aggregate).
fn emit_enum_variant_call(
    ctx: &mut LoweringContext,
    type_name: &str,
    variant_name: &str,
    discriminant: usize,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let discr_op = Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: Type::new(TypeKind::Int, expr.span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I32(
            discriminant as i32,
        )),
    }));

    let arg_watermark = ctx.body.local_decls.len();
    let instance = resolve_type(ctx.type_checker, expr);
    let mut ops = vec![discr_op];
    ops.extend(super::enumvalue_expr::lower_enum_payload(
        ctx,
        (type_name, variant_name),
        &instance,
        args,
    )?);

    let target = match dest {
        Some(d) => d,
        None => Place::new(ctx.push_temp(ctx.instantiated_type(&instance), expr.span)),
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::Aggregate(
                AggregateKind::Enum(Rc::from(type_name), Rc::from(variant_name)),
                ops.clone(),
            ),
        ),
        span: expr.span,
    });
    for op in ops.iter().skip(1) {
        if let Operand::Copy(ref p) | Operand::Move(ref p) = op {
            ctx.emit_temp_drop(p.local, arg_watermark, expr.span);
        }
    }
    Ok(Operand::Copy(target))
}
