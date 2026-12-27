// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering for `gpu frame <ident> in <range>` loops.
//!
//! A `gpu frame` loop is a variant of `forall` that synthesizes a kernel marked
//! with `is_frame_step=true` for animation drivers. The frame kernel is structured
//! as a `forall` kernel plus the leading frame-input uniform parameters (f0..fN),
//! which precede any ordinary scalar captures. This parameter ordering ensures the
//! WGSL `_Inputs` struct fields (one 4-byte slot each from offset 0) are fixed for frame fields,
//! simplifying integration with the web-gpu driver.
//!
//! The frame input fields (time, dt, index, mouse_x, mouse_y, mouse_down, drag_dx,
//! drag_dy, wheel, clicked, double_clicked) are lowered as UniformBuffer parameters
//! and accessed by name-based lookup in member_expr.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration};
use crate::ast::types::{
    frame_input_param_key, FrameFieldKind, FrameKeySet, Type, TypeKind, FRAME_INPUT_FIELDS,
    FRAME_INPUT_IDENT,
};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::backend::BackendConfig;
use crate::mir::body::LaunchUniform;
use crate::mir::symbol::{GpuKernelKind, Symbol};
use crate::mir::{
    BackendMetadata, BinOp, Body, Dimension, ExecutionModel, FrameKeyboard, GpuBodyMetadata,
    GpuLaunchArgs, LocalDecl, Operand, Place, Rvalue, StorageClass, Terminator, TerminatorKind,
};

use super::context::LoweringContext;
use super::forall_gpu;

/// Lowers a single-pass `gpu frame` loop into a synthesized kernel + `GpuLaunch`.
///
/// This is a wrapper around `emit_frame_pass` for the single-pass case.
/// Creates a kernel marked with `is_frame_step=true` and injects frame inputs.
pub fn lower_gpu_frame(
    ctx: &mut LoweringContext,
    span: &Span,
    stmt_id: usize,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let ExpressionKind::Range(start, Some(end), range_type) = &iterable.node else {
        return Err(LoweringError::unsupported_expression(
            "gpu frame: iterable must be a bounded numeric range like '0..n'".to_string(),
            *span,
        ));
    };

    // Fold const-valued bounds to literals so `0..CONST` dispatches a real grid
    // instead of the runtime `_bound` uniform (which collides with `_Inputs`).
    let start = forall_gpu::fold_const_bound(ctx, start);
    let end = forall_gpu::fold_const_bound(ctx, end);
    let start_lit = forall_gpu::read_int_literal(&start, *span)?;
    let is_literal_end = matches!(
        &end.node,
        ExpressionKind::Literal(crate::ast::literal::Literal::Integer(_))
    );

    let captures = forall_gpu::collect_capture_infos(ctx, body, decls, *span)?;
    let frame = FrameUse::of(ctx, body)?;

    // Single-pass uses emit_frame_pass with pass_idx=0.
    emit_frame_pass(
        ctx,
        span,
        stmt_id,
        0,
        decls,
        start_lit,
        is_literal_end,
        &end,
        range_type.clone(),
        &captures,
        body,
        &frame,
    )?;

    Ok(())
}

