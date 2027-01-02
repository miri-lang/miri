// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering for `forall` loops that target GPU accelerators.
//!
//! Extracts the loop body into a synthesized anonymous `gpu fn` kernel and
//! emits a `TerminatorKind::GpuLaunch` at the call site. Each pass of a
//! `gpu frame` is lowered here too, as a kernel its `KernelRole` marks as a
//! frame step.
//!
//! Range bounds, per axis:
//! - The start and the end may each be an Int literal or a runtime Int
//!   expression (e.g., `let n = 4; forall i in 0..n`). When both are literals
//!   the grid is a compile-time constant and the start is baked into the
//!   kernel. Otherwise the grid is computed at run time, and each runtime
//!   bound and each runtime start reaches the kernel as an `int` uniform.
//!
//! Loop variables and captures:
//! - Accepts 1, 2, or 3 loop variables (1D, 2D, and 3D).
//! - A captured array or list binds as a read-write storage buffer when the
//!   body writes it — by a store or as the first argument of an atomic
//!   builtin — or when its elements are atomic, and as a read-only storage
//!   buffer otherwise. The type checker refuses a host-resident one in a loop
//!   it checks as device code; a body specialized for its gpu-resident
//!   arguments was checked as a host loop, so a host argument it reads reaches
//!   the launch as a gpu-resident copy uploaded for it, and one it writes is
//!   refused.
//! - A captured tuple reaches the kernel as its elements, each captured as
//!   above (`tuple_captures`).
//! - A captured scalar is passed by value and is read-only in the kernel. A
//!   `const` is not captured: the kernel holds the value it stands for.

use crate::diagnostics::DiagnosticCode;
use std::collections::HashSet;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::types::type_text;
use crate::ast::gpu_wire::{buffer_conversion, scalar_capture_wire};
use crate::ast::gpu_writes::{visit_buffer_writes, OutArgumentQuery};
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::node::IdNode;
use crate::ast::place_path::{field_binding_name, member_names};
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind, DIM3_TYPE_NAME};
use crate::ast::RangeExpressionType;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::backend::{BackendConfig, BackendMetadata, GpuBodyMetadata};
use crate::mir::body::{BindingResidency, DeviceHandleId, LaunchUniform};
use crate::mir::lambda::LambdaInfo;
use crate::mir::symbol::{GpuKernelKind, Symbol};
use crate::mir::{
    AggregateKind, BinOp, Body, Constant, Dimension, Discriminant, ExecutionModel, GpuIntrinsic,
    GpuLaunchArgs, Local, LocalDecl, MathIntrinsic, Operand, Place, Rvalue,
    Statement as MirStatement, StatementKind as MirStatementKind, StorageClass, Terminator,
    TerminatorKind,
};
use crate::type_checker::statements::gpu_for_captures::unsupported_capture_message;
use crate::type_checker::statements::variables::{buffer_copy_refusal, BufferCopyForm};
use crate::type_checker::utils::AcceleratorBindingKind;

use super::context::{LoweringContext, NameBinding};
use super::expression::lower_expression;
use super::field_groups::LoweredWrites;
use super::gpu_frame::{
    create_frame_input_zeros, frame_uniform_param_count, push_frame_input_params,
};
use super::integer_ranges::{refuse_invalid_forall_range, ForallBounds};
use super::statement::lower_statement;
use super::tuple_captures::{
    bind_tuple_names, hold_tuple_elements, resolve_tuple_elements, TupleCapture,
};

pub const FORALL_GPU_BLOCK_SIZE: u32 = 256;

/// Array of bounds (one per axis: X, Y, Z).
type BoundsArray = [Option<Box<Operand>>; 3];

/// Parameters for GPU launch terminator assembly.
struct GpuLaunchTerminatorParams<'a> {
    kernel: Symbol,
    captures: &'a [CaptureInfo],
    /// The scalar arguments passed ahead of the scalar captures: a frame
    /// pass's frame inputs, empty for any other kernel.
    leading_scalars: Vec<Operand>,
    grid_local: Local,
    block_local: Local,
    bounds: BoundsArray,
    starts: BoundsArray,
}

/// Specifies the bound (end value) for a single axis in an N-D forall loop.
///
/// - `Literal(end, range_type)`: compile-time-constant end value (fast path, fixed grid size).
/// - `Runtime(end_expr, range_type)`: runtime-computed end value (grid computed at runtime,
///   bound passed via uniform buffer).
#[derive(Debug, Clone)]
pub enum AxisBound {
    Literal(i64, RangeExpressionType),
    Runtime(Expression, RangeExpressionType),
}

/// Specifies the start (first index) for a single axis in an N-D forall loop.
///
/// - `Literal(start)`: compile-time-constant start, baked into the kernel as
///   `i = thread + const`.
/// - `Runtime(start_expr)`: runtime-computed start passed to the kernel via a
///   second uniform scalar, so `i = thread + start_uniform`.
#[derive(Debug, Clone)]
pub enum AxisStart {
    Literal(i64),
    Runtime(Expression),
}

/// Specifies one axis (dimension) of an N-D forall loop.
///
/// Fields describe the iteration bounds and the loop variable name.
/// Used to unify 1D, 2D, and 3D lowering into a single N-D path.
#[derive(Debug, Clone)]
pub struct AxisSpec {
    /// The loop variable name (e.g., "i", "j", "k").
    pub name: String,
    /// Start bound (literal or runtime expression).
    pub start: AxisStart,
    /// Loop dimension (X=0, Y=1, Z=2). Derived from axis index.
    pub dimension: Dimension,
    /// End bound (literal or runtime expression).
    pub bound: AxisBound,
}

impl AxisSpec {
    /// The compile-time start value when it is a literal, or an internal error.
    /// Only called on the all-literal fast path, where the start is guaranteed
    /// literal; the error keeps the call total without a panic.
    fn start_literal(&self, span: Span) -> Result<i64, LoweringError> {
        match &self.start {
            AxisStart::Literal(v) => Ok(*v),
            AxisStart::Runtime(_) => Err(LoweringError::unsupported_expression(
                "forall: runtime range start reached the literal grid path".to_string(),
                span,
            )),
        }
    }

    /// Whether this axis needs the runtime lowering path: true when either the
    /// start or the end is a runtime expression.
    fn is_runtime(&self) -> bool {
        matches!(self.start, AxisStart::Runtime(_)) || matches!(self.bound, AxisBound::Runtime(..))
    }
}

/// The most workgroups every device dispatches along one grid axis: WebGPU's
/// guaranteed `maxComputeWorkgroupsPerDimension`.
const MAX_WORKGROUPS_PER_AXIS: u32 = 65_535;

/// The most threads a 1-D loop may dispatch: a kernel numbers them with the
/// device's 32-bit `int`, and a thread past `i32::MAX` would wrap negative and
/// slip under the loop's bounds guard.
const MAX_INDEXED_THREADS: u64 = 1 << 31;

/// Why a 1-D loop longer than [`MAX_INDEXED_THREADS`] is refused. The runtime
/// refuses a runtime-bound loop with the same words.
const DEVICE_INDEX_OVERFLOW: &str = "more threads than a 32-bit device index can number";

/// How a `forall` kernel maps its dispatch grid onto the loop's x index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GridLayout {
    /// Each loop axis owns its grid axis: `workgroup_id * block + local_id`.
    PerAxis,
    /// A 1-D loop whose workgroups may exceed one grid axis and spill into the
    /// y axis: the x index flattens the (x, y) workgroup id first.
    SpilledX,
}

/// How a kernel turns its thread coordinates into loop variables: the grid
/// layout it was dispatched with, the literal grid and workgroup size (`None`
/// grid when it is computed at run time), and each axis's runtime start
/// uniform (`None` for a literal start).
struct LoopIndexing<'a> {
    layout: GridLayout,
    grid: Option<[u32; 3]>,
    block: [u32; 3],
    start_uniforms: &'a [Option<Local>],
}

/// What launches a `forall` kernel: an ordinary loop, or one pass of a
/// `gpu frame`, which the frame driver runs every frame. A frame pass whose
/// body reads `frame` takes the frame inputs as its leading scalar inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KernelRole {
    Forall,
    FramePass { reads_frame_inputs: bool },
}

impl KernelRole {
    fn is_frame_step(self) -> bool {
        match self {
            KernelRole::Forall => false,
            KernelRole::FramePass { .. } => true,
        }
    }

    fn reads_frame_inputs(self) -> bool {
        match self {
            KernelRole::Forall => false,
            KernelRole::FramePass { reads_frame_inputs } => reads_frame_inputs,
        }
    }

    /// How many frame-input parameters the kernel takes.
    fn frame_input_count(self) -> usize {
        frame_uniform_param_count(self.reads_frame_inputs())
    }
}

/// A `forall` kernel to synthesize and launch: the symbol it is emitted as,
/// what launches it, the axes it iterates and what it captures.
pub(super) struct ForallKernel {
    pub symbol: Symbol,
    pub role: KernelRole,
    pub axes: Vec<AxisSpec>,
    pub captures: KernelCaptures,
}

/// Lowers a `forall` loop targeting GPU into a synthesized kernel + `GpuLaunch`.
///
/// Unified N-D entry point that handles 1D, 2D, and 3D loops.
///
/// # Arguments
///
/// - `config`: Backend configuration specifying block sizes for the target GPU.
pub fn lower_forall_gpu(
    ctx: &mut LoweringContext,
    config: &BackendConfig,
    span: &Span,
    stmt_id: usize,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let axes = forall_axes(ctx, decls, iterable, *span)?;
    let captures = collect_kernel_captures(ctx, body, decls, *span)?;

    // Lowerings of this `forall` at one instantiation name its kernel alike:
    // residency specializations of one function emit identical WGSL, so the
    // symbol table keeps the first and the rest share it. Each instantiation
    // of a generic body gets a kernel of its own, compiled at its types.
    let kernel = ForallKernel {
        symbol: Symbol::gpu_kernel(GpuKernelKind::Forall, ctx.kernel_index(stmt_id)),
        role: KernelRole::Forall,
        axes,
        captures,
    };
    lower_forall_kernel(ctx, config, kernel, body, *span)
}

/// The axes a `forall` binding `decls` over `iterable` iterates: one range per
/// loop variable, a tuple of two or three ranges for a 2-D or 3-D loop. A
/// bound that names a `const` is folded to its value, so `0..CONST` takes the
/// fixed-grid path (a real dispatch grid) rather than a runtime bound uniform.
pub(super) fn forall_axes(
    ctx: &LoweringContext,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    span: Span,
) -> Result<Vec<AxisSpec>, LoweringError> {
    let rank = decls.len();
    if !(1..=3).contains(&rank) {
        return Err(LoweringError::unsupported_expression(
            format!("forall: expected 1, 2, or 3 loop variables, got {}", rank),
            span,
        ));
    }
    let folded_iterable = fold_iterable_bounds(ctx, iterable);
    extract_axes(decls, &folded_iterable, &span, rank)
}

