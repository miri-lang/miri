// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering for `gpu frame` loops.
//!
//! Each pass of a `gpu frame` is a `forall` the frame driver runs every frame.
//! It is lowered by the `forall` lowering, over the same ranges (one, two or
//! three, bounded by literals, `const`s or run-time values), into a kernel
//! marked `is_frame_step=true` and its `GpuLaunch`. A pass whose body reads
//! `frame` also takes the frame inputs (time, dt, index, mouse_x, mouse_y,
//! mouse_down, drag_dx, drag_dy, wheel, clicked, double_clicked) as uniform
//! parameters ahead of its scalar captures, so they are the leading fields of
//! the WGSL `_Inputs` struct, one 4-byte slot each from offset 0, where the
//! web-gpu driver writes them; member_expr reads them by name.
//!
//! A `swap` of two gpu buffers between the passes is lowered as the call it
//! is, in its place among the launches, and its exchange of the two device
//! buffers is marked as a step of the frame: a web bundle runs the frame's
//! steps and no other host code.

use crate::ast::expression::Expression;
use crate::ast::gpu_frame_passes::{flatten_frame_steps, FrameStep};
use crate::ast::statement::{Statement, StatementKind, VariableDeclaration};
use crate::ast::types::{
    frame_input_param_key, FrameFieldKind, Type, TypeKind, FRAME_INPUT_FIELDS,
};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::backend::BackendConfig;
use crate::mir::residency::EXCHANGE_FN;
use crate::mir::symbol::{GpuKernelKind, Symbol};
use crate::mir::{Operand, Place, Rvalue, StorageClass, Terminator, TerminatorKind};

use super::context::LoweringContext;
use super::forall_gpu::{self, ForallKernel, KernelRole};

/// Lowers a single-pass `gpu frame` loop into a synthesized kernel + `GpuLaunch`.
pub fn lower_gpu_frame(
    ctx: &mut LoweringContext,
    span: &Span,
    stmt_id: usize,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let pass = FramePass {
        decls,
        iterable,
        body,
        span: *span,
    };
    lower_frame_pass(ctx, stmt_id, 0, pass)
}

/// Lowers a `gpu frame` block (multi-pass form) into its ordered steps: each
/// pass a kernel marked as a frame step with frame inputs injected, each
/// exchange of two buffers a call between the launches around it.
pub fn lower_gpu_frame_block(
    ctx: &mut LoweringContext,
    span: &Span,
    _stmt_id: usize,
    block: &Statement,
) -> Result<(), LoweringError> {
    let StatementKind::Block(stmts) = &block.node else {
        return Err(LoweringError::unsupported_expression(
            "gpu frame block body must be a block statement".to_string(),
            *span,
        ));
    };

    // Flatten the block into an ordered list of steps, expanding any
    // `for _ in 0..k` repeat into `k` sequential copies, `k` folded from the
    // bounds the type checker recorded.
    let bound_value = |bound: &Expression| ctx.type_checker.constant_bound(bound.id);
    let steps = flatten_frame_steps(stmts, &bound_value)
        .map_err(|(msg, sp)| LoweringError::unsupported_expression(msg, sp))?;

    let mut pass_idx = 0;
    for step in steps {
        match step {
            FrameStep::Pass(pass_stmt) => {
                lower_frame_pass_statement(ctx, pass_stmt, pass_idx)?;
                pass_idx += 1;
            }
            FrameStep::Exchange(call) => lower_frame_exchange(ctx, call)?,
        }
    }

    if pass_idx == 0 {
        return Err(LoweringError::unsupported_expression(
            "gpu frame block must contain at least one 'gpu forall' pass".to_string(),
            *span,
        ));
    }
    Ok(())
}

/// Lowers the `forall` statement `pass_stmt` as the frame's pass `pass_idx`.
fn lower_frame_pass_statement(
    ctx: &mut LoweringContext,
    pass_stmt: &Statement,
    pass_idx: usize,
) -> Result<(), LoweringError> {
    let StatementKind::Forall {
        vars,
        iterable,
        body,
        ..
    } = &pass_stmt.node
    else {
        return Ok(());
    };
    let pass = FramePass {
        decls: vars,
        iterable,
        body,
        span: pass_stmt.span,
    };
    lower_frame_pass(ctx, pass_stmt.id, pass_idx, pass)
}

/// Lowers `call`, the exchange of two device buffers between two passes, as
/// the call it is, and marks the exchange of the device buffers it ends in as
/// a step of the frame.
fn lower_frame_exchange(ctx: &mut LoweringContext, call: &Statement) -> Result<(), LoweringError> {
    let (open, fresh) = (ctx.current_block.0, ctx.body.basic_blocks.len());
    super::lower_statement(ctx, call)?;
    for (index, block) in ctx.body.basic_blocks.iter_mut().enumerate() {
        if index != open && index < fresh {
            continue;
        }
        if let Some(Terminator {
            kind: TerminatorKind::Call { func, flags, .. },
            ..
        }) = &mut block.terminator
        {
            flags.frame_step |= func.called_runtime_name() == Some(EXCHANGE_FN);
        }
    }
    Ok(())
}