/// Lowers a `gpu frame` block (multi-pass form) into ordered frame passes.
///
/// Each child of the block MUST be a `Forall` statement. They are lowered
/// sequentially, each marked as a frame step with frame inputs injected.
/// Targets are not chained here; that's a future enhancement.
pub fn lower_gpu_frame_block(
    ctx: &mut LoweringContext,
    span: &Span,
    _stmt_id: usize,
    block: &Statement,
) -> Result<(), LoweringError> {
    // Extract the statements from the block
    let stmts = match &block.node {
        crate::ast::statement::StatementKind::Block(stmts) => stmts,
        _ => {
            return Err(LoweringError::unsupported_expression(
                "gpu frame block body must be a block statement".to_string(),
                *span,
            ));
        }
    };

    // Flatten the block into an ordered list of `gpu forall` passes, expanding
    // any literal-count `for _ in 0..k` repeat into `k` sequential copies.
    let passes = crate::ast::gpu_frame_passes::flatten_frame_passes(stmts)
        .map_err(|(msg, sp)| LoweringError::unsupported_expression(msg, sp))?;

    if passes.is_empty() {
        return Err(LoweringError::unsupported_expression(
            "gpu frame block must contain at least one 'gpu forall' pass".to_string(),
            *span,
        ));
    }

    // Lower each pass as a frame step with frame inputs.
    for (pass_idx, pass_stmt) in passes.iter().enumerate() {
        if let StatementKind::Forall {
            vars: decls,
            iterable,
            body,
            ..
        } = &pass_stmt.node
        {
            let ExpressionKind::Range(start, Some(end), range_type) = &iterable.node else {
                return Err(LoweringError::unsupported_expression(
                    "gpu frame: iterable must be a bounded numeric range like '0..n'".to_string(),
                    *span,
                ));
            };

            // Fold const-valued bounds to literals so `0..CONST` dispatches a real
            // grid rather than the runtime `_bound` uniform, which would collide
            // with the frame `_Inputs` binding and abort the launch.
            let start = forall_gpu::fold_const_bound(ctx, start);
            let end = forall_gpu::fold_const_bound(ctx, end);
            let start_lit = forall_gpu::read_int_literal(&start, *span)?;
            let is_literal_end = matches!(
                &end.node,
                ExpressionKind::Literal(crate::ast::literal::Literal::Integer(_))
            );

            let captures = forall_gpu::collect_capture_infos(ctx, body, decls, *span)?;
            let frame = FrameUse::of(ctx, body)?;

            // Use emit_frame_pass for each pass in the block.
            emit_frame_pass(
                ctx,
                span,
                pass_stmt.id,
                pass_idx,
                decls,
                start_lit,
                is_literal_end,
                &end,
                range_type.clone(),
                &captures,
                body,
                &frame,
            )?;
        }
    }

    Ok(())
}

/// Emits a single frame pass kernel with frame inputs injected and is_frame_step=true.
///
/// This is the core reusable helper that both single-pass and multi-pass use.
/// It creates a kernel with a unique name based on frame_stmt_id and pass_idx,
/// marks it as a frame step, injects frame inputs, and emits a GpuLaunch.
#[allow(clippy::too_many_arguments)]
fn emit_frame_pass(
    ctx: &mut LoweringContext,
    span: &Span,
    frame_stmt_id: usize,
    pass_idx: usize,
    decls: &[VariableDeclaration],
    start_lit: i64,
    is_literal_end: bool,
    end: &Expression,
    range_type: crate::ast::RangeExpressionType,
    captures: &[forall_gpu::CaptureInfo],
    body: &Statement,
    frame: &FrameUse,
) -> Result<(), LoweringError> {
    let loop_var_name = &decls[0].name;

    // Distinct kernel name to avoid runtime cache collision. Every pass of one
    // frame statement shares its compilation-local index; `pass_idx` keeps the
    // passes distinct.
    let kernel_symbol = Symbol::gpu_kernel(
        GpuKernelKind::FramePass { pass: pass_idx },
        ctx.kernel_index(frame_stmt_id),
    );

    if is_literal_end {
        let range = literal_frame_range(loop_var_name, start_lit, end, range_type.clone(), *span)?;
        let (kernel_body, requests) =
            build_frame_kernel_literal(ctx, captures, &range, body, *span, frame)?;
        ctx.lambda_bodies.push(crate::mir::lambda::LambdaInfo {
            symbol: kernel_symbol.clone(),
            body: kernel_body,
            requests,
            captures: Vec::new(),
        });
        emit_gpu_frame_launch_literal(ctx, kernel_symbol, range.grid, captures, *span, frame)?;
    } else {
        let bound = forall_gpu::AxisBound::Runtime(end.clone(), range_type.clone());
        let (kernel_body, requests) = build_frame_kernel_runtime(
            ctx,
            captures,
            &frame_axis(loop_var_name, start_lit, bound),
            body,
            *span,
            frame,
        )?;
        ctx.lambda_bodies.push(crate::mir::lambda::LambdaInfo {
            symbol: kernel_symbol.clone(),
            body: kernel_body,
            requests,
            captures: Vec::new(),
        });
        emit_gpu_frame_launch_runtime(
            ctx,
            kernel_symbol,
            start_lit,
            end,
            range_type.clone(),
            captures,
            *span,
            frame,
        )?;
    }

    Ok(())
}