/// Synthesizes `kernel`'s body over `body` and emits the `GpuLaunch` that runs
/// it, dropping after the launch the tuple elements held for it.
pub(super) fn lower_forall_kernel(
    ctx: &mut LoweringContext,
    config: &BackendConfig,
    kernel: ForallKernel,
    body: &Statement,
    span: Span,
) -> Result<(), LoweringError> {
    let (kernel_body, requests) = build_kernel_body_nd(ctx, config, &kernel, body, span)?;
    ctx.lambda_bodies.push(LambdaInfo {
        symbol: kernel.symbol.clone(),
        body: kernel_body,
        requests,
        captures: Vec::new(),
    });

    emit_gpu_launch_nd(ctx, config, &kernel, span)?;
    // The launch was the last read of the tuple elements held for it.
    for &element in &kernel.captures.held {
        ctx.emit_temp_drop(element, 0, span);
    }
    Ok(())
}

/// Builds an AxisSpec from a range expression and variable declaration.
fn axis_from_range(
    var_decl: &VariableDeclaration,
    range_expr: &Expression,
    dimension: Dimension,
    span: Span,
) -> Result<AxisSpec, LoweringError> {
    let ExpressionKind::Range(start, Some(end), range_type) = &range_expr.node else {
        return Err(LoweringError::unsupported_expression(
            "forall range must be a bounded numeric range like '0..n'".to_string(),
            span,
        ));
    };
    let start_spec = if matches!(&start.node, ExpressionKind::Literal(Literal::Integer(_))) {
        AxisStart::Literal(read_int_literal(start, span)?)
    } else {
        AxisStart::Runtime((**start).clone())
    };
    let bound = if matches!(&end.node, ExpressionKind::Literal(Literal::Integer(_))) {
        AxisBound::Literal(read_int_literal(end, span)?, range_type.clone())
    } else {
        AxisBound::Runtime((**end).clone(), range_type.clone())
    };
    Ok(AxisSpec {
        name: var_decl.name.clone(),
        start: start_spec,
        dimension,
        bound,
    })
}

/// Extracts axis specifications from the iterable and variable declarations.
fn extract_axes(
    decls: &[VariableDeclaration],
    iterable: &Expression,
    span: &Span,
    rank: usize,
) -> Result<Vec<AxisSpec>, LoweringError> {
    match rank {
        1 => {
            let axis = axis_from_range(&decls[0], iterable, Dimension::X, *span)?;
            Ok(vec![axis])
        }
        2 => {
            let ExpressionKind::Tuple(ranges) = &iterable.node else {
                return Err(LoweringError::unsupported_expression(
                    "2D forall: expected a tuple of two ranges".to_string(),
                    *span,
                ));
            };
            if ranges.len() != 2 {
                return Err(LoweringError::unsupported_expression(
                    format!("2D forall: expected exactly 2 ranges, got {}", ranges.len()),
                    *span,
                ));
            }
            let mut axes = Vec::new();
            for (idx, (range_expr, var_decl)) in ranges.iter().zip(&decls[0..2]).enumerate() {
                let dimension = if idx == 0 { Dimension::X } else { Dimension::Y };
                let axis = axis_from_range(var_decl, range_expr, dimension, *span)?;
                axes.push(axis);
            }
            Ok(axes)
        }
        3 => {
            let ExpressionKind::Tuple(ranges) = &iterable.node else {
                return Err(LoweringError::unsupported_expression(
                    "3D forall: expected a tuple of three ranges".to_string(),
                    *span,
                ));
            };
            if ranges.len() != 3 {
                return Err(LoweringError::unsupported_expression(
                    format!("3D forall: expected exactly 3 ranges, got {}", ranges.len()),
                    *span,
                ));
            }
            let mut axes = Vec::new();
            for (idx, (range_expr, var_decl)) in ranges.iter().zip(&decls[0..3]).enumerate() {
                let dimension = match idx {
                    0 => Dimension::X,
                    1 => Dimension::Y,
                    2 => Dimension::Z,
                    _ => unreachable!(),
                };
                let axis = axis_from_range(var_decl, range_expr, dimension, *span)?;
                axes.push(axis);
            }
            Ok(axes)
        }
        _ => unreachable!("rank validated to 1..=3 above"),
    }
}

/// Computes kernel grid size for literal mode.
fn compute_kernel_grid_size(
    axes: &[AxisSpec],
    block: [u32; 3],
    runtime: bool,
    span: Span,
) -> Result<Option<[u32; 3]>, LoweringError> {
    if runtime {
        return Ok(None);
    }

    let mut grid = [1u32; 3];
    for (i, axis) in axes.iter().enumerate() {
        if let AxisBound::Literal(end, range_type) = &axis.bound {
            let length =
                compute_range_length(axis.start_literal(span)?, *end, range_type.clone(), span)?;
            grid[i] = literal_grid_dim(length, block[i]);
        } else {
            unreachable!("literal mode checked above");
        }
    }
    fit_literal_grid(axes.len(), grid, block, span).map(Some)
}

/// Spreads a rank-`rank` literal grid so no axis exceeds
/// [`MAX_WORKGROUPS_PER_AXIS`], refusing a 1-D loop with more threads than the
/// device index can number.
fn fit_literal_grid(
    rank: usize,
    grid: [u32; 3],
    block: [u32; 3],
    span: Span,
) -> Result<[u32; 3], LoweringError> {
    let grid = spill_literal_grid(rank, grid);
    if rank == 1 && dispatched_threads(grid, block) > MAX_INDEXED_THREADS {
        return Err(LoweringError::unsupported_expression(
            format!("forall: this loop dispatches {DEVICE_INDEX_OVERFLOW}"),
            span,
        ));
    }
    Ok(grid)
}

/// Every thread a grid of `block`-sized workgroups dispatches.
fn dispatched_threads(grid: [u32; 3], block: [u32; 3]) -> u64 {
    grid.iter().chain(&block).map(|&n| u64::from(n)).product()
}

/// A 1-D literal grid with its x workgroups spread over the x and y axes so
/// neither exceeds [`MAX_WORKGROUPS_PER_AXIS`]. A grid that fits one axis, and
/// every 2-D or 3-D grid, is returned unchanged.
pub(crate) fn spill_literal_grid(rank: usize, grid: [u32; 3]) -> [u32; 3] {
    if rank != 1 {
        return grid;
    }
    let rows = grid[0].saturating_sub(1) / MAX_WORKGROUPS_PER_AXIS + 1;
    [grid[0].div_ceil(rows), rows, grid[2]]
}

/// The kernel grid layout: a 1-D loop spills when its grid is computed at run
/// time or its literal grid exceeds one axis.
pub(crate) fn grid_layout(kernel_grid: Option<[u32; 3]>, rank: usize) -> GridLayout {
    match kernel_grid {
        _ if rank != 1 => GridLayout::PerAxis,
        Some([_, 1, _]) => GridLayout::PerAxis,
        Some(_) | None => GridLayout::SpilledX,
    }
}

/// The unrounded logical per-axis iteration extent for a literal-bound `forall`
/// (each axis's loop length), or `None` when any bound is runtime. Unlike the
/// dispatch grid this is not rounded up to the block size, so it recovers the
/// exact canvas dimensions of a 2-D paint kernel.
fn compute_kernel_logical_extent(
    axes: &[AxisSpec],
    runtime: bool,
    span: Span,
) -> Result<Option<[u32; 3]>, LoweringError> {
    if runtime {
        return Ok(None);
    }
    let mut extent = [1u32; 3];
    for (i, axis) in axes.iter().enumerate() {
        if let AxisBound::Literal(end, range_type) = &axis.bound {
            let length =
                compute_range_length(axis.start_literal(span)?, *end, range_type.clone(), span)?;
            extent[i] = u32::try_from(length.max(0)).unwrap_or(u32::MAX);
        }
    }
    Ok(Some(extent))
}

/// The kernel-side start offset for an axis: a compile-time constant for a
/// literal start, or the start uniform, read as `int`, for a runtime start.
///
/// `start_uniform` is the kernel's `_start_{x,y,z}` uniform parameter local; it
/// is `Some` exactly when the axis start is runtime. When it is missing for a
/// runtime start (never emitted in practice), a `0` offset keeps the kernel
/// total without a panic.
fn axis_start_operand(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    start_uniform: Option<Local>,
    span: Span,
) -> Operand {
    match (&axis.start, start_uniform) {
        (AxisStart::Literal(v), _) => int_constant(*v, span),
        (AxisStart::Runtime(_), Some(uniform)) => {
            let i64_ty = Type::new(TypeKind::Int, span);
            let cast_local = ctx.push_temp(i64_ty.clone(), span);
            push_assign(
                ctx,
                cast_local,
                Rvalue::Cast(Box::new(Operand::Copy(Place::new(uniform))), i64_ty),
                span,
            );
            Operand::Copy(Place::new(cast_local))
        }
        (AxisStart::Runtime(_), None) => int_constant(0, span),
    }
}

/// One loop variable of a kernel: its local, the start it counts from, and
/// whether its bounds guard must also check `local >= start`.
struct LoopVariable {
    local: Local,
    start: Operand,
    guards_start: bool,
}

/// Builds loop local variables from thread indices and axis starts.
fn build_loop_locals(
    ctx: &mut LoweringContext,
    axes: &[AxisSpec],
    indexing: LoopIndexing,
    span: Span,
) -> Vec<LoopVariable> {
    let i64_ty = Type::new(TypeKind::Int, span);
    let mut loop_vars = Vec::new();

    for (i, axis) in axes.iter().enumerate() {
        let thread_int = compute_loop_thread_index(ctx, indexing.layout, axis.dimension, span);
        let start_uniform = indexing.start_uniforms.get(i).copied().flatten();
        let start = axis_start_operand(ctx, axis, start_uniform, span);
        let local = ctx.push_local(axis.name.clone(), i64_ty.clone(), span);
        // Wraps rather than checks: a thread past the end of the range may
        // carry the index past the device `int`, which the bounds guard
        // (see `index_may_wrap`) then turns away.
        push_assign(
            ctx,
            local,
            Rvalue::MathIntrinsic(
                MathIntrinsic::WrappingAdd,
                vec![Operand::Copy(Place::new(thread_int)), start.clone()],
            ),
            span,
        );
        let guards_start = index_may_wrap(axis, &indexing);
        loop_vars.push(LoopVariable {
            local,
            start,
            guards_start,
        });
    }

    loop_vars
}

/// Whether a thread of `axis` past the end of its range can carry the loop
/// variable past the device `int`'s maximum, wrapping it negative and under the
/// `< end` guard. Such an axis also guards `>= start`: a wrapped index is
/// always below the start it was counted from. A literal grid decides it
/// statically; a grid computed at run time always needs the guard.
fn index_may_wrap(axis: &AxisSpec, indexing: &LoopIndexing) -> bool {
    let (AxisStart::Literal(start), Some(grid)) = (&axis.start, indexing.grid) else {
        return true;
    };
    let dim = axis.dimension as usize;
    let threads = match indexing.layout {
        GridLayout::PerAxis => u64::from(grid[dim]) * u64::from(indexing.block[dim]),
        GridLayout::SpilledX => {
            dispatched_threads([grid[0], grid[1], 1], [indexing.block[0], 1, 1])
        }
    };
    i128::from(*start) + i128::from(threads) - 1 > i128::from(i32::MAX)
}

