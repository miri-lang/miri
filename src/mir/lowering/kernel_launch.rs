// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! GPU kernel launch lowering.

use crate::ast::expression::Expression;
use crate::ast::gpu_wire::scalar_capture_wire;
use crate::ast::{ExpressionKind, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::symbol::Symbol;
use crate::mir::{GpuLaunchArgs, Operand, Place, Rvalue, Statement, StatementKind, TerminatorKind};
use crate::type_checker::launch_rules::{self, LaunchRefusal};

use super::dispatch::KernelArgument;
use super::forall_gpu::needs_wire_conversion;
use super::out_places::Restores;
use super::LoweringContext;

/// Aggregated result of analyzing GPU function arguments for a kernel launch.
struct ThreadedGpuFnArgs {
    kernel: Symbol,
    args: GpuFnArgs,
    /// What the launch leaves to store back once it returns.
    restores: Restores,
}

/// The arguments of a `gpu fn` call, split the way a launch binds them: each
/// buffer with its device handle, access and wire conversion, and each scalar
/// packed into the kernel's scalar-input uniform, all in parameter order.
#[derive(Default)]
struct GpuFnArgs {
    buffer_args: Vec<Operand>,
    arg_handles: Vec<Option<crate::mir::body::DeviceHandleId>>,
    arg_read_only: Vec<bool>,
    arg_int_narrow: Vec<bool>,
    scalar_args: Vec<Operand>,
}

/// Splits the arguments of the call `call_expr_id` to the `gpu fn` `callee`
/// names, launched as `kernel`, the way the launch binds them.
///
/// They are the arguments an ordinary call passes
/// ([`super::dispatch::lower_kernel_arguments`]): in parameter order whatever
/// order they are written in, each at its parameter's type, an omitted one
/// given its default. The launch binds its buffers and packs its scalars in
/// that order, the order the kernel declares them in.
fn split_gpu_fn_args(
    ctx: &mut LoweringContext,
    (callee, call_expr_id): (&Expression, usize),
    call_args: &[Expression],
    kernel: &Symbol,
    span: Span,
) -> Result<(GpuFnArgs, Restores), LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let (arguments, restores) = super::dispatch::lower_kernel_arguments(
        ctx,
        (callee, call_expr_id),
        call_args,
        kernel,
        span,
    )?;
    let mut args = GpuFnArgs::default();
    for argument in arguments {
        let argument = launch_argument(ctx, callee, (argument, watermark), span)?;
        args.push(argument);
    }
    Ok((args, restores))
}

/// One argument of a `gpu fn` launch, bound the way the launch passes it.
enum LaunchArgument {
    /// A device buffer, with its handle, access and wire conversion.
    Buffer {
        operand: Operand,
        handle: Option<crate::mir::body::DeviceHandleId>,
        read_only: bool,
        int_narrow: bool,
    },
    /// A scalar packed into the kernel's scalar-input uniform.
    Scalar(Operand),
}

impl GpuFnArgs {
    /// Appends `argument`, the next in parameter order.
    fn push(&mut self, argument: LaunchArgument) {
        match argument {
            LaunchArgument::Buffer {
                operand,
                handle,
                read_only,
                int_narrow,
            } => {
                self.buffer_args.push(operand);
                self.arg_handles.push(handle);
                self.arg_read_only.push(read_only);
                self.arg_int_narrow.push(int_narrow);
            }
            LaunchArgument::Scalar(operand) => self.scalar_args.push(operand),
        }
    }
}

/// `argument` of a launch of `callee`, bound as its parameter's type says: a
/// buffer must be a gpu-resident place, and a scalar is any type the GPU wire
/// format gives a uniform lane ([`scalar_capture_wire`]). Any other argument
/// is an internal error rather than a silently dropped binding: the type
/// checker refuses a scalar parameter with no 32-bit lane. `watermark` is the
/// local count from before the arguments were lowered.
fn launch_argument(
    ctx: &mut LoweringContext,
    callee: &Expression,
    (argument, watermark): (KernelArgument, usize),
    span: Span,
) -> Result<LaunchArgument, LoweringError> {
    let KernelArgument {
        parameter,
        ty,
        is_out,
        operand,
    } = argument;
    if is_gpu_buffer_type(&ty.kind) {
        buffer_argument(ctx, operand, &ty, is_out, span)
    } else if scalar_capture_wire(&ty.kind).is_some() {
        let scalar = scalar_arg_place(ctx, (operand, watermark), ty, span);
        Ok(LaunchArgument::Scalar(scalar))
    } else {
        Err(LoweringError::internal(
            DiagnosticCode::MirGpuLaunchMetadataMismatch,
            format!(
                "parameter '{parameter}' of the launch of '{}' has type '{ty}', \
                 which binds neither as a buffer nor as a scalar input",
                callee.node
            ),
            span,
        ))
    }
}