/// Builds the grid and block `Dim3` locals of a 1-D frame launch: `grid` per
/// axis, and `block_size` threads along x.
fn make_grid_block_locals(
    ctx: &mut LoweringContext,
    grid: [Operand; 3],
    block_size: u32,
    span: Span,
) -> (crate::mir::Local, crate::mir::Local) {
    let dim3_ty = Type::new(TypeKind::Custom("Dim3".to_string(), None), span);
    let one = || forall_gpu::int_constant(1, span);
    let block_x = forall_gpu::int_constant(i64::from(block_size), span);

    let grid_local = ctx.push_temp(dim3_ty.clone(), span);
    forall_gpu::push_assign(
        ctx,
        grid_local,
        Rvalue::Aggregate(
            crate::mir::AggregateKind::Struct(dim3_ty.clone()),
            grid.into(),
        ),
        span,
    );
    let block_local = ctx.push_temp(dim3_ty.clone(), span);
    forall_gpu::push_assign(
        ctx,
        block_local,
        Rvalue::Aggregate(
            crate::mir::AggregateKind::Struct(dim3_ty),
            vec![block_x, one(), one()],
        ),
        span,
    );
    (grid_local, block_local)
}

/// The loop axis of a literal-bound frame pass and the grid it dispatches.
#[derive(Debug, Clone)]
struct FrameRange {
    axis: forall_gpu::AxisSpec,
    grid: [u32; 3],
}

/// The axis and dispatch grid of a frame pass binding `name` over
/// `start..end` with a literal `end`.
fn literal_frame_range(
    name: &str,
    start: i64,
    end: &Expression,
    range_type: crate::ast::RangeExpressionType,
    span: Span,
) -> Result<FrameRange, LoweringError> {
    let end = forall_gpu::read_int_literal(end, span)?;
    let length = forall_gpu::compute_range_length(start, end, range_type.clone(), span)?;
    let block_size = BackendConfig::WEB_GPU.block_size(1)[0];
    let grid = forall_gpu::literal_grid_1d(length, block_size, span)?;
    let bound = forall_gpu::AxisBound::Literal(end, range_type);
    Ok(FrameRange {
        axis: frame_axis(name, start, bound),
        grid,
    })
}

/// The single x axis a frame pass binding `name` iterates, counting from the
/// literal `start` to `bound`.
fn frame_axis(name: &str, start: i64, bound: forall_gpu::AxisBound) -> forall_gpu::AxisSpec {
    forall_gpu::AxisSpec {
        name: name.to_string(),
        start: forall_gpu::AxisStart::Literal(start),
        dimension: Dimension::X,
        bound,
    }
}

/// Helper to compute bounds limit operand for a runtime range.
fn compute_bounds_limit(
    ctx: &mut LoweringContext,
    end_op: Operand,
    range_type: crate::ast::RangeExpressionType,
    span: Span,
) -> Result<Operand, LoweringError> {
    let i64_ty = Type::new(TypeKind::Int, span);
    match range_type {
        crate::ast::RangeExpressionType::Exclusive => Ok(end_op),
        crate::ast::RangeExpressionType::Inclusive => {
            let limit_op = ctx.push_temp(i64_ty, span);
            forall_gpu::push_assign(
                ctx,
                limit_op,
                Rvalue::BinaryOp(
                    BinOp::Add,
                    Box::new(end_op),
                    Box::new(forall_gpu::int_constant(1, span)),
                ),
                span,
            );
            Ok(Operand::Copy(Place::new(limit_op)))
        }
        _ => Err(LoweringError::unsupported_expression(
            "gpu frame: iterable-object ranges are not supported".to_string(),
            span,
        )),
    }
}