/// The zero-based index of the calling thread along `dimension` of a grid laid
/// out as `layout`.
pub(crate) fn compute_loop_thread_index(
    ctx: &mut LoweringContext,
    layout: GridLayout,
    dimension: Dimension,
    span: Span,
) -> Local {
    match layout {
        GridLayout::PerAxis => compute_thread_index(ctx, dimension, span),
        GridLayout::SpilledX => compute_spilled_thread_index(ctx, span),
    }
}

/// The kernel parameter locals for the runtime uniforms of a `forall` loop.
struct UniformParams {
    /// One loop-bound (end) uniform per axis, in axis order. Empty in literal mode.
    bounds: Vec<Local>,
    /// One entry per axis: `Some(local)` for the runtime-start uniform of that
    /// axis, `None` when the axis start is a compile-time literal.
    starts: Vec<Option<Local>>,
}

/// Pushes kernel parameters: buffer globals, the per-axis loop bound uniforms,
/// the runtime-start uniforms, the frame inputs of a frame pass that reads
/// them, then the scalar-capture uniforms.
///
/// Parameter order is buffers, all bound uniforms, the start uniforms, the
/// frame inputs, then the scalar captures. Binding indices are assigned by both
/// the WGSL emitter (which walks kernel params in this order) and the runtime
/// host driver, which builds its bind group as storage buffers, then the
/// per-axis bound/start uniforms, then the pooled scalar-input `_Inputs`
/// uniform. The two must agree: pushing bounds and starts ahead of the scalar
/// inputs keeps the `_Inputs` binding last on both sides, so a scalar input is
/// never bound to a loop-bound buffer (which would make the scalar read the
/// bound's value). The frame inputs lead the pooled scalars, so they sit at the
/// fixed offsets the web driver writes them at.
fn push_kernel_params(
    ctx: &mut LoweringContext,
    kernel: &ForallKernel,
    buffer_captures: &[&CaptureInfo],
    scalar_captures: &[&CaptureInfo],
    runtime: bool,
    span: Span,
) -> UniformParams {
    let axes = kernel.axes.as_slice();
    for cap in buffer_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class =
            capture_storage_class(&cap.ty.kind, StorageClass::GpuGlobal);
        unname_path_capture(ctx, local, &cap.name);
    }

    let mut bounds = Vec::new();
    let mut starts = vec![None; axes.len()];
    if runtime {
        for axis in axes {
            let bound_name = match axis.dimension {
                Dimension::X => "_bound_x",
                Dimension::Y => "_bound_y",
                Dimension::Z => "_bound_z",
            };
            bounds.push(push_launch_uniform(
                ctx,
                bound_name,
                LaunchUniform::LoopBound,
                span,
            ));
        }
        for (i, axis) in axes.iter().enumerate() {
            if !matches!(axis.start, AxisStart::Runtime(_)) {
                continue;
            }
            let start_name = match axis.dimension {
                Dimension::X => "_start_x",
                Dimension::Y => "_start_y",
                Dimension::Z => "_start_z",
            };
            starts[i] = Some(push_launch_uniform(
                ctx,
                start_name,
                LaunchUniform::RangeStart,
                span,
            ));
        }
    }

    if kernel.role.reads_frame_inputs() {
        push_frame_input_params(ctx, span);
    }
    for cap in scalar_captures {
        let local = ctx.push_param(cap.name.clone(), cap.ty.clone(), span);
        ctx.body.local_decls[local.0].storage_class =
            capture_storage_class(&cap.ty.kind, StorageClass::UniformBuffer);
        unname_path_capture(ctx, local, &cap.name);
    }

    UniformParams { bounds, starts }
}

/// Gives the parameter `local` of a capture named by a path (`bloom.spots`,
/// a field binding) no source name, while the name still resolves to it: the
/// backend names it as it names any parameter without one, since the path
/// would turn into a device identifier a source binding can also turn into.
fn unname_path_capture(ctx: &mut LoweringContext, local: Local, name: &str) {
    if name.contains('.') {
        ctx.body.local_decls[local.0].name = None;
    }
}

/// Pushes an `Int` kernel parameter the launch fills in, marked with its
/// `role` so backends bind it as its own uniform. The name is only a debugging
/// aid: nothing downstream reads it to decide what the parameter is.
pub(crate) fn push_launch_uniform(
    ctx: &mut LoweringContext,
    name: &str,
    role: LaunchUniform,
    span: Span,
) -> Local {
    let local = ctx.push_param(name.to_string(), Type::new(TypeKind::Int, span), span);
    let decl = &mut ctx.body.local_decls[local.0];
    decl.storage_class = StorageClass::UniformBuffer;
    decl.launch_uniform = Some(role);
    local
}

/// Maps an [`AcceleratorBindingKind`] to the MIR storage class a kernel
/// parameter of that binding is declared with.
fn binding_kind_storage_class(kind: AcceleratorBindingKind) -> StorageClass {
    match kind {
        AcceleratorBindingKind::Storage => StorageClass::GpuGlobal,
        AcceleratorBindingKind::Uniform => StorageClass::UniformBuffer,
        AcceleratorBindingKind::PushConstant => StorageClass::GpuConstant,
    }
}

/// Storage class a forall capture of `kind` binds with, sourced from the
/// accelerator binding-kind registry ([`accelerable_binding_kind`]): a
/// buffer-backed collection binds as a `Storage` global, a scalar as a
/// `Uniform`. `default` covers the unreachable case where the registry has no
/// binding for a type that nonetheless reached the capture set — it keeps the
/// assignment total without a panic rather than guessing.
fn capture_storage_class(kind: &TypeKind, default: StorageClass) -> StorageClass {
    crate::type_checker::utils::accelerable_binding_kind(kind)
        .map(binding_kind_storage_class)
        .unwrap_or(default)
}

/// Builds an N-D kernel body for a forall GPU loop.
/// Handles both literal and runtime bounds uniformly via slice-driven axes.
///
/// # Algorithm
/// - Rank determined by `axes.len()` (1..=3).
/// - Detect mode: `runtime = axes.iter().any(|a| matches!(a.bound, AxisBound::Runtime(_)))`
/// - Literal mode: compile-time grid, no uniform params for bounds.
/// - Runtime mode: runtime grid, each axis gets a `_bound_x/_bound_y/_bound_z` uniform param.
/// - Emit N-D bounds check: fold left-associative AND over `(loop_var_i < limit_i)` for each axis.
fn build_kernel_body_nd(
    parent: &mut LoweringContext,
    config: &BackendConfig,
    forall: &ForallKernel,
    body: &Statement,
    span: Span,
) -> Result<(Body, crate::mir::lowering::requests::LoweringRequests), LoweringError> {
    let axes = forall.axes.as_slice();
    let (buffer_captures, scalar_captures): (Vec<_>, Vec<_>) =
        forall.captures.infos.iter().partition(|c| !c.is_scalar);

    let runtime = axes.iter().any(|a| a.is_runtime());
    let read_only_count = launch_uniform_count(axes, runtime)
        + forall.role.frame_input_count()
        + scalar_captures.len();
    let arg_count = buffer_captures.len() + read_only_count;

    let mut kernel = Body::new(arg_count, span, ExecutionModel::GpuKernel);
    kernel
        .local_decls
        .push(LocalDecl::new(Type::new(TypeKind::Void, span), span));

    let block = config.block_size(axes.len());
    let metadata = kernel_metadata(axes, block, forall.role, runtime, span)?;
    let grid_size = metadata.grid_size;
    kernel.backend_metadata = Some(BackendMetadata::Gpu(metadata));
    mark_written_params(&mut kernel, &buffer_captures, read_only_count);

    let mut ctx = LoweringContext::for_kernel(kernel, parent);

    let uniforms = push_kernel_params(
        &mut ctx,
        forall,
        &buffer_captures,
        &scalar_captures,
        runtime,
        span,
    );
    let tuples = bind_tuple_names(&mut ctx, &forall.captures.tuples, span)?;

    let indexing = LoopIndexing {
        layout: grid_layout(grid_size, axes.len()),
        grid: grid_size,
        block,
        start_uniforms: &uniforms.starts,
    };
    let loop_vars = build_loop_locals(&mut ctx, axes, indexing, span);

    emit_bounds_check_nd(
        &mut ctx,
        axes,
        &loop_vars,
        &uniforms.bounds,
        runtime,
        body,
        span,
    )?;

    // The functions the kernel declares are lowered beside it.
    parent.lambda_bodies.append(&mut ctx.lambda_bodies);
    let mut kernel = ctx.body;
    resolve_tuple_elements(&mut kernel, &tuples);
    refuse_buffer_copies(&kernel, &buffer_captures)?;
    Ok((kernel, ctx.requests))
}

/// The GPU metadata of a kernel over `axes` in workgroups of `block` threads
/// launched as `role`: its literal grid and loop extent, `None` when a bound
/// is known only at run time.
fn kernel_metadata(
    axes: &[AxisSpec],
    block: [u32; 3],
    role: KernelRole,
    runtime: bool,
    span: Span,
) -> Result<GpuBodyMetadata, LoweringError> {
    Ok(GpuBodyMetadata {
        workgroup_size: Some(block),
        grid_size: compute_kernel_grid_size(axes, block, runtime, span)?,
        logical_extent: compute_kernel_logical_extent(axes, runtime, span)?,
        required_capabilities: Vec::new(),
        is_frame_step: role.is_frame_step(),
        reads_frame_inputs: role.reads_frame_inputs(),
    })
}

/// How many launch uniforms a kernel over `axes` takes: in runtime mode, one
/// loop bound per axis plus one start per axis whose start is runtime.
fn launch_uniform_count(axes: &[AxisSpec], runtime: bool) -> usize {
    if !runtime {
        return 0;
    }
    let runtime_starts = axes
        .iter()
        .filter(|a| matches!(a.start, AxisStart::Runtime(_)))
        .count();
    axes.len() + runtime_starts
}

/// Refuses the first copy `kernel` makes of a whole buffer it captures, named
/// by `buffer_captures` in the order its first parameters bind them: out of
/// the buffer, whether it initializes a local or is assigned to one, or into
/// it, whatever value is assigned. A buffer lives in device storage, and a
/// kernel reads and writes it in place. The type checker refuses such a copy
/// in a loop it checks as device code; a body specialized for its
/// gpu-resident arguments was checked as a host loop, where the copy is an
/// ordinary value, so its kernel is held to it here, once every tuple element
/// the kernel copies resolves to the buffer it is.
fn refuse_buffer_copies(
    kernel: &Body,
    buffer_captures: &[&CaptureInfo],
) -> Result<(), LoweringError> {
    let statements = kernel.basic_blocks.iter().flat_map(|data| &data.statements);
    for statement in statements {
        let Some((message, help)) =
            statement_copy_refusal(kernel, &statement.kind, buffer_captures)
        else {
            continue;
        };
        return Err(LoweringError::coded(
            DiagnosticCode::TarGpuResidencyViolation,
            message,
            statement.span,
            Some(help),
        ));
    }
    Ok(())
}