/// A scalar launch argument as a local holding the value the argument had when
/// it was evaluated, the form the launch reads its scalar inputs from: a
/// constant, a projected value or a binding, which the grid's own code may
/// write before the launch, is copied into a temporary of its type. A local
/// declared from `watermark` on is a temporary the arguments were lowered
/// into.
fn scalar_arg_place(
    ctx: &mut LoweringContext,
    (arg_op, watermark): (Operand, usize),
    arg_ty: Type,
    span: Span,
) -> Operand {
    if let Operand::Copy(place) | Operand::Move(place) = &arg_op {
        if place.projection.is_empty() && place.local.0 >= watermark {
            return arg_op;
        }
    }
    let temp = ctx.push_temp(arg_ty, span);
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(Place::new(temp), Rvalue::Use(arg_op)),
        span,
    });
    Operand::Copy(Place::new(temp))
}

/// One buffer argument, refusing a host-resident or non-place buffer.
fn buffer_argument(
    ctx: &LoweringContext,
    arg_op: Operand,
    arg_ty: &Type,
    is_out: bool,
    span: Span,
) -> Result<LaunchArgument, LoweringError> {
    let (Operand::Copy(place) | Operand::Move(place)) = &arg_op else {
        return Err(LoweringError::unsupported_expression(
            "gpu fn buffer args must be places".to_string(),
            span,
        ));
    };
    let local_decl = &ctx.body.local_decls[place.local.0];
    if !matches!(
        local_decl.residency,
        crate::mir::body::BindingResidency::Gpu
    ) {
        return Err(lowering_refusal(launch_rules::host_buffer_refusal(
            local_decl.name.as_deref(),
            span,
        )));
    }
    Ok(LaunchArgument::Buffer {
        handle: local_decl.device_handle,
        read_only: !is_out,
        int_narrow: needs_wire_conversion(arg_ty),
        operand: arg_op,
    })
}

/// Analyze GPU function arguments for a kernel launch, producing operands and metadata.
fn thread_gpu_fn_args(
    ctx: &mut LoweringContext,
    (callee, call_expr_id): (&Expression, usize),
    call_args: &[Expression],
    span: Span,
) -> Result<ThreadedGpuFnArgs, LoweringError> {
    let kernel = super::dispatch::resolve_kernel_symbol(ctx, callee, span)?;

    if !matches!(callee.node, ExpressionKind::Identifier(..)) {
        return Err(LoweringError::unsupported_expression(
            "gpu fn must be called by name".to_string(),
            span,
        ));
    }

    let (args, restores) =
        split_gpu_fn_args(ctx, (callee, call_expr_id), call_args, &kernel, span)?;
    Ok(ThreadedGpuFnArgs {
        kernel,
        args,
        restores,
    })
}

fn is_gpu_buffer_type(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(_, _) | TypeKind::List(_) => true,
        TypeKind::Custom(n, _) => super::dispatch::is_collection_type(n),
        _ => false,
    }
}