fn emit_gpu_frame_launch_literal(
    ctx: &mut LoweringContext,
    kernel: Symbol,
    grid: [u32; 3],
    captures: &[forall_gpu::CaptureInfo],
    span: Span,
    frame: &FrameUse,
) -> Result<(), LoweringError> {
    let void_ty = Type::new(TypeKind::Void, span);
    let block_size = BackendConfig::WEB_GPU.block_size(1)[0];
    let grid_ops = grid.map(|axis| forall_gpu::int_constant(i64::from(axis), span));
    let (grid_local, block_local) = make_grid_block_locals(ctx, grid_ops, block_size, span);

    let kernel_op = Operand::function(kernel, span);

    let (buffer_captures, scalar_captures): (Vec<_>, Vec<_>) =
        captures.iter().partition(|c| !c.is_scalar);

    let buffer_ops: Vec<Operand> = buffer_captures
        .iter()
        .map(|c| Operand::Copy(Place::new(c.outer_local)))
        .collect();
    let scalar_ops: Vec<Operand> = scalar_captures
        .iter()
        .map(|c| Operand::Copy(Place::new(c.outer_local)))
        .collect();

    let arg_handles: Vec<Option<crate::mir::body::DeviceHandleId>> = buffer_captures
        .iter()
        .map(|c| ctx.body.local_decls[c.outer_local.0].device_handle)
        .collect();
    let arg_read_only: Vec<bool> = buffer_captures.iter().map(|c| !c.is_written).collect();
    let arg_int_narrow: Vec<bool> = buffer_captures
        .iter()
        .map(|c| forall_gpu::needs_wire_conversion(&c.ty))
        .collect();
    let launch_args = GpuLaunchArgs::new(buffer_ops, arg_handles, arg_read_only, arg_int_narrow)
        .map_err(|e| {
            LoweringError::internal(DiagnosticCode::MirGpuLaunchMetadataMismatch, e, span)
        })?;

    let mut all_scalar_ops = frame.zero_arguments(ctx, span);
    all_scalar_ops.extend(scalar_ops);

    let dest_local = ctx.push_temp(void_ty, span);
    let after_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::GpuLaunch {
            kernel: kernel_op,
            grid: Operand::Copy(Place::new(grid_local)),
            block: Operand::Copy(Place::new(block_local)),
            launch_args,
            scalar_args: all_scalar_ops,
            uniform_bound_x: None,
            uniform_bound_y: None,
            uniform_bound_z: None,
            uniform_start_x: None,
            uniform_start_y: None,
            uniform_start_z: None,
            literal_grid: None,
            destination: Place::new(dest_local),
            target: Some(after_bb),
        },
        span,
    ));
    ctx.set_current_block(after_bb);
    // The grid and block dimensions are allocations of their own, read by the
    // launch and dead once it returns.
    ctx.emit_temp_drop(grid_local, 0, span);
    ctx.emit_temp_drop(block_local, 0, span);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_gpu_frame_launch_runtime(
    ctx: &mut LoweringContext,
    kernel: Symbol,
    start: i64,
    end: &Expression,
    range_type: crate::ast::RangeExpressionType,
    captures: &[forall_gpu::CaptureInfo],
    span: Span,
    frame: &FrameUse,
) -> Result<(), LoweringError> {
    let end_op = super::expression::lower_expression(ctx, end, None)?;

    let void_ty = Type::new(TypeKind::Void, span);
    let block_size = BackendConfig::WEB_GPU.block_size(1)[0];
    let grid_ops = runtime_frame_grid(ctx, start, &end_op, block_size, span);
    let (grid_local, block_local) = make_grid_block_locals(ctx, grid_ops, block_size, span);

    let kernel_op = Operand::function(kernel, span);

    let (buffer_captures, scalar_captures): (Vec<_>, Vec<_>) =
        captures.iter().partition(|c| !c.is_scalar);

    let buffer_ops: Vec<Operand> = buffer_captures
        .iter()
        .map(|c| Operand::Copy(Place::new(c.outer_local)))
        .collect();
    let scalar_ops: Vec<Operand> = scalar_captures
        .iter()
        .map(|c| Operand::Copy(Place::new(c.outer_local)))
        .collect();

    let arg_handles: Vec<Option<crate::mir::body::DeviceHandleId>> = buffer_captures
        .iter()
        .map(|c| ctx.body.local_decls[c.outer_local.0].device_handle)
        .collect();
    let arg_read_only: Vec<bool> = buffer_captures.iter().map(|c| !c.is_written).collect();
    let arg_int_narrow: Vec<bool> = buffer_captures
        .iter()
        .map(|c| forall_gpu::needs_wire_conversion(&c.ty))
        .collect();
    let launch_args = GpuLaunchArgs::new(buffer_ops, arg_handles, arg_read_only, arg_int_narrow)
        .map_err(|e| {
            LoweringError::internal(DiagnosticCode::MirGpuLaunchMetadataMismatch, e, span)
        })?;

    let mut all_scalar_ops = frame.zero_arguments(ctx, span);
    all_scalar_ops.extend(scalar_ops);

    let bounds_limit_op = compute_bounds_limit(ctx, end_op, range_type, span)?;

    let dest_local = ctx.push_temp(void_ty, span);
    let after_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::GpuLaunch {
            kernel: kernel_op,
            grid: Operand::Copy(Place::new(grid_local)),
            block: Operand::Copy(Place::new(block_local)),
            launch_args,
            scalar_args: all_scalar_ops,
            uniform_bound_x: Some(Box::new(bounds_limit_op)),
            uniform_bound_y: None,
            uniform_bound_z: None,
            uniform_start_x: None,
            uniform_start_y: None,
            uniform_start_z: None,
            literal_grid: None,
            destination: Place::new(dest_local),
            target: Some(after_bb),
        },
        span,
    ));
    ctx.set_current_block(after_bb);
    // The grid and block dimensions are allocations of their own, read by the
    // launch and dead once it returns.
    ctx.emit_temp_drop(grid_local, 0, span);
    ctx.emit_temp_drop(block_local, 0, span);
    Ok(())
}