/// The message and the repair refusing the copy of a whole buffer that `kind`,
/// a statement of `kernel`, makes: out of a buffer capture first, else into
/// one; `None` when it copies no buffer whole.
fn statement_copy_refusal(
    kernel: &Body,
    kind: &MirStatementKind,
    buffer_captures: &[&CaptureInfo],
) -> Option<(String, String)> {
    let (into, value, form) = store(kind)?;
    let copied = whole_local(value);
    let local_name = |place: &Place| kernel.local_decls[place.local.0].name.as_deref();
    if let Some(buffer) = copied.and_then(|place| buffer_capture(place, buffer_captures)) {
        return Some(buffer_copy_refusal(&buffer.name, local_name(into), form));
    }
    let buffer = buffer_capture(into, buffer_captures)?;
    let source = copied.and_then(local_name);
    Some(buffer_copy_refusal(
        &buffer.name,
        source,
        BufferCopyForm::Overwrite,
    ))
}

/// The place `kind` stores into, the value it stores, and whether the store
/// initializes the place or is assigned to it; `None` when `kind` stores
/// nothing.
fn store(kind: &MirStatementKind) -> Option<(&Place, &Rvalue, BufferCopyForm)> {
    match kind {
        MirStatementKind::Assign(into, value) => Some((into, value, BufferCopyForm::Binding)),
        MirStatementKind::Reassign(into, value) => Some((into, value, BufferCopyForm::Assignment)),
        MirStatementKind::StorageLive(_)
        | MirStatementKind::StorageDead(..)
        | MirStatementKind::IncRef(_)
        | MirStatementKind::DecRef(_)
        | MirStatementKind::Dealloc(_)
        | MirStatementKind::ReadHeader(_)
        | MirStatementKind::Nop => None,
    }
}

/// The local `value` reads whole; `None` when it reads no local, or only a
/// part of one.
fn whole_local(value: &Rvalue) -> Option<&Place> {
    let Rvalue::Use(Operand::Copy(place) | Operand::Move(place)) = value else {
        return None;
    };
    place.projection.is_empty().then_some(place)
}

/// The buffer capture whose kernel parameter `place` is, whole; `None` for a
/// part of one or any other place.
fn buffer_capture<'c>(
    place: &Place,
    buffer_captures: &[&'c CaptureInfo],
) -> Option<&'c CaptureInfo> {
    if !place.projection.is_empty() {
        return None;
    }
    let parameter = place.local.0.checked_sub(1)?;
    buffer_captures.get(parameter).copied()
}

/// Records which kernel params the kernel writes. Mirrors the param push order
/// in `push_kernel_params`: buffers first, then the bound/start uniforms, the
/// frame inputs and the scalar captures (`read_only_count` of them). Only
/// buffers can be written; every uniform and scalar is read-only.
fn mark_written_params(
    kernel: &mut Body,
    buffer_captures: &[&CaptureInfo],
    read_only_count: usize,
) {
    let mut read_write: Vec<bool> = buffer_captures.iter().map(|c| c.is_written).collect();
    read_write.extend(std::iter::repeat_n(false, read_only_count));
    kernel.signature.storage_read_write = read_write;
    let mut param_written: Vec<bool> = buffer_captures.iter().map(|c| c.writes_buffer).collect();
    param_written.resize(kernel.signature.storage_read_write.len(), false);
    kernel.signature.param_written = param_written;
}

/// Builds a per-axis bounds check condition: `loop_var_i < limit_i`, and
/// `loop_var_i >= start_i` too when the loop variable can wrap.
fn build_per_axis_check(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    loop_var: &LoopVariable,
    uniform_bound: Option<Local>,
    span: Span,
) -> Result<Local, LoweringError> {
    let loop_local = loop_var.local;
    let i64_ty = Type::new(TypeKind::Int, span);

    let limit_operand = if let Some(uniform_local) = uniform_bound {
        let uniform_cast_local = ctx.push_temp(i64_ty.clone(), span);
        push_assign(
            ctx,
            uniform_cast_local,
            Rvalue::Cast(
                Box::new(Operand::Copy(Place::new(uniform_local))),
                i64_ty.clone(),
            ),
            span,
        );
        Operand::Copy(Place::new(uniform_cast_local))
    } else {
        if let AxisBound::Literal(end, range_type) = &axis.bound {
            let start = axis.start_literal(span)?;
            let limit = start
                .checked_add(compute_range_length(start, *end, range_type.clone(), span)?)
                .ok_or_else(|| bounds_overflow_err(span))?;
            int_constant(limit, span)
        } else {
            unreachable!("runtime bounds should have uniform_bound");
        }
    };

    let check_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    push_assign(
        ctx,
        check_local,
        Rvalue::BinaryOp(
            BinOp::Lt,
            Box::new(Operand::Copy(Place::new(loop_local))),
            Box::new(limit_operand),
        ),
        span,
    );
    if !loop_var.guards_start {
        return Ok(check_local);
    }

    let from_start = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    push_assign(
        ctx,
        from_start,
        Rvalue::BinaryOp(
            BinOp::Ge,
            Box::new(Operand::Copy(Place::new(loop_local))),
            Box::new(loop_var.start.clone()),
        ),
        span,
    );
    Ok(fold_conditions(ctx, &[check_local, from_start], span))
}

/// Folds per-axis conditions into a single AND condition.
fn fold_conditions(ctx: &mut LoweringContext, conditions: &[Local], span: Span) -> Local {
    if conditions.len() == 1 {
        return conditions[0];
    }

    let mut result = conditions[0];
    for &check in &conditions[1..] {
        let and_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
        push_assign(
            ctx,
            and_local,
            Rvalue::BinaryOp(
                BinOp::BitAnd,
                Box::new(Operand::Copy(Place::new(result))),
                Box::new(Operand::Copy(Place::new(check))),
            ),
            span,
        );
        result = and_local;
    }
    result
}

/// Emits an N-D bounds check for forall GPU loops.
/// Handles 1, 2, or 3 axes uniformly by folding a left-associative AND over
/// the per-axis condition `(loop_var_i < limit_i)`.
fn emit_bounds_check_nd(
    ctx: &mut LoweringContext,
    axes: &[AxisSpec],
    loop_vars: &[LoopVariable],
    uniform_bounds: &[Local],
    runtime: bool,
    body: &Statement,
    span: Span,
) -> Result<(), LoweringError> {
    let mut bound_checks = Vec::new();
    for (i, (axis, loop_var)) in axes.iter().zip(loop_vars).enumerate() {
        let uniform_bound = if runtime {
            Some(uniform_bounds[i])
        } else {
            None
        };
        let check = build_per_axis_check(ctx, axis, loop_var, uniform_bound, span)?;
        bound_checks.push(check);
    }

    let final_cond = fold_conditions(ctx, &bound_checks, span);

    let body_bb = ctx.new_basic_block();
    let exit_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(final_cond)),
            targets: vec![(Discriminant::bool_true(), body_bb)],
            otherwise: exit_bb,
        },
        span,
    ));

    ctx.set_current_block(body_bb);
    lower_statement(ctx, body)?;
    if ctx.body.basic_blocks[ctx.current_block.0]
        .terminator
        .is_none()
    {
        ctx.set_terminator(Terminator::new(
            TerminatorKind::Goto { target: exit_bb },
            span,
        ));
    }

    ctx.set_current_block(exit_bb);
    ctx.set_terminator(Terminator::new(TerminatorKind::Return, span));

    Ok(())
}

/// Converts an operand to a local variable if it's not already one.
/// If operand is a simple Copy of an existing local, returns that local.
/// Otherwise materializes to a temp local.
fn operand_to_local(ctx: &mut LoweringContext, op: &Operand, span: Span) -> Local {
    if let Operand::Copy(Place { local, projection }) = op {
        if projection.is_empty() {
            return *local;
        }
    }
    let i64_ty = Type::new(TypeKind::Int, span);
    let temp = ctx.push_temp(i64_ty, span);
    push_assign(ctx, temp, Rvalue::Use(op.clone()), span);
    temp
}

/// Computes end operand for a single axis (literal or runtime).
fn compute_axis_end_op(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    written_end: Operand,
    i64_ty: &Type,
    span: Span,
) -> Result<Operand, LoweringError> {
    match &axis.bound {
        AxisBound::Literal(end, range_type) => {
            let end_val = match &axis.start {
                AxisStart::Literal(start) => {
                    let length = compute_range_length(*start, *end, range_type.clone(), span)?;
                    start
                        .checked_add(length)
                        .ok_or_else(|| bounds_overflow_err(span))?
                }
                AxisStart::Runtime(_) => exclusive_range_end(*end, range_type, span)?,
            };
            Ok(materialize_operand_to_local(
                ctx,
                int_constant(end_val, span),
                span,
            ))
        }
        AxisBound::Runtime(_, range_type) => {
            let mut op = written_end;
            if *range_type == RangeExpressionType::Inclusive {
                let plus_one_local = ctx.push_temp(i64_ty.clone(), span);
                push_assign(
                    ctx,
                    plus_one_local,
                    Rvalue::BinaryOp(BinOp::Add, Box::new(op), Box::new(int_constant(1, span))),
                    span,
                );
                op = Operand::Copy(Place::new(plus_one_local));
            }
            Ok(materialize_operand_to_local(ctx, op, span))
        }
    }
}

/// The end of one axis as written: a constant for a literal end, or the
/// lowered end expression materialized to a local for a runtime end.
fn compute_axis_written_end(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    span: Span,
) -> Result<Operand, LoweringError> {
    match &axis.bound {
        AxisBound::Literal(end, _) => Ok(int_constant(*end, span)),
        AxisBound::Runtime(end_expr, _) => {
            let op = lower_expression(ctx, end_expr, None)?;
            Ok(materialize_operand_to_local(ctx, op, span))
        }
    }
}

/// Stops the program when the range of `axis`, from `start` to the end
/// `written_end` as written, runs downward or holds a negative index.
fn refuse_invalid_axis_range(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    (start, written_end): (&Operand, &Operand),
    span: Span,
) {
    let inclusive = match &axis.bound {
        AxisBound::Literal(_, range_type) | AxisBound::Runtime(_, range_type) => {
            *range_type == RangeExpressionType::Inclusive
        }
    };
    let range = ForallBounds {
        start: start.clone(),
        end: written_end.clone(),
        ty: Type::new(TypeKind::Int, span),
        inclusive,
    };
    refuse_invalid_forall_range(ctx, &range, span);
}

/// Computes the host-side start operand for a single axis: a constant for a
/// literal start, or the lowered start expression for a runtime start. A
/// runtime start is materialized to a local so it can be reused for both the
/// grid-length arithmetic and the uniform value passed to the kernel.
fn compute_axis_start_op(
    ctx: &mut LoweringContext,
    axis: &AxisSpec,
    span: Span,
) -> Result<Operand, LoweringError> {
    match &axis.start {
        // A literal start stays a bare constant so the existing runtime-*end*
        // path (literal start, runtime end) keeps its exact MIR shape — no extra
        // temp is introduced for the common `0..n` case.
        AxisStart::Literal(v) => Ok(int_constant(*v, span)),
        AxisStart::Runtime(start_expr) => {
            let op = lower_expression(ctx, start_expr, None)?;
            Ok(materialize_operand_to_local(ctx, op, span))
        }
    }
}