/// Try to extract Dim3(x, y, z) as [x, y, z] from a compile-time literal.
/// Returns None if the expression is not a Dim3 literal or is not compile-time constant.
pub(super) fn try_extract_dim3_literal(expr: &Expression) -> Option<[u32; 3]> {
    use crate::ast::expression::ExpressionKind;

    match &expr.node {
        ExpressionKind::Call(func, args) => {
            if let ExpressionKind::Identifier(name, _) = &func.node {
                if name == "Dim3" && args.len() == 3 {
                    let x = extract_u32_literal(&args[0])?;
                    let y = extract_u32_literal(&args[1])?;
                    let z = extract_u32_literal(&args[2])?;
                    return Some([x, y, z]);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_u32_literal(expr: &Expression) -> Option<u32> {
    launch_rules::integer_literal_value(expr).and_then(|value| u32::try_from(value).ok())
}

/// The workgroup size a launch's block argument fixes at compile time, under
/// the rules the type checker already applied to the written launch.
fn launch_block_size(ctx: &LoweringContext, block: &Expression) -> Result<[u32; 3], LoweringError> {
    launch_rules::launch_block_size(block, &|expr| shown(ctx, expr)).map_err(lowering_refusal)
}

/// A launch refusal as lowering reports it.
fn lowering_refusal(refusal: LaunchRefusal) -> LoweringError {
    LoweringError::coded(
        refusal.code,
        refusal.message,
        refusal.span,
        Some(refusal.help),
    )
}

/// `expr` as a message shows it: in backticks as its source writes it, rebuilt
/// from the tree for the forms a launch block holds when the body's own source
/// is not at hand.
fn shown(ctx: &LoweringContext, expr: &Expression) -> String {
    ctx.source
        .and_then(|source| source.get(expr.span.start..expr.span.end))
        .map(str::to_string)
        .or_else(|| launch_rules::rebuilt(expr))
        .map(|text| format!("`{text}`"))
        .unwrap_or_else(|| "this value".to_string())
}

/// Lower a GPU kernel launch: `kernel_handle.launch(grid, block)`.
pub(crate) fn try_lower_kernel_launch(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    obj: &Expression,
    prop: &Expression,
    args: &[Expression],
    dest: Option<crate::mir::Place>,
) -> Result<Option<Operand>, LoweringError> {
    let ExpressionKind::Identifier(name, _) = &prop.node else {
        return Ok(None);
    };
    if name != "launch" || !receiver_is_kernel(ctx, obj) {
        return Ok(None);
    }

    if args.len() != 2 {
        return Err(LoweringError::invalid_gpu_launch_args(2, args.len(), *span));
    }
    let (kernel_op, kernel_name, gpu_args, restores) =
        if let ExpressionKind::Call(callee, call_args) = &obj.node {
            let threaded = thread_gpu_fn_args(ctx, (callee, obj.id), call_args, *span)?;
            (
                Operand::function(threaded.kernel.clone(), *span),
                Some(threaded.kernel),
                threaded.args,
                threaded.restores,
            )
        } else {
            (
                super::sequencing::lower_operand(ctx, obj)?,
                None,
                GpuFnArgs::default(),
                Restores::none(),
            )
        };

    let dimension_watermark = ctx.body.local_decls.len();
    let grid_op = super::sequencing::lower_operand(ctx, &args[0])?;
    let block_op = super::sequencing::lower_operand(ctx, &args[1])?;
    let dimension_locals: Vec<crate::mir::Local> = [&grid_op, &block_op]
        .iter()
        .filter_map(|op| match op {
            Operand::Copy(place) | Operand::Move(place) => Some(place.local),
            Operand::Constant(_) | Operand::Function(_) => None,
        })
        .collect();

    let return_ty = ctx
        .recorded_type(call_expr_id)
        .unwrap_or_else(|| Type::new(TypeKind::Void, *span));
    let (destination, op) = super::dispatch::call_destination(ctx, return_ty, dest, *span);
    let target_bb = ctx.new_basic_block();

    if let Some(ref kernel_name) = kernel_name {
        let workgroup_size = launch_block_size(ctx, &args[1])?;

        ctx.requests
            .kernel_workgroups
            .push((kernel_name.clone(), workgroup_size));
    }

    let GpuFnArgs {
        buffer_args,
        arg_handles,
        arg_read_only,
        arg_int_narrow,
        scalar_args,
    } = gpu_args;
    let launch_args = GpuLaunchArgs::new(buffer_args, arg_handles, arg_read_only, arg_int_narrow)
        .map_err(|e| {
        LoweringError::internal(DiagnosticCode::MirGpuLaunchMetadataMismatch, e, *span)
    })?;

    ctx.set_terminator(crate::mir::Terminator::new(
        TerminatorKind::GpuLaunch {
            kernel: kernel_op,
            grid: grid_op,
            block: block_op,
            launch_args,
            scalar_args,
            uniform_bound_x: None,
            uniform_bound_y: None,
            uniform_bound_z: None,
            uniform_start_x: None,
            uniform_start_y: None,
            uniform_start_z: None,
            literal_grid: try_extract_dim3_literal(&args[0]),
            destination,
            target: Some(target_bb),
        },
        *span,
    ));
    ctx.set_current_block(target_bb);
    restores.store_back(ctx)?;
    // The grid and block dimensions are allocations of their own, read by the
    // launch and dead once it returns. A local the caller named is older than
    // the watermark and keeps its own release.
    for local in dimension_locals {
        ctx.emit_temp_drop(local, dimension_watermark, *span);
    }
    Ok(Some(op))
}

/// True when `obj` has the GPU `Kernel` type.
fn receiver_is_kernel(ctx: &LoweringContext, obj: &Expression) -> bool {
    ctx.type_checker
        .get_type(obj.id)
        .map(|ty| matches!(&ty.kind, TypeKind::Custom(n, _) if n == "Kernel"))
        .unwrap_or(false)
}