/// The grid of a frame pass over `start..end` with a runtime `end`, computed on
/// the host and spilled past one grid axis when it must be.
fn runtime_frame_grid(
    ctx: &mut LoweringContext,
    start: i64,
    end_op: &Operand,
    block_size: u32,
    span: Span,
) -> [Operand; 3] {
    let start_op = forall_gpu::int_constant(start, span);
    let length = forall_gpu::compute_clamped_length(ctx, end_op.clone(), start_op, span);
    let workgroups = forall_gpu::compute_grid_size(ctx, length, block_size, span);
    let (columns, rows) = forall_gpu::spill_runtime_grid(ctx, workgroups, span);
    [
        Operand::Copy(Place::new(columns)),
        Operand::Copy(Place::new(rows)),
        forall_gpu::int_constant(1, span),
    ]
}

/// What a frame pass reads of the frame: its inputs, and the keys it asks
/// about.
#[derive(Debug, Clone, Default)]
struct FrameUse {
    reads_inputs: bool,
    keyboard: Option<FrameKeyboard>,
}

impl FrameUse {
    /// What the pass body `body` reads of the frame.
    fn of(ctx: &LoweringContext, body: &Statement) -> Result<Self, LoweringError> {
        Ok(FrameUse {
            reads_inputs: detect_frame_usage(body),
            keyboard: super::frame_keys::keyboard_read(ctx, body)?,
        })
    }

    /// The leading uniform parameters the pass carries, in order: each under
    /// the reserved name its reads resolve, with its type. The frame inputs
    /// come first, at the offsets every pass shares; the key words follow
    /// them only in a pass that asks about a key, so a pass that asks about
    /// none keeps the layout it always had.
    fn uniform_params(&self) -> Vec<(String, TypeKind)> {
        if !self.reads_inputs {
            return Vec::new();
        }
        let inputs = FRAME_INPUT_FIELDS.iter().enumerate().map(|(idx, field)| {
            let kind = match field.kind {
                FrameFieldKind::F32 => TypeKind::F32,
                FrameFieldKind::Int => TypeKind::Int,
                FrameFieldKind::Bool => TypeKind::Boolean,
            };
            (frame_input_param_key(idx), kind)
        });
        let words = self.keyboard.as_ref().map_or(0, |keyboard| keyboard.words);
        let key_words = FrameKeySet::ALL
            .into_iter()
            .flat_map(|set| (0..words).map(move |word| (set.word_param_key(word), TypeKind::U32)));
        inputs.chain(key_words).collect()
    }

    /// The host's value for each uniform parameter: zero, as a native run
    /// has no clock, pointer or keyboard to feed them.
    fn zero_arguments(&self, ctx: &mut LoweringContext, span: Span) -> Vec<Operand> {
        self.uniform_params()
            .into_iter()
            .map(|(_, kind)| create_zero_local(ctx, Type::new(kind, span), span))
            .collect()
    }

    /// Declares the uniform parameters in `ctx`'s kernel, each bound under
    /// its reserved name so no user binding shadows it.
    fn push_params(&self, ctx: &mut LoweringContext, span: Span) {
        for (idx, (key, kind)) in self.uniform_params().into_iter().enumerate() {
            let local = ctx.push_param(format!("f{idx}"), Type::new(kind, span), span);
            ctx.body.local_decls[local.0].storage_class = StorageClass::UniformBuffer;
            ctx.bind_local_name(key, local);
        }
    }
}

fn create_zero_local(ctx: &mut LoweringContext, ty: Type, span: Span) -> Operand {
    use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
    // A bool travels as a `u32` lane, as the key words do.
    let literal = if matches!(ty.kind, TypeKind::F32) {
        Literal::Float(FloatLiteral::F32(0.0_f32.to_bits()))
    } else if matches!(ty.kind, TypeKind::Boolean | TypeKind::U32) {
        Literal::Integer(IntegerLiteral::U32(0))
    } else {
        Literal::Integer(IntegerLiteral::I32(0))
    };
    let zero = Operand::Constant(Box::new(crate::mir::Constant {
        span,
        ty: ty.clone(),
        literal,
    }));
    let temp = ctx.push_temp(ty, span);
    forall_gpu::push_assign(ctx, temp, Rvalue::Use(zero), span);
    Operand::Copy(Place::new(temp))
}