/// Computes runtime grid dimensions, per-axis end bounds, and per-axis runtime
/// range starts for a forall GPU loop.
///
/// Returns `(grid_local, bounds, starts)` where `bounds[i]` is the end operand
/// carried into the kernel as the loop limit and `starts[i]` is `Some(start_op)`
/// only for an axis whose start is a runtime expression (literal starts are
/// baked into the kernel and produce `None`).
fn compute_runtime_grid_and_bounds(
    ctx: &mut LoweringContext,
    axes: &[AxisSpec],
    block_size: &[u32; 3],
    span: Span,
) -> Result<(Local, BoundsArray, BoundsArray), LoweringError> {
    let dim3_ty = Type::new(TypeKind::Custom(DIM3_TYPE_NAME.to_string(), None), span);
    let i64_ty = Type::new(TypeKind::Int, span);

    let mut grid_values = vec![int_constant(1, span); 3];
    let mut bounds: BoundsArray = [None, None, None];
    let mut starts: BoundsArray = [None, None, None];

    // Each axis's start is evaluated before its end, axis by axis in written
    // order, as `for` and the host `forall` evaluate a range, and a range that
    // runs downward or holds a negative index stops the program before the
    // launch.
    for (i, axis) in axes.iter().enumerate() {
        let start_op = compute_axis_start_op(ctx, axis, span)?;
        let written_end = compute_axis_written_end(ctx, axis, span)?;
        refuse_invalid_axis_range(ctx, axis, (&start_op, &written_end), span);
        let end_op = compute_axis_end_op(ctx, axis, written_end, &i64_ty, span)?;
        let clamped_length = compute_clamped_length(ctx, end_op.clone(), start_op.clone(), span);
        let grid_dim = compute_grid_size(ctx, clamped_length, block_size[i], span);
        grid_values[i] = Operand::Copy(Place::new(grid_dim));

        bounds[i] = Some(Box::new(end_op));
        if matches!(axis.start, AxisStart::Runtime(_)) {
            starts[i] = Some(Box::new(start_op));
        }
    }
    if let [_] = axes {
        let workgroups = operand_to_local(ctx, &grid_values[0], span);
        let (columns, rows) = spill_runtime_grid(ctx, workgroups, span);
        grid_values[0] = Operand::Copy(Place::new(columns));
        grid_values[1] = Operand::Copy(Place::new(rows));
    }

    let grid_x = operand_to_local(ctx, &grid_values[0], span);
    let grid_y = operand_to_local(ctx, &grid_values[1], span);
    let grid_z = operand_to_local(ctx, &grid_values[2], span);

    let grid_local = ctx.push_temp(dim3_ty.clone(), span);
    push_assign(
        ctx,
        grid_local,
        Rvalue::Aggregate(
            AggregateKind::Struct(dim3_ty),
            vec![
                Operand::Copy(Place::new(grid_x)),
                Operand::Copy(Place::new(grid_y)),
                Operand::Copy(Place::new(grid_z)),
            ],
        ),
        span,
    );

    Ok((grid_local, bounds, starts))
}

/// Builds literal (compile-time) grid Dim3 for forall GPU loop.
fn build_literal_grid_dim3(
    ctx: &mut LoweringContext,
    axes: &[AxisSpec],
    block_size: &[u32; 3],
    span: Span,
) -> Result<Local, LoweringError> {
    let dim3_ty = Type::new(TypeKind::Custom(DIM3_TYPE_NAME.to_string(), None), span);
    let mut grid = [1u32; 3];

    for (i, axis) in axes.iter().enumerate() {
        if let AxisBound::Literal(end, range_type) = &axis.bound {
            let length =
                compute_range_length(axis.start_literal(span)?, *end, range_type.clone(), span)?;
            grid[i] = literal_grid_dim(length, block_size[i]);
        }
    }
    let grid = spill_literal_grid(axes.len(), grid);

    let grid_local = ctx.push_temp(dim3_ty.clone(), span);
    push_assign(
        ctx,
        grid_local,
        Rvalue::Aggregate(
            AggregateKind::Struct(dim3_ty),
            vec![
                int_constant(i64::from(grid[0]), span),
                int_constant(i64::from(grid[1]), span),
                int_constant(i64::from(grid[2]), span),
            ],
        ),
        span,
    );

    Ok(grid_local)
}

/// Builds block size Dim3 for GPU kernel launch.
fn build_block_dim3(ctx: &mut LoweringContext, block_size: &[u32; 3], span: Span) -> Local {
    let dim3_ty = Type::new(TypeKind::Custom(DIM3_TYPE_NAME.to_string(), None), span);
    let block_local = ctx.push_temp(dim3_ty.clone(), span);
    push_assign(
        ctx,
        block_local,
        Rvalue::Aggregate(
            AggregateKind::Struct(dim3_ty),
            vec![
                int_constant(i64::from(block_size[0]), span),
                int_constant(i64::from(block_size[1]), span),
                int_constant(i64::from(block_size[2]), span),
            ],
        ),
        span,
    );
    block_local
}

/// Assembles GpuLaunch terminator with grid, block, arguments, and bounds.
fn assemble_gpu_launch_terminator(
    ctx: &mut LoweringContext,
    params: GpuLaunchTerminatorParams,
    span: Span,
) -> Result<(), LoweringError> {
    let (buffer_captures, scalar_captures): (Vec<_>, Vec<_>) =
        params.captures.iter().partition(|c| !c.is_scalar);

    let kernel_op = Operand::function(params.kernel, span);

    let buffer_ops: Vec<Operand> = buffer_captures
        .iter()
        .map(|c| Operand::Copy(Place::new(c.outer_local)))
        .collect();
    let mut scalar_ops = params.leading_scalars;
    scalar_ops.extend(
        scalar_captures
            .iter()
            .map(|c| Operand::Copy(Place::new(c.outer_local))),
    );

    let arg_handles: Vec<Option<DeviceHandleId>> = buffer_captures
        .iter()
        .map(|c| ctx.body.local_decls[c.outer_local.0].device_handle)
        .collect();
    let arg_read_only: Vec<bool> = buffer_captures.iter().map(|c| !c.is_written).collect();
    let arg_int_narrow: Vec<bool> = buffer_captures
        .iter()
        .map(|c| needs_wire_conversion(&c.ty))
        .collect();
    let launch_args = GpuLaunchArgs::new(buffer_ops, arg_handles, arg_read_only, arg_int_narrow)
        .map_err(|e| {
            LoweringError::internal(DiagnosticCode::MirGpuLaunchMetadataMismatch, e, span)
        })?;

    let void_ty = Type::new(TypeKind::Void, span);
    let dest_local = ctx.push_temp(void_ty, span);
    let after_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::GpuLaunch {
            kernel: kernel_op,
            grid: Operand::Copy(Place::new(params.grid_local)),
            block: Operand::Copy(Place::new(params.block_local)),
            launch_args,
            scalar_args: scalar_ops,
            uniform_bound_x: params.bounds[0].clone(),
            uniform_bound_y: params.bounds[1].clone(),
            uniform_bound_z: params.bounds[2].clone(),
            uniform_start_x: params.starts[0].clone(),
            uniform_start_y: params.starts[1].clone(),
            uniform_start_z: params.starts[2].clone(),
            literal_grid: None,
            destination: Place::new(dest_local),
            target: Some(after_bb),
        },
        span,
    ));
    ctx.set_current_block(after_bb);
    // The grid and block dimensions are allocations of their own, read by the
    // launch and dead once it returns.
    ctx.emit_temp_drop(params.grid_local, 0, span);
    ctx.emit_temp_drop(params.block_local, 0, span);
    Ok(())
}

/// Emits a GpuLaunch terminator for an N-D forall GPU loop.
/// Detects literal vs runtime mode and emits accordingly.
fn emit_gpu_launch_nd(
    ctx: &mut LoweringContext,
    config: &BackendConfig,
    kernel: &ForallKernel,
    span: Span,
) -> Result<(), LoweringError> {
    let axes = kernel.axes.as_slice();
    let block_size = config.block_size(axes.len());

    let runtime = axes.iter().any(|a| a.is_runtime());

    let (grid_local, bounds, starts) = if runtime {
        compute_runtime_grid_and_bounds(ctx, axes, &block_size, span)?
    } else {
        let grid_local = build_literal_grid_dim3(ctx, axes, &block_size, span)?;
        (grid_local, [None, None, None], [None, None, None])
    };

    let block_local = build_block_dim3(ctx, &block_size, span);
    let leading_scalars = if kernel.role.reads_frame_inputs() {
        create_frame_input_zeros(ctx, span)
    } else {
        Vec::new()
    };

    assemble_gpu_launch_terminator(
        ctx,
        GpuLaunchTerminatorParams {
            kernel: kernel.symbol.clone(),
            captures: &kernel.captures.infos,
            leading_scalars,
            grid_local,
            block_local,
            bounds,
            starts,
        },
        span,
    )
}

/// The names `body` writes, through a store, an atomic builtin or an `out`
/// argument (the type checker's record says which arguments are), wherever in
/// the body the write sits.
pub(super) fn collect_written_captures(
    body: &Statement,
    outs: &dyn OutArgumentQuery,
) -> HashSet<String> {
    let mut written = HashSet::new();
    visit_buffer_writes(body, outs, &mut |name, _| {
        written.insert(name.to_string());
    });
    written
}

fn visit_lhs(
    lhs: &crate::ast::expression::LeftHandSideExpression,
    bound: &mut HashSet<String>,
    ctx: &LoweringContext,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) {
    use crate::ast::expression::LeftHandSideExpression;
    match lhs {
        LeftHandSideExpression::Identifier(expr)
        | LeftHandSideExpression::Member(expr)
        | LeftHandSideExpression::Index(expr) => visit_expr(expr, bound, ctx, seen, ordered),
    }
}

fn buffer_has_atomic_element(kind: &TypeKind) -> bool {
    let elem_node = match kind {
        TypeKind::Custom(name, Some(args))
            if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
                && !args.is_empty() =>
        {
            &args[0].node
        }
        TypeKind::Array(elem_expr, _) => &elem_expr.node,
        TypeKind::List(elem_expr) => &elem_expr.node,
        _ => return false,
    };
    matches!(
        elem_node,
        crate::ast::type_arguments::TypeArgKind::Type(elem_ty, _)
            if matches!(&elem_ty.kind, TypeKind::Custom(n, _) if n == crate::ast::types::ATOMIC_TYPE_NAME)
    )
}

pub(super) fn is_gpu_buffer_capture(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(..) | TypeKind::List(..) => true,
        TypeKind::Custom(name, Some(args)) => {
            matches!(
                BuiltinCollectionKind::from_name(name),
                Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List)
            ) && !args.is_empty()
        }
        TypeKind::Custom(name, None) => matches!(
            BuiltinCollectionKind::from_name(name),
            Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List)
        ),
        _ => false,
    }
}

/// A host scalar a kernel may capture: exactly the kinds the GPU wire format
/// gives a capture lane ([`scalar_capture_wire`]).
fn is_gpu_scalar_capture(kind: &TypeKind) -> bool {
    scalar_capture_wire(kind).is_some()
}