/// One pass of a `gpu frame`: the `forall` binding `decls` over `iterable`,
/// running `body`, written at `span`.
struct FramePass<'a> {
    decls: &'a [VariableDeclaration],
    iterable: &'a Expression,
    body: &'a Statement,
    span: Span,
}

/// Lowers `pass` as the `forall` it is, into a kernel marked as a frame step
/// and its launch. The kernel is named by the frame statement `frame_stmt_id`
/// and the pass's position `pass_idx`, so the passes of one frame stay
/// distinct in the runtime's kernel cache. A frame pass captures no tuple.
fn lower_frame_pass(
    ctx: &mut LoweringContext,
    frame_stmt_id: usize,
    pass_idx: usize,
    pass: FramePass,
) -> Result<(), LoweringError> {
    let axes = forall_gpu::forall_axes(ctx, pass.decls, pass.iterable, pass.span)?;
    let captures = forall_gpu::collect_untupled_captures(ctx, pass.body, pass.decls, pass.span)?;
    let kernel = ForallKernel {
        symbol: Symbol::gpu_kernel(
            GpuKernelKind::FramePass { pass: pass_idx },
            ctx.kernel_index(frame_stmt_id),
        ),
        role: KernelRole::FramePass {
            reads_frame_inputs: detect_frame_usage(pass.body),
        },
        axes,
        captures,
    };
    forall_gpu::lower_forall_kernel(ctx, &BackendConfig::WEB_GPU, kernel, pass.body, pass.span)
}

/// The kernel parameter type of a frame input of `kind`.
fn frame_input_type(kind: FrameFieldKind, span: Span) -> Type {
    let kind = match kind {
        FrameFieldKind::F32 => TypeKind::F32,
        FrameFieldKind::Int => TypeKind::Int,
        FrameFieldKind::Bool => TypeKind::Boolean,
    };
    Type::new(kind, span)
}

/// Pushes the frame-input parameters of a frame pass that reads `frame`: one
/// uniform per field of [`FRAME_INPUT_FIELDS`], in field order, each bound
/// under its reserved key so no user variable shadows it.
pub(super) fn push_frame_input_params(ctx: &mut LoweringContext, span: Span) {
    for (idx, field) in FRAME_INPUT_FIELDS.iter().enumerate() {
        let local = ctx.push_param(format!("f{idx}"), frame_input_type(field.kind, span), span);
        ctx.body.local_decls[local.0].storage_class = StorageClass::UniformBuffer;
        ctx.bind_local_name(frame_input_param_key(idx), local);
    }
}

/// The values a host launch passes for the frame inputs, in field order: zero
/// for each, as no frame driver runs on the host.
pub(super) fn create_frame_input_zeros(ctx: &mut LoweringContext, span: Span) -> Vec<Operand> {
    FRAME_INPUT_FIELDS
        .iter()
        .map(|field| create_zero_local(ctx, frame_input_type(field.kind, span), span))
        .collect()
}

fn create_zero_local(ctx: &mut LoweringContext, ty: Type, span: Span) -> Operand {
    let zero = if matches!(ty.kind, TypeKind::F32) {
        Operand::Constant(Box::new(crate::mir::Constant {
            span,
            ty: ty.clone(),
            literal: crate::ast::literal::Literal::Float(crate::ast::literal::FloatLiteral::F32(
                0.0_f32.to_bits(),
            )),
        }))
    } else if matches!(ty.kind, TypeKind::Boolean) {
        Operand::Constant(Box::new(crate::mir::Constant {
            span,
            ty: ty.clone(),
            literal: crate::ast::literal::Literal::Integer(
                crate::ast::literal::IntegerLiteral::U32(0),
            ),
        }))
    } else {
        Operand::Constant(Box::new(crate::mir::Constant {
            span,
            ty: ty.clone(),
            literal: crate::ast::literal::Literal::Integer(
                crate::ast::literal::IntegerLiteral::I32(0),
            ),
        }))
    };
    let temp = ctx.push_temp(ty, span);
    forall_gpu::push_assign(ctx, temp, Rvalue::Use(zero), span);
    Operand::Copy(Place::new(temp))
}

/// Number of frame-input uniform parameters a kernel carries, derived
/// from the single source of truth [`FRAME_INPUT_FIELDS`] so adding a field
/// keeps the parameter count and the field-registration loop in lockstep.
pub(super) fn frame_uniform_param_count(uses_frame: bool) -> usize {
    if uses_frame {
        FRAME_INPUT_FIELDS.len()
    } else {
        0
    }
}