/// Whether `stmt` reads `frame`: a `frame.*` member anywhere in it.
fn detect_frame_usage(stmt: &Statement) -> bool {
    let mut reads_frame = false;
    visit_frame_body(stmt, &mut |expr| reads_frame |= is_frame_member(expr));
    reads_frame
}

/// Whether `expr` is a member read off `frame` (`frame.time`, the callee of
/// `frame.key_down(k)`).
pub(super) fn is_frame_member(expr: &Expression) -> bool {
    let ExpressionKind::Member(obj, _) = &expr.node else {
        return false;
    };
    matches!(&obj.node, ExpressionKind::Identifier(name, _) if name == FRAME_INPUT_IDENT)
}

/// Reports every expression `stmt` holds to `visit`, at any depth: in a
/// nested block, a branch, a loop, a declaration's initializer or a `match`
/// arm. A lambda's body is not walked.
pub(super) fn visit_frame_body<'e>(stmt: &'e Statement, visit: &mut dyn FnMut(&'e Expression)) {
    match &stmt.node {
        StatementKind::Block(stmts) => stmts.iter().for_each(|s| visit_frame_body(s, visit)),
        StatementKind::Expression(expr) => visit_frame_expression(expr, visit),
        StatementKind::If(cond, then_branch, else_branch, _) => {
            visit_frame_expression(cond, visit);
            visit_frame_body(then_branch, visit);
            if let Some(else_branch) = else_branch {
                visit_frame_body(else_branch, visit);
            }
        }
        StatementKind::While(cond, body, _) => {
            visit_frame_expression(cond, visit);
            visit_frame_body(body, visit);
        }
        StatementKind::For(_, iterable, body)
        | StatementKind::Forall { iterable, body, .. }
        | StatementKind::GpuFrame(_, iterable, body) => {
            visit_frame_expression(iterable, visit);
            visit_frame_body(body, visit);
        }
        StatementKind::GpuFrameBlock(body) => visit_frame_body(body, visit),
        StatementKind::Variable(decls, _) => decls
            .iter()
            .filter_map(|d| d.initializer.as_deref())
            .for_each(|e| visit_frame_expression(e, visit)),
        StatementKind::Return(expr) => {
            if let Some(expr) = expr {
                visit_frame_expression(expr, visit);
            }
        }
        // Statements that carry no expression which can reference `frame`.
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => {}
    }
}

/// Reports `expr` and every expression it holds to `visit`.
fn visit_frame_expression<'e>(expr: &'e Expression, visit: &mut dyn FnMut(&'e Expression)) {
    visit(expr);
    match &expr.node {
        ExpressionKind::Member(obj, prop)
        | ExpressionKind::Index(obj, prop)
        | ExpressionKind::Binary(obj, _, prop)
        | ExpressionKind::Logical(obj, _, prop) => {
            visit_frame_expression(obj, visit);
            visit_frame_expression(prop, visit);
        }
        ExpressionKind::Identifier(_, _)
        | ExpressionKind::Literal(_)
        | ExpressionKind::Super
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::List(_)
        | ExpressionKind::Array(_, _)
        | ExpressionKind::Map(_)
        | ExpressionKind::Set(_)
        | ExpressionKind::Tuple(_) => {}
        ExpressionKind::Match(scrutinee, branches) => {
            visit_frame_expression(scrutinee, visit);
            for branch in branches {
                if let Some(guard) = &branch.guard {
                    visit_frame_expression(guard, visit);
                }
                visit_frame_body(&branch.body, visit);
            }
        }
        ExpressionKind::Block(stmts, value) => {
            stmts.iter().for_each(|s| visit_frame_body(s, visit));
            visit_frame_expression(value, visit);
        }
        ExpressionKind::Unary(_, arg)
        | ExpressionKind::Cast(arg, _)
        | ExpressionKind::Guard(_, arg)
        | ExpressionKind::NamedArgument(_, arg) => visit_frame_expression(arg, visit),
        ExpressionKind::Assignment(lhs, _, rhs) => {
            use crate::ast::expression::LeftHandSideExpression;
            match &**lhs {
                LeftHandSideExpression::Identifier(e)
                | LeftHandSideExpression::Member(e)
                | LeftHandSideExpression::Index(e) => visit_frame_expression(e, visit),
            }
            visit_frame_expression(rhs, visit);
        }
        ExpressionKind::Call(func, args) => {
            visit_frame_expression(func, visit);
            args.iter()
                .for_each(|arg| visit_frame_expression(arg, visit));
        }
        ExpressionKind::FormattedString(parts, _) => parts
            .iter()
            .for_each(|part| visit_frame_expression(part, visit)),
        ExpressionKind::Conditional(cond, then_expr, else_expr, _) => {
            visit_frame_expression(cond, visit);
            visit_frame_expression(then_expr, visit);
            if let Some(else_expr) = else_expr {
                visit_frame_expression(else_expr, visit);
            }
        }
        ExpressionKind::Range(start, end, _) => {
            visit_frame_expression(start, visit);
            if let Some(end) = end {
                visit_frame_expression(end, visit);
            }
        }
        ExpressionKind::Lambda(_)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::EnumValue(_, _) => {}
    }
}