pub fn int_literal_to_i64(lit: &IntegerLiteral) -> i64 {
    match lit {
        IntegerLiteral::I8(v) => i64::from(*v),
        IntegerLiteral::I16(v) => i64::from(*v),
        IntegerLiteral::I32(v) => i64::from(*v),
        IntegerLiteral::I64(v) => *v,
        IntegerLiteral::I128(v) => (*v).try_into().unwrap_or(i64::MAX),
        IntegerLiteral::U8(v) => i64::from(*v),
        IntegerLiteral::U16(v) => i64::from(*v),
        IntegerLiteral::U32(v) => i64::from(*v),
        IntegerLiteral::U64(v) => i64::try_from(*v).unwrap_or(i64::MAX),
        IntegerLiteral::U128(v) => (*v).try_into().unwrap_or(i64::MAX),
    }
}

/// The outer bindings `body` reads or writes, in first-use order. Every loop
/// variable in `loop_vars` is bound by the loop itself, so none of them is a
/// capture even where it shadows an outer binding of the same name; nor is a
/// `const`, whose value the kernel holds itself.
pub fn collect_outer_captures(
    body: &Statement,
    loop_vars: &[VariableDeclaration],
    ctx: &LoweringContext,
) -> Vec<String> {
    let mut bound: HashSet<String> = loop_vars.iter().map(|d| d.name.clone()).collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut ordered: Vec<String> = Vec::new();

    visit_stmt(body, &mut bound, ctx, &mut seen, &mut ordered);
    ordered
}

fn visit_stmt(
    stmt: &Statement,
    bound: &mut HashSet<String>,
    ctx: &LoweringContext,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) {
    match &stmt.node {
        StatementKind::Block(stmts) => {
            let scope_snapshot = bound.clone();
            for s in stmts {
                visit_stmt(s, bound, ctx, seen, ordered);
            }
            *bound = scope_snapshot;
        }
        StatementKind::Expression(expr) => visit_expr(expr, bound, ctx, seen, ordered),
        StatementKind::Variable(decls, _) => {
            for d in decls {
                if let Some(init) = &d.initializer {
                    visit_expr(init, bound, ctx, seen, ordered);
                }
                bound.insert(d.name.clone());
            }
        }
        StatementKind::Return(Some(e)) => visit_expr(e, bound, ctx, seen, ordered),
        StatementKind::Return(None) => {}
        StatementKind::If(cond, then_branch, else_branch, _) => {
            visit_expr(cond, bound, ctx, seen, ordered);
            visit_stmt(then_branch, bound, ctx, seen, ordered);
            if let Some(eb) = else_branch {
                visit_stmt(eb, bound, ctx, seen, ordered);
            }
        }
        StatementKind::While(cond, body, _) => {
            visit_expr(cond, bound, ctx, seen, ordered);
            visit_stmt(body, bound, ctx, seen, ordered);
        }
        StatementKind::For(inner_decls, iter, body)
        | StatementKind::GpuFrame(inner_decls, iter, body) => {
            visit_expr(iter, bound, ctx, seen, ordered);
            let scope_snapshot = bound.clone();
            for d in inner_decls {
                bound.insert(d.name.clone());
            }
            visit_stmt(body, bound, ctx, seen, ordered);
            *bound = scope_snapshot;
        }
        StatementKind::Forall {
            vars,
            iterable,
            body,
            ..
        } => {
            visit_expr(iterable, bound, ctx, seen, ordered);
            let scope_snapshot = bound.clone();
            for d in vars {
                bound.insert(d.name.clone());
            }
            visit_stmt(body, bound, ctx, seen, ordered);
            *bound = scope_snapshot;
        }
        StatementKind::GpuFrameBlock(block) => {
            visit_stmt(block, bound, ctx, seen, ordered);
        }
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Use(_, _)
        | StatementKind::Type(_, _)
        | StatementKind::FunctionDeclaration(_)
        | StatementKind::Enum(_, _, _, _, _, _)
        | StatementKind::Struct(_, _, _, _, _, _)
        | StatementKind::Class(_)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => {}
    }
}