fn detect_frame_usage(stmt: &Statement) -> bool {
    match &stmt.node {
        StatementKind::Block(stmts) => stmts.iter().any(detect_frame_usage),
        StatementKind::Expression(expr) => detect_frame_usage_expr(expr),
        StatementKind::If(cond, then_branch, else_branch, _) => {
            detect_frame_usage_expr(cond)
                || detect_frame_usage(then_branch)
                || else_branch.as_ref().is_some_and(|b| detect_frame_usage(b))
        }
        StatementKind::While(cond, body, _) => {
            detect_frame_usage_expr(cond) || detect_frame_usage(body)
        }
        StatementKind::For(_, iterable, body) => {
            detect_frame_usage_expr(iterable) || detect_frame_usage(body)
        }
        StatementKind::Forall { iterable, body, .. } => {
            detect_frame_usage_expr(iterable) || detect_frame_usage(body)
        }
        StatementKind::GpuFrame(_, iterable, body) => {
            detect_frame_usage_expr(iterable) || detect_frame_usage(body)
        }
        StatementKind::GpuFrameBlock(body) => detect_frame_usage(body),
        StatementKind::Variable(decls, _) => decls.iter().any(|d| {
            d.initializer
                .as_ref()
                .is_some_and(|e| detect_frame_usage_expr(e))
        }),
        StatementKind::Return(expr) => expr.as_ref().is_some_and(|e| detect_frame_usage_expr(e)),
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
        | StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
    }
}

fn detect_frame_usage_expr(expr: &Expression) -> bool {
    use crate::ast::expression::ExpressionKind;
    match &expr.node {
        ExpressionKind::Member(obj, prop) => {
            if let ExpressionKind::Identifier(name, _) = &obj.node {
                if name == "frame" {
                    return true;
                }
            }
            detect_frame_usage_expr(obj) || detect_frame_usage_expr(prop)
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
        | ExpressionKind::Tuple(_) => false,
        ExpressionKind::Match(scrutinee, branches) => {
            detect_frame_usage_expr(scrutinee) || branches.iter().any(detect_frame_usage_branch)
        }
        ExpressionKind::Block(stmts, value) => {
            stmts.iter().any(detect_frame_usage) || detect_frame_usage_expr(value)
        }
        ExpressionKind::Index(base, idx) => {
            detect_frame_usage_expr(base) || detect_frame_usage_expr(idx)
        }
        ExpressionKind::Binary(left, _, right) => {
            detect_frame_usage_expr(left) || detect_frame_usage_expr(right)
        }
        ExpressionKind::Logical(left, _, right) => {
            detect_frame_usage_expr(left) || detect_frame_usage_expr(right)
        }
        ExpressionKind::Unary(_, arg) => detect_frame_usage_expr(arg),
        ExpressionKind::Assignment(lhs, _, rhs) => {
            use crate::ast::expression::LeftHandSideExpression;
            let lhs_frame = match &**lhs {
                LeftHandSideExpression::Identifier(e)
                | LeftHandSideExpression::Member(e)
                | LeftHandSideExpression::Index(e) => detect_frame_usage_expr(e),
            };
            lhs_frame || detect_frame_usage_expr(rhs)
        }
        ExpressionKind::Call(func, args) => {
            detect_frame_usage_expr(func) || args.iter().any(detect_frame_usage_expr)
        }
        ExpressionKind::Conditional(then_expr, cond, else_expr, _) => {
            detect_frame_usage_expr(then_expr)
                || detect_frame_usage_expr(cond)
                || else_expr
                    .as_ref()
                    .is_some_and(|e| detect_frame_usage_expr(e))
        }
        ExpressionKind::Range(start, end, _) => {
            detect_frame_usage_expr(start)
                || end.as_ref().is_some_and(|e| detect_frame_usage_expr(e))
        }
        // Expressions that wrap a subexpression which can reference `frame`:
        // recurse so a `frame.*` read nested inside them still injects the frame
        // inputs (e.g. `(frame.time * 2.0) as f32`, `f"{frame.dt}"`).
        ExpressionKind::Cast(value, _ty) => detect_frame_usage_expr(value),
        ExpressionKind::Guard(_, arg) => detect_frame_usage_expr(arg),
        ExpressionKind::FormattedString(parts, _) => parts.iter().any(detect_frame_usage_expr),
        ExpressionKind::NamedArgument(_, arg) => detect_frame_usage_expr(arg),
        ExpressionKind::Lambda(_)
        | ExpressionKind::TypeDeclaration(_, _, _, _)
        | ExpressionKind::ImportPath(_, _)
        | ExpressionKind::EnumValue(_, _) => false,
    }
}

/// Whether a `match` branch reads `frame` in its guard or its body.
fn detect_frame_usage_branch(branch: &crate::ast::pattern::MatchBranch) -> bool {
    let guard_reads_frame = branch
        .guard
        .as_ref()
        .is_some_and(|guard| detect_frame_usage_expr(guard));
    guard_reads_frame || detect_frame_usage(&branch.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::expression::ExpressionKind;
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
    fn frame_uniform_param_count_tracks_field_list() {
        assert_eq!(frame_uniform_param_count(true), FRAME_INPUT_FIELDS.len());
        assert_eq!(frame_uniform_param_count(false), 0);
    }
}