fn build_frame_kernel_literal(
    parent: &mut LoweringContext,
    captures: &[forall_gpu::CaptureInfo],
    range: &FrameRange,
    body: &Statement,
    span: Span,
    frame: &FrameUse,
) -> Result<(Body, crate::mir::lowering::requests::LoweringRequests), LoweringError> {
    let (buffer_captures, scalar_captures): (Vec<_>, Vec<_>) =
        captures.iter().partition(|c| !c.is_scalar);

    let frame_param_count = frame.uniform_params().len();
    let total_params = buffer_captures.len() + scalar_captures.len() + frame_param_count;
    let mut kernel = Body::new(total_params, span, ExecutionModel::GpuKernel);
    kernel
        .local_decls
        .push(LocalDecl::new(Type::new(TypeKind::Void, span), span));

    let block_size = BackendConfig::WEB_GPU.block_size(1);
    kernel.backend_metadata = Some(BackendMetadata::Gpu(GpuBodyMetadata {
        workgroup_size: Some(block_size),
        grid_size: Some(range.grid),
        logical_extent: None,
        required_capabilities: Vec::new(),
        is_frame_step: true,
        frame_keyboard: frame.keyboard.clone(),
    }));

    let mut read_write: Vec<bool> = buffer_captures.iter().map(|c| c.is_written).collect();
    read_write.extend(std::iter::repeat_n(false, frame_param_count));
    read_write.extend(scalar_captures.iter().map(|_| false));
    kernel.signature.storage_read_write = read_write;
    let mut param_written: Vec<bool> = buffer_captures.iter().map(|c| c.writes_buffer).collect();
    param_written.resize(kernel.signature.storage_read_write.len(), false);
    kernel.signature.param_written = param_written;

    let mut ctx = LoweringContext::for_kernel(kernel, parent);

    for cap in buffer_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class = StorageClass::GpuGlobal;
    }

    frame.push_params(&mut ctx, span);

    for cap in scalar_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class = StorageClass::UniformBuffer;
    }

    forall_gpu::emit_1d_kernel_loop(
        &mut ctx,
        &range.axis,
        Some(range.grid),
        block_size,
        None,
        body,
        span,
    )?;
    Ok((ctx.body, ctx.requests))
}

/// Register frame and runtime parameters for the kernel.
fn register_frame_runtime_params(
    ctx: &mut LoweringContext,
    buffer_captures: &[&forall_gpu::CaptureInfo],
    scalar_captures: &[&forall_gpu::CaptureInfo],
    frame: &FrameUse,
    span: Span,
) -> crate::mir::Local {
    for cap in buffer_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class = StorageClass::GpuGlobal;
    }

    frame.push_params(ctx, span);

    let uniform_param =
        forall_gpu::push_launch_uniform(ctx, "_uniform_bound", LaunchUniform::LoopBound, span);

    for cap in scalar_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class = StorageClass::UniformBuffer;
    }

    uniform_param
}