fn visit_expr(
    expr: &Expression,
    bound: &mut HashSet<String>,
    ctx: &LoweringContext,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) {
    match &expr.node {
        ExpressionKind::Identifier(name, _) if !bound.contains(name) => {
            capture_identifier(ctx, name, expr, seen, ordered)
        }
        ExpressionKind::Identifier(..) => {}
        ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) => {
            visit_expr(lhs, bound, ctx, seen, ordered);
            visit_expr(rhs, bound, ctx, seen, ordered);
        }
        ExpressionKind::Unary(_, inner) | ExpressionKind::Guard(_, inner) => {
            visit_expr(inner, bound, ctx, seen, ordered)
        }
        ExpressionKind::Call(callee, args) => {
            visit_expr(callee, bound, ctx, seen, ordered);
            for a in args {
                visit_expr(a, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::Index(obj, idx) => {
            visit_expr(obj, bound, ctx, seen, ordered);
            visit_expr(idx, bound, ctx, seen, ordered);
        }
        ExpressionKind::Member(..) => visit_member(expr, bound, ctx, seen, ordered),
        ExpressionKind::Assignment(lhs, _, rhs) => {
            visit_lhs(lhs, bound, ctx, seen, ordered);
            visit_expr(rhs, bound, ctx, seen, ordered);
        }
        ExpressionKind::Conditional(then_e, cond, else_opt, _) => {
            visit_expr(then_e, bound, ctx, seen, ordered);
            visit_expr(cond, bound, ctx, seen, ordered);
            if let Some(else_e) = else_opt {
                visit_expr(else_e, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::Range(start, end, _) => {
            visit_expr(start, bound, ctx, seen, ordered);
            if let Some(end) = end {
                visit_expr(end, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::Array(elems, _)
        | ExpressionKind::List(elems)
        | ExpressionKind::Tuple(elems)
        | ExpressionKind::Set(elems)
        | ExpressionKind::FormattedString(elems, _) => {
            for e in elems {
                visit_expr(e, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::Map(entries) => {
            for (k, v) in entries {
                visit_expr(k, bound, ctx, seen, ordered);
                visit_expr(v, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::Match(scrutinee, branches) => {
            visit_expr(scrutinee, bound, ctx, seen, ordered);
            for b in branches {
                if let Some(guard) = &b.guard {
                    visit_expr(guard, bound, ctx, seen, ordered);
                }
                visit_stmt(&b.body, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::EnumValue(name_expr, args) => {
            visit_expr(name_expr, bound, ctx, seen, ordered);
            for a in args {
                visit_expr(a, bound, ctx, seen, ordered);
            }
        }
        ExpressionKind::NamedArgument(_, inner) => visit_expr(inner, bound, ctx, seen, ordered),
        ExpressionKind::Block(stmts, final_expr) => {
            let snap = bound.clone();
            for s in stmts {
                visit_stmt(s, bound, ctx, seen, ordered);
            }
            visit_expr(final_expr, bound, ctx, seen, ordered);
            *bound = snap;
        }
        ExpressionKind::Cast(value_expr, target_type_expr) => {
            visit_expr(value_expr, bound, ctx, seen, ordered);
            visit_expr(target_type_expr, bound, ctx, seen, ordered);
        }
        ExpressionKind::Literal(_)
        | ExpressionKind::Super
        | ExpressionKind::Type(_, _)
        | ExpressionKind::GenericType(_, _, _)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::StructMember(_, _)
        | ExpressionKind::Lambda(_) => {}
    }
}

/// Collects the outer binding `name`, written `expr`, the kernel reads: each
/// field binding of a gpu-resident struct it reads whole, which it hands to
/// a function as all of its fields, or else the binding itself when it is a
/// captured value.
fn capture_identifier(
    ctx: &LoweringContext,
    name: &str,
    expr: &Expression,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) {
    if let Some(fields) = super::field_groups::group_field_bindings(ctx, name, expr) {
        for field in fields {
            if seen.insert(field.clone()) {
                ordered.push(field);
            }
        }
    } else if ctx.type_checker.kernel_constant(expr.id).is_none()
        && !seen.contains(name)
        && is_captured_value(ctx, name)
    {
        seen.insert(name.to_string());
        ordered.push(name.to_string());
    }
}

/// Collects the outer bindings the member access `member` reads: the field
/// binding it names, or else those its object and property read.
fn visit_member(
    member: &Expression,
    bound: &mut HashSet<String>,
    ctx: &LoweringContext,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) {
    let ExpressionKind::Member(obj, prop) = &member.node else {
        return;
    };
    match captured_field_binding(member, bound, ctx) {
        Some(name) => {
            if seen.insert(name.clone()) {
                ordered.push(name);
            }
        }
        None => {
            visit_expr(obj, bound, ctx, seen, ordered);
            visit_expr(prop, bound, ctx, seen, ordered);
        }
    }
}

/// The name of the field binding `member` names (`bloom.spots`), when its
/// root is an outer binding of the enclosing body: the kernel captures the
/// field, as it captures a loose binding of the field's type.
fn captured_field_binding(
    member: &Expression,
    bound: &HashSet<String>,
    ctx: &LoweringContext,
) -> Option<String> {
    let (root, field) = member_names(member)?;
    if bound.contains(root) {
        return None;
    }
    super::field_groups::field_binding_local(ctx, member)?;
    Some(field_binding_name(root, field))
}

#[derive(Debug, Clone)]
pub struct CaptureInfo {
    pub name: String,
    pub ty: Type,
    pub outer_local: Local,
    pub is_scalar: bool,
    /// Whether the buffer must bind `read_write` in WGSL. Forced true for
    /// atomic-element buffers, which cannot be declared read-only.
    pub is_written: bool,
    /// Whether the kernel actually writes the buffer. Unlike `is_written` this
    /// is the kernel's real data flow, so a buffer that is only atomically read
    /// reports false here while still binding `read_write`.
    pub writes_buffer: bool,
}

/// Whether `name` names a value of the enclosing body a kernel captures: a
/// binding, or the element slot a loop writing through its binding is at,
/// holding anything but a function.
fn is_captured_value(ctx: &LoweringContext, name: &str) -> bool {
    let ty = match ctx.resolve_name(name) {
        Some(NameBinding::Local(local)) => &ctx.body.local_decls[local.0].ty,
        Some(NameBinding::ElementSlot(slot)) => slot.ty(),
        None => return false,
    };
    !matches!(ty.kind, TypeKind::Function(_))
}

/// The local holding the value the capture `name` hands the kernel, with its
/// type. The binding of a loop writing its elements has no local: the kernel
/// is handed the element's value as the launch finds it, held in a local of
/// its own, as any binding's value is, and only when it is a scalar.
fn capture_source(
    ctx: &mut LoweringContext,
    name: &str,
    span: Span,
) -> Result<(Local, Type), LoweringError> {
    match ctx.resolve_name(name) {
        Some(NameBinding::Local(local)) => Ok((*local, ctx.body.local_decls[local.0].ty.clone())),
        Some(NameBinding::ElementSlot(slot)) if is_gpu_scalar_capture(&slot.ty().kind) => {
            let slot = slot.clone();
            Ok((slot.hold_value(ctx, span), slot.ty().clone()))
        }
        Some(NameBinding::ElementSlot(slot)) => Err(LoweringError::unsupported_expression(
            format!(
                "forall: the kernel names '{name}', an element of type {} of a collection a \
                 loop writes through; a kernel captures such an element only when it is a \
                 scalar",
                type_text(&slot.ty().kind)
            ),
            span,
        )),
        None => Err(LoweringError::unsupported_expression(
            format!("forall: captured variable '{name}' is not visible at the loop site"),
            span,
        )),
    }
}

/// Refuses `name`, a capture of type `ty` that is neither a scalar nor a
/// tuple, unless the kernel can bind it as a buffer. A value of any other kind
/// has no device form; it is refused rather than dropped from the captures
/// while the kernel body still reads it. The type checker refuses such a
/// capture written in a `gpu forall`; one reaches here when an instantiation
/// of a generic body gives the capture its type, and is refused under the
/// same code and in the same words.
fn ensure_gpu_buffer_capture(name: &str, ty: &Type, span: Span) -> Result<(), LoweringError> {
    if !is_gpu_buffer_capture(&ty.kind) {
        return Err(LoweringError::coded(
            DiagnosticCode::TarGpuParallelConstruct,
            unsupported_capture_message(name, ty),
            span,
            None,
        ));
    }
    Ok(())
}

/// A gpu-resident temp holding a copy of the host buffer `local` of type
/// `ty`, for a launch to read: a host value a kernel reads crosses residencies
/// by copy, as `gpu let t = host` does. The temp opens an activation of a
/// handle of its own, so the launch uploads the copy into a device buffer of
/// its own and reads nothing back into the host value; the buffer is released
/// after the temp's last use, the launch, and the temp at its scope's end.
fn hold_for_upload(ctx: &mut LoweringContext, local: Local, ty: &Type, span: Span) -> Local {
    let held = ctx.push_temp(ty.clone(), span);
    ctx.push_statement(MirStatement {
        kind: MirStatementKind::StorageLive(Place::new(held)),
        span,
    });
    ctx.register_scope_temp(held);
    ctx.body.local_decls[held.0].residency = BindingResidency::Gpu;
    let handle = ctx.fresh_device_handle();
    ctx.body.local_decls[held.0].device_handle = Some(handle);
    super::variable::emit_gpu_activation(ctx, handle, span);
    push_assign(
        ctx,
        held,
        Rvalue::Use(Operand::Copy(Place::new(local))),
        span,
    );
    held
}

/// The captures of a kernel whose launch passes no tuple: a tuple the body
/// reads is refused, as a value of no device kind is.
pub(super) fn collect_untupled_captures(
    ctx: &mut LoweringContext,
    body: &Statement,
    loop_vars: &[VariableDeclaration],
    span: Span,
) -> Result<KernelCaptures, LoweringError> {
    let captures = collect_kernel_captures(ctx, body, loop_vars, span)?;
    match captures.tuples.first() {
        Some(tuple) => Err(LoweringError::unsupported_expression(
            format!(
                "forall: capture '{}' of type {} is neither a buffer nor a scalar",
                tuple.name,
                type_text(&tuple.ty.kind)
            ),
            span,
        )),
        None => Ok(captures),
    }
}

/// What a `forall` kernel captures: the captures its launch passes, the
/// tuples the kernel reads through their elements, and the locals of the
/// launching body holding those elements, which end after the launch.
#[derive(Default)]
pub(super) struct KernelCaptures {
    infos: Vec<CaptureInfo>,
    tuples: Vec<TupleCapture>,
    held: Vec<Local>,
}

/// Every outer binding `body` reads or writes, classified as the kernel
/// receives it.
fn collect_kernel_captures(
    ctx: &mut LoweringContext,
    body: &Statement,
    loop_vars: &[VariableDeclaration],
    span: Span,
) -> Result<KernelCaptures, LoweringError> {
    let capture_names = collect_outer_captures(body, loop_vars, ctx);
    let written = collect_written_captures(body, &LoweredWrites { ctx });
    let mut captures = KernelCaptures::default();
    for name in capture_names {
        let source = capture_source(ctx, &name, span)?;
        let writes_buffer = written.contains(&name);
        add_capture(ctx, &mut captures, (name, source), writes_buffer, span)?;
    }
    Ok(captures)
}

/// Adds the capture `name`, held in `local` of type `ty`: a scalar passed by
/// value, a tuple passed as its elements, or a buffer. `writes_buffer` says
/// whether the kernel writes through `name`, or through the tuple it is an
/// element of.
fn add_capture(
    ctx: &mut LoweringContext,
    captures: &mut KernelCaptures,
    (name, (local, ty)): (String, (Local, Type)),
    writes_buffer: bool,
    span: Span,
) -> Result<(), LoweringError> {
    if is_gpu_scalar_capture(&ty.kind) {
        captures.infos.push(CaptureInfo {
            name,
            ty,
            outer_local: local,
            is_scalar: true,
            is_written: false,
            writes_buffer: false,
        });
        return Ok(());
    }
    if let Some((tuple, elements)) = hold_tuple_elements(ctx, &name, (local, &ty), span) {
        captures.tuples.push(tuple);
        for element in elements {
            captures.held.push(element.local);
            let source = (element.local, element.ty);
            add_capture(ctx, captures, (element.name, source), writes_buffer, span)?;
        }
        return Ok(());
    }
    ensure_gpu_buffer_capture(&name, &ty, span)?;
    let local = match ctx.body.local_decls[local.0].residency {
        BindingResidency::Gpu => local,
        BindingResidency::Host if writes_buffer => {
            return Err(LoweringError::unsupported_expression(
                format!("forall: capture '{name}' is not gpu-resident and the kernel writes it"),
                span,
            ));
        }
        BindingResidency::Host => hold_for_upload(ctx, local, &ty, span),
    };
    // Atomic-element buffers must bind `read_write`: WGSL requires
    // `atomic<u32>` storage to be read_write even when a pass only
    // atomicLoads it, so they are never treated as read-only.
    let is_written = writes_buffer || buffer_has_atomic_element(&ty.kind);
    captures.infos.push(CaptureInfo {
        name,
        ty,
        outer_local: local,
        is_scalar: false,
        is_written,
        writes_buffer,
    });
    Ok(())
}

pub fn read_int_literal(expr: &Expression, span: Span) -> Result<i64, LoweringError> {
    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(lit)) => Ok(int_literal_to_i64(lit)),
        _ => Err(LoweringError::unsupported_expression(
            "forall range bounds must be integer literals or simple variables".to_string(),
            span,
        )),
    }
}

/// Resolve a range-bound expression to its compile-time integer value: a numeric
/// literal, or the integer the type checker folded the bound to where it is
/// written (a `const` from any module, or arithmetic over constants). Returns
/// `None` for a genuinely dynamic bound, which keeps the runtime `_bound`
/// uniform path.
pub fn const_bound_value(ctx: &LoweringContext, expr: &Expression) -> Option<i64> {
    match &expr.node {
        ExpressionKind::Literal(Literal::Integer(lit)) => Some(int_literal_to_i64(lit)),
        _ => (ctx.type_checker.constant_bound(expr.id)).and_then(|value| i64::try_from(value).ok()),
    }
}

/// Replace a const-foldable range bound with its integer-literal form so the
/// fixed-grid fast path treats `0..CONST` exactly like `0..literal` — a named
/// `const` bound then dispatches a real grid instead of falling back to the
/// runtime `_bound` uniform (which collides with the frame `_Inputs` binding).
/// A non-const bound is returned untouched so dynamic bounds still work.
pub fn fold_const_bound(ctx: &LoweringContext, expr: &Expression) -> Expression {
    match const_bound_value(ctx, expr) {
        Some(v) => IdNode::new(
            expr.id,
            ExpressionKind::Literal(Literal::Integer(IntegerLiteral::I64(v))),
            expr.span,
        ),
        None => expr.clone(),
    }
}

/// Fold const-valued bounds inside a `forall` iterable (a single range, or a
/// tuple of ranges for a 2-D/3-D loop) so every axis uses the fixed-grid path
/// when its bounds are compile-time constants.
pub fn fold_iterable_bounds(ctx: &LoweringContext, iterable: &Expression) -> Expression {
    match &iterable.node {
        ExpressionKind::Range(start, Some(end), range_type) => IdNode::new(
            iterable.id,
            ExpressionKind::Range(
                Box::new(fold_const_bound(ctx, start)),
                Some(Box::new(fold_const_bound(ctx, end))),
                range_type.clone(),
            ),
            iterable.span,
        ),
        ExpressionKind::Tuple(ranges) => IdNode::new(
            iterable.id,
            ExpressionKind::Tuple(
                ranges
                    .iter()
                    .map(|r| fold_iterable_bounds(ctx, r))
                    .collect(),
            ),
            iterable.span,
        ),
        _ => iterable.clone(),
    }
}

pub fn bounds_overflow_err(span: Span) -> LoweringError {
    LoweringError::unsupported_expression(
        "forall range bounds would overflow i64".to_string(),
        span,
    )
}

/// The first index past a range ending at the literal `end`: `end` itself, or
/// one past it for `..=`. With a start known only at run time, the length is
/// clamped at run time, so an empty range launches no threads.
fn exclusive_range_end(
    end: i64,
    range_type: &RangeExpressionType,
    span: Span,
) -> Result<i64, LoweringError> {
    match range_type {
        RangeExpressionType::Exclusive => Ok(end),
        RangeExpressionType::Inclusive => {
            end.checked_add(1).ok_or_else(|| bounds_overflow_err(span))
        }
        RangeExpressionType::IterableObject => Err(LoweringError::unsupported_expression(
            "forall: iterable-object ranges are not supported (use 'a..b')".to_string(),
            span,
        )),
    }
}

pub fn compute_range_length(
    start: i64,
    end: i64,
    range_type: RangeExpressionType,
    span: Span,
) -> Result<i64, LoweringError> {
    let raw = match range_type {
        RangeExpressionType::Exclusive => end.checked_sub(start),
        RangeExpressionType::Inclusive => end.checked_sub(start).and_then(|d| d.checked_add(1)),
        RangeExpressionType::IterableObject => {
            return Err(LoweringError::unsupported_expression(
                "forall: iterable-object ranges are not supported (use 'a..b')".to_string(),
                span,
            ));
        }
    };
    let raw = raw.ok_or_else(|| bounds_overflow_err(span))?;
    if raw <= 0 {
        return Err(LoweringError::unsupported_expression(
            "forall: range length must be positive".to_string(),
            span,
        ));
    }
    Ok(raw)
}

pub fn compute_thread_index(ctx: &mut LoweringContext, dim: Dimension, span: Span) -> Local {
    let u32_ty = Type::new(TypeKind::U32, span);
    let i64_ty = Type::new(TypeKind::Int, span);

    let global_idx_u32 = ctx.push_temp(u32_ty.clone(), span);
    push_assign(
        ctx,
        global_idx_u32,
        Rvalue::GpuIntrinsic(GpuIntrinsic::ThreadIdx(dim)),
        span,
    );
    let block_id_u32 = ctx.push_temp(u32_ty.clone(), span);
    push_assign(
        ctx,
        block_id_u32,
        Rvalue::GpuIntrinsic(GpuIntrinsic::BlockIdx(dim)),
        span,
    );
    let block_dim_u32 = ctx.push_temp(u32_ty.clone(), span);
    push_assign(
        ctx,
        block_dim_u32,
        Rvalue::GpuIntrinsic(GpuIntrinsic::BlockDim(dim)),
        span,
    );

    // The thread index is the compiler's own arithmetic, so it wraps: the
    // launch already refuses a grid whose threads a device index cannot number.
    let grid_term_u32 = ctx.push_temp(u32_ty.clone(), span);
    push_assign(
        ctx,
        grid_term_u32,
        Rvalue::MathIntrinsic(
            MathIntrinsic::WrappingMul,
            vec![
                Operand::Copy(Place::new(block_id_u32)),
                Operand::Copy(Place::new(block_dim_u32)),
            ],
        ),
        span,
    );

    let global_idx_i64 = push_int_cast(ctx, global_idx_u32, span);
    let grid_term_i64 = push_int_cast(ctx, grid_term_u32, span);

    let global_idx = ctx.push_temp(i64_ty, span);
    push_assign(
        ctx,
        global_idx,
        Rvalue::MathIntrinsic(
            MathIntrinsic::WrappingAdd,
            vec![
                Operand::Copy(Place::new(global_idx_i64)),
                Operand::Copy(Place::new(grid_term_i64)),
            ],
        ),
        span,
    );

    global_idx
}

/// The x index of a thread in a 1-D loop whose workgroups spill into the y
/// grid axis: `(workgroup_id.y * num_workgroups.x + workgroup_id.x) * block +
/// local_id.x`. The flattened workgroup id stays below `65535²`, inside `u32`;
/// the multiply by the block size is done in `int` so the index does not wrap.
pub fn compute_spilled_thread_index(ctx: &mut LoweringContext, span: Span) -> Local {
    let local_id = push_u32_intrinsic(ctx, GpuIntrinsic::ThreadIdx(Dimension::X), span);
    let column = push_u32_intrinsic(ctx, GpuIntrinsic::BlockIdx(Dimension::X), span);
    let row = push_u32_intrinsic(ctx, GpuIntrinsic::BlockIdx(Dimension::Y), span);
    let columns = push_u32_intrinsic(ctx, GpuIntrinsic::GridDim(Dimension::X), span);
    let block_dim = push_u32_intrinsic(ctx, GpuIntrinsic::BlockDim(Dimension::X), span);

    // Each result takes its left operand's type. The index is the compiler's
    // own arithmetic, so it wraps rather than checks.
    let wrapping = |ctx: &mut LoweringContext, op: MathIntrinsic, lhs: Local, rhs: Local| {
        let local = ctx.push_temp(ctx.body.local_decls[lhs.0].ty.clone(), span);
        let copy = |operand: Local| Operand::Copy(Place::new(operand));
        push_assign(
            ctx,
            local,
            Rvalue::MathIntrinsic(op, vec![copy(lhs), copy(rhs)]),
            span,
        );
        local
    };
    let row_start = wrapping(ctx, MathIntrinsic::WrappingMul, row, columns);
    let workgroup = wrapping(ctx, MathIntrinsic::WrappingAdd, row_start, column);

    let workgroup_int = push_int_cast(ctx, workgroup, span);
    let block_dim_int = push_int_cast(ctx, block_dim, span);
    let local_id_int = push_int_cast(ctx, local_id, span);
    let first_thread = wrapping(
        ctx,
        MathIntrinsic::WrappingMul,
        workgroup_int,
        block_dim_int,
    );
    wrapping(ctx, MathIntrinsic::WrappingAdd, local_id_int, first_thread)
}

/// Spreads a runtime count of 1-D workgroups over the x and y grid axes so
/// neither exceeds [`MAX_WORKGROUPS_PER_AXIS`]: `rows = (count - 1) / max + 1`
/// and `columns = ceil(count / rows)`. A count that fits one axis keeps one
/// row, and a count of zero yields zero columns.
pub(crate) fn spill_runtime_grid(
    ctx: &mut LoweringContext,
    workgroups: Local,
    span: Span,
) -> (Local, Local) {
    let i64_ty = Type::new(TypeKind::Int, span);
    let int = |value: i64| int_constant(value, span);
    let binary = |ctx: &mut LoweringContext, op: BinOp, lhs: Operand, rhs: Operand| {
        let local = ctx.push_temp(i64_ty.clone(), span);
        push_assign(
            ctx,
            local,
            Rvalue::BinaryOp(op, Box::new(lhs), Box::new(rhs)),
            span,
        );
        Operand::Copy(Place::new(local))
    };
    let copy = |local: Local| Operand::Copy(Place::new(local));

    let last = binary(ctx, BinOp::Sub, copy(workgroups), int(1));
    let full_rows = binary(
        ctx,
        BinOp::Div,
        last,
        int(i64::from(MAX_WORKGROUPS_PER_AXIS)),
    );
    let rows = binary(ctx, BinOp::Add, full_rows, int(1));
    let row_slack = binary(ctx, BinOp::Sub, rows.clone(), int(1));
    let padded = binary(ctx, BinOp::Add, copy(workgroups), row_slack);
    let columns = binary(ctx, BinOp::Div, padded, rows.clone());
    (
        operand_to_local(ctx, &columns, span),
        operand_to_local(ctx, &rows, span),
    )
}

/// A fresh `u32` local holding `intrinsic`.
fn push_u32_intrinsic(ctx: &mut LoweringContext, intrinsic: GpuIntrinsic, span: Span) -> Local {
    let local = ctx.push_temp(Type::new(TypeKind::U32, span), span);
    push_assign(ctx, local, Rvalue::GpuIntrinsic(intrinsic), span);
    local
}

/// A fresh `int` local holding `value`, a `u32` term of the thread index,
/// widened, and marked so ([`LocalDecl::is_thread_index_widening`]). The
/// widening is the compiler's own and is not checked as a program's cast is:
/// a 1-D loop numbers fewer than `2^31` threads, and a per-axis term of a 2-D
/// or 3-D loop, bounded by the device's workgroups per axis times the block
/// size, that wraps negative is turned away by the guard of its start.
///
/// [`LocalDecl::is_thread_index_widening`]: crate::mir::LocalDecl::is_thread_index_widening
fn push_int_cast(ctx: &mut LoweringContext, value: Local, span: Span) -> Local {
    let i64_ty = Type::new(TypeKind::Int, span);
    let local = ctx.push_temp(i64_ty.clone(), span);
    ctx.body.local_decls[local.0].is_thread_index_widening = true;
    push_assign(
        ctx,
        local,
        Rvalue::Cast(Box::new(Operand::Copy(Place::new(value))), i64_ty),
        span,
    );
    local
}

pub fn materialize_operand_to_local(ctx: &mut LoweringContext, op: Operand, span: Span) -> Operand {
    match &op {
        Operand::Copy(Place { local, projection }) | Operand::Move(Place { local, projection })
            if projection.is_empty() =>
        {
            op
        }
        _ => {
            let i64_ty = Type::new(TypeKind::Int, span);
            let local = ctx.push_temp(i64_ty, span);
            push_assign(ctx, local, Rvalue::Use(op), span);
            Operand::Copy(Place::new(local))
        }
    }
}

pub fn push_assign(ctx: &mut LoweringContext, local: Local, rvalue: Rvalue, span: Span) {
    ctx.push_statement(MirStatement {
        kind: MirStatementKind::Assign(Place::new(local), rvalue),
        span,
    });
}

pub fn literal_grid_dim(extent: i64, block_size: u32) -> u32 {
    let block = i64::from(block_size);
    let count = extent / block + i64::from(extent % block != 0);
    count.min(u32::MAX as i64) as u32
}

pub fn literal_grid_x(length: i64, block_size: u32) -> u32 {
    literal_grid_dim(length, block_size)
}

pub fn int_constant(value: i64, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: Literal::Integer(IntegerLiteral::I64(value)),
    }))
}

/// Whether the host must convert each element of the buffer `ty` between its
/// host width and its device width on upload and readback, as the GPU wire
/// format ([`buffer_conversion`]) decides.
pub fn needs_wire_conversion(ty: &Type) -> bool {
    !buffer_conversion(&ty.kind).is_identity()
}

pub fn compute_grid_size(
    ctx: &mut LoweringContext,
    clamped_length: Local,
    block_size: u32,
    span: Span,
) -> Local {
    let i64_ty = Type::new(TypeKind::Int, span);
    let block_size_i64 = i64::from(block_size);

    let grid_div_local = ctx.push_temp(i64_ty.clone(), span);
    push_assign(
        ctx,
        grid_div_local,
        Rvalue::BinaryOp(
            BinOp::Div,
            Box::new(Operand::Copy(Place::new(clamped_length))),
            Box::new(int_constant(block_size_i64, span)),
        ),
        span,
    );
    let grid_rem_local = ctx.push_temp(i64_ty.clone(), span);
    push_assign(
        ctx,
        grid_rem_local,
        Rvalue::BinaryOp(
            BinOp::Rem,
            Box::new(Operand::Copy(Place::new(clamped_length))),
            Box::new(int_constant(block_size_i64, span)),
        ),
        span,
    );
    let has_remainder_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    push_assign(
        ctx,
        has_remainder_local,
        Rvalue::BinaryOp(
            BinOp::Ne,
            Box::new(Operand::Copy(Place::new(grid_rem_local))),
            Box::new(int_constant(0, span)),
        ),
        span,
    );
    let has_remainder_i64_local = ctx.push_temp(i64_ty.clone(), span);
    push_assign(
        ctx,
        has_remainder_i64_local,
        Rvalue::Cast(
            Box::new(Operand::Copy(Place::new(has_remainder_local))),
            i64_ty.clone(),
        ),
        span,
    );
    let final_grid_local = ctx.push_temp(i64_ty, span);
    push_assign(
        ctx,
        final_grid_local,
        Rvalue::BinaryOp(
            BinOp::Add,
            Box::new(Operand::Copy(Place::new(grid_div_local))),
            Box::new(Operand::Copy(Place::new(has_remainder_i64_local))),
        ),
        span,
    );
    final_grid_local
}

pub fn compute_clamped_length(
    ctx: &mut LoweringContext,
    end_op: Operand,
    start_op: Operand,
    span: Span,
) -> Local {
    let i64_ty = Type::new(TypeKind::Int, span);

    // The distance wraps rather than traps: for an empty range it may not fit
    // an `int` (`1000..-i64::MAX`), and the in-range flag below zeroes it then.
    let length_local = ctx.push_temp(i64_ty.clone(), span);
    push_assign(
        ctx,
        length_local,
        Rvalue::MathIntrinsic(
            MathIntrinsic::WrappingSub,
            vec![end_op.clone(), start_op.clone()],
        ),
        span,
    );

    let is_in_range_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    push_assign(
        ctx,
        is_in_range_local,
        Rvalue::BinaryOp(BinOp::Gt, Box::new(end_op), Box::new(start_op)),
        span,
    );

    let is_in_range_i64_local = ctx.push_temp(i64_ty.clone(), span);
    push_assign(
        ctx,
        is_in_range_i64_local,
        Rvalue::Cast(
            Box::new(Operand::Copy(Place::new(is_in_range_local))),
            i64_ty.clone(),
        ),
        span,
    );

    let clamped_local = ctx.push_temp(i64_ty, span);
    push_assign(
        ctx,
        clamped_local,
        Rvalue::BinaryOp(
            BinOp::Mul,
            Box::new(Operand::Copy(Place::new(length_local))),
            Box::new(Operand::Copy(Place::new(is_in_range_i64_local))),
        ),
        span,
    );
    clamped_local
}