fn build_frame_kernel_runtime(
    parent: &mut LoweringContext,
    captures: &[forall_gpu::CaptureInfo],
    axis: &forall_gpu::AxisSpec,
    body: &Statement,
    span: Span,
    frame: &FrameUse,
) -> Result<(Body, crate::mir::lowering::requests::LoweringRequests), LoweringError> {
    let (buffer_captures, scalar_captures): (Vec<&_>, Vec<&_>) =
        captures.iter().partition(|c| !c.is_scalar);

    let frame_param_count = frame.uniform_params().len();
    let arg_count = captures.len() + 1 + frame_param_count;
    let mut kernel = Body::new(arg_count, span, ExecutionModel::GpuKernel);
    kernel
        .local_decls
        .push(LocalDecl::new(Type::new(TypeKind::Void, span), span));
    let block_size = BackendConfig::WEB_GPU.block_size(1);
    kernel.backend_metadata = Some(BackendMetadata::Gpu(GpuBodyMetadata {
        workgroup_size: Some(block_size),
        grid_size: None,
        logical_extent: None,
        required_capabilities: Vec::new(),
        is_frame_step: true,
        frame_keyboard: frame.keyboard.clone(),
    }));

    let mut read_write: Vec<bool> = buffer_captures.iter().map(|c| c.is_written).collect();
    read_write.extend(std::iter::repeat_n(false, frame_param_count));
    read_write.push(false);
    read_write.extend(scalar_captures.iter().map(|_| false));
    kernel.signature.storage_read_write = read_write;
    let mut param_written: Vec<bool> = buffer_captures.iter().map(|c| c.writes_buffer).collect();
    param_written.resize(kernel.signature.storage_read_write.len(), false);
    kernel.signature.param_written = param_written;

    let mut ctx = LoweringContext::for_kernel(kernel, parent);

    let uniform_param =
        register_frame_runtime_params(&mut ctx, &buffer_captures, &scalar_captures, frame, span);

    forall_gpu::emit_1d_kernel_loop(
        &mut ctx,
        axis,
        None,
        block_size,
        Some(uniform_param),
        body,
        span,
    )?;

    Ok((ctx.body, ctx.requests))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::node::IdNode;

    fn ident(name: &str) -> Expression {
        IdNode::new(
            0,
            ExpressionKind::Identifier(name.to_string(), None),
            Span::default(),
        )
    }

    /// `frame.time` member access — the atom `detect_frame_usage_expr` flags.
    fn frame_access() -> Expression {
        IdNode::new(
            0,
            ExpressionKind::Member(Box::new(ident("frame")), Box::new(ident("time"))),
            Span::default(),
        )
    }

    fn stmt(kind: StatementKind) -> Statement {
        Statement {
            id: 0,
            node: kind,
            span: Span::default(),
            trivia: Default::default(),
        }
    }

    #[test]
    fn detect_frame_usage_finds_frame_in_gpu_frame_block() {
        let inner = stmt(StatementKind::Expression(frame_access()));
        let block = stmt(StatementKind::Block(vec![inner]));
        let frame_block = stmt(StatementKind::GpuFrameBlock(Box::new(block)));
        assert!(detect_frame_usage(&frame_block));
    }

    #[test]
    fn detect_frame_usage_finds_frame_in_return() {
        let ret = stmt(StatementKind::Return(Some(Box::new(frame_access()))));
        assert!(detect_frame_usage(&ret));
    }

    #[test]
    fn detect_frame_usage_finds_frame_nested_in_cast() {
        // `(frame.time * 2.0) as f32` — the frame read is buried under a binary
        // and a cast. If the scan stops at the cast the frame inputs are never
        // injected, and the kernel body fails codegen ("Identifier as scalar").
        let mul = IdNode::new(
            1,
            ExpressionKind::Binary(
                Box::new(frame_access()),
                crate::ast::operator::BinaryOp::Mul,
                Box::new(IdNode::new(
                    2,
                    ExpressionKind::Literal(crate::ast::literal::Literal::Float(
                        crate::ast::literal::FloatLiteral::F64(2.0f64.to_bits()),
                    )),
                    Span::default(),
                )),
            ),
            Span::default(),
        );
        let cast = IdNode::new(
            3,
            ExpressionKind::Cast(Box::new(mul), Box::new(ident("f32"))),
            Span::default(),
        );
        assert!(detect_frame_usage(&stmt(StatementKind::Expression(cast))));
    }

    #[test]
    fn detect_frame_usage_false_for_frameless_statements() {
        assert!(!detect_frame_usage(&stmt(StatementKind::Return(None))));
        assert!(!detect_frame_usage(&stmt(StatementKind::Break)));
        assert!(!detect_frame_usage(&stmt(StatementKind::Empty)));
    }

    #[test]
    fn frame_uniform_params_track_field_list() {
        let inputs = FrameUse {
            reads_inputs: true,
            keyboard: None,
        };
        assert_eq!(inputs.uniform_params().len(), FRAME_INPUT_FIELDS.len());
        assert!(FrameUse::default().uniform_params().is_empty());
        let keys = FrameUse {
            reads_inputs: true,
            keyboard: Some(FrameKeyboard {
                words: 2,
                keys: Vec::new(),
            }),
        };
        assert_eq!(keys.uniform_params().len(), FRAME_INPUT_FIELDS.len() + 4);
    }
}
