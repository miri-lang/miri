// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering for `forall` loops that target CPU (sequential execution).
//!
//! Lowers a CPU-bound `forall` statement to nested sequential `for` loops.
//! Since iterations are independent by definition of `forall`, sequential
//! execution is a correct (if non-parallel) implementation.
//!
//! Each range runs upward and holds no negative index; bounds computed at run
//! time are checked before the first pass, and a range breaking either rule
//! stops the program.
//!
//! The ranges describe one index space, as a device launch's grid does, so
//! every bound is evaluated once, left to right, before any loop variable is
//! bound and before the first pass: an inner range is never asked again while
//! an outer one steps, and a name in a bound means the binding outside the loop.

use std::rc::Rc;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, VariableDeclaration};
use crate::ast::types::{Type, TypeKind};
use crate::ast::RangeExpressionType;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::body::BindingResidency;
use crate::mir::{
    Discriminant, Local, Operand, Place, Rvalue, Statement as MirStatement,
    StatementKind as MirStatementKind, Terminator, TerminatorKind,
};

use super::context::{LoweringContext, NameBinding};
use super::field_groups::LoweredWrites;
use super::forall_gpu::{
    collect_outer_captures, collect_written_captures, is_gpu_buffer_capture, push_assign,
};
use super::integer_ranges::{
    forall_bound, refuse_invalid_forall_range, ForallBounds, RangeAdvance,
};
use super::loops::{lower_pass_body, range_end_once};

/// Lowers a CPU-bound `forall` loop to nested sequential `for` loops.
///
/// Dispatches on the number of loop variables to the appropriate 1D/2D/3D
/// lowering function. Each builds nested sequential loops with headers,
/// bodies, increments, and exit blocks following the pattern of regular
/// `for` loops in `lower_for`.
pub fn lower_forall_cpu(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    match decls.len() {
        1 => lower_forall_cpu_1d(ctx, span, decls, iterable, body),
        2 => lower_forall_cpu_2d(ctx, span, decls, iterable, body),
        3 => lower_forall_cpu_3d(ctx, span, decls, iterable, body),
        _ => Err(LoweringError::unsupported_expression(
            format!(
                "forall: expected 1, 2, or 3 loop variables, got {}",
                decls.len()
            ),
            *span,
        )),
    }
}

fn lower_forall_cpu_1d(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let ExpressionKind::Range(start, Some(end), range_type) = &iterable.node else {
        return Err(LoweringError::unsupported_expression(
            "forall: iterable must be a bounded numeric range like '0..n'".to_string(),
            *span,
        ));
    };

    ctx.push_scope();

    let bounds0 = axis_bounds_once(ctx, (start, end, range_type), span)?;
    let loop0 = build_sequential_loop_dimension(ctx, span, &decls[0], &bounds0, range_type)?;

    lower_pass(ctx, span, &loop0, body)?;

    ctx.set_current_block(loop0.exit_bb);
    ctx.pop_scope(*span);
    Ok(())
}

fn lower_forall_cpu_2d(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let ExpressionKind::Tuple(ranges) = &iterable.node else {
        return Err(LoweringError::unsupported_expression(
            "2D forall requires two comma-separated ranges".to_string(),
            *span,
        ));
    };

    if ranges.len() != 2 {
        return Err(LoweringError::unsupported_expression(
            "2D forall requires exactly two ranges".to_string(),
            *span,
        ));
    }

    let (start_0, end_0, range_type_0) = extract_range(&ranges[0])?;
    let (start_1, end_1, range_type_1) = extract_range(&ranges[1])?;

    ctx.push_scope();

    let bounds0 = axis_bounds_once(ctx, (start_0, end_0, &range_type_0), span)?;
    let bounds1 = axis_bounds_once(ctx, (start_1, end_1, &range_type_1), span)?;
    let loop0 = build_sequential_loop_dimension(ctx, span, &decls[0], &bounds0, &range_type_0)?;

    ctx.set_current_block(loop0.body_bb);

    ctx.push_scope();
    let loop1 = build_sequential_loop_dimension(ctx, span, &decls[1], &bounds1, &range_type_1)?;

    lower_pass(ctx, span, &loop1, body)?;

    ctx.set_current_block(loop1.exit_bb);
    ctx.pop_scope(*span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: loop0.increment_bb,
        },
        *span,
    ));

    ctx.set_current_block(loop0.increment_bb);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: loop0.header_bb,
        },
        *span,
    ));

    ctx.set_current_block(loop0.exit_bb);
    ctx.pop_scope(*span);
    Ok(())
}

/// Lowers the pass body inside `innermost`, the loop of the last axis: the
/// body runs once for each index, and a `return` in it goes on to the next.
fn lower_pass(
    ctx: &mut LoweringContext,
    span: &Span,
    innermost: &LoopBlocks,
    body: &Statement,
) -> Result<(), LoweringError> {
    ctx.enter_pass_loop(innermost.exit_bb, innermost.increment_bb);
    ctx.set_current_block(innermost.body_bb);
    lower_pass_body(ctx, body, innermost.increment_bb, span)?;
    ctx.exit_pass_loop();
    Ok(())
}

fn lower_forall_cpu_3d(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    let ExpressionKind::Tuple(ranges) = &iterable.node else {
        return Err(LoweringError::unsupported_expression(
            "3D forall requires three comma-separated ranges".to_string(),
            *span,
        ));
    };

    if ranges.len() != 3 {
        return Err(LoweringError::unsupported_expression(
            "3D forall requires exactly three ranges".to_string(),
            *span,
        ));
    }

    let (start_0, end_0, range_type_0) = extract_range(&ranges[0])?;
    let (start_1, end_1, range_type_1) = extract_range(&ranges[1])?;
    let (start_2, end_2, range_type_2) = extract_range(&ranges[2])?;

    ctx.push_scope();
    let bounds0 = axis_bounds_once(ctx, (start_0, end_0, &range_type_0), span)?;
    let bounds1 = axis_bounds_once(ctx, (start_1, end_1, &range_type_1), span)?;
    let bounds2 = axis_bounds_once(ctx, (start_2, end_2, &range_type_2), span)?;
    let loop0 = build_sequential_loop_dimension(ctx, span, &decls[0], &bounds0, &range_type_0)?;
    ctx.set_current_block(loop0.body_bb);
    ctx.push_scope();

    let loop1 = build_sequential_loop_dimension(ctx, span, &decls[1], &bounds1, &range_type_1)?;

    ctx.enter_loop(loop1.exit_bb, loop1.increment_bb);
    ctx.set_current_block(loop1.body_bb);
    ctx.push_scope();

    let loop2 = build_sequential_loop_dimension(ctx, span, &decls[2], &bounds2, &range_type_2)?;

    lower_pass(ctx, span, &loop2, body)?;
    ctx.set_current_block(loop2.exit_bb);
    ctx.pop_scope(*span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: loop1.increment_bb,
        },
        *span,
    ));

    ctx.exit_loop();

    ctx.set_current_block(loop1.exit_bb);
    ctx.pop_scope(*span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: loop0.increment_bb,
        },
        *span,
    ));

    ctx.set_current_block(loop0.increment_bb);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: loop0.header_bb,
        },
        *span,
    ));

    ctx.set_current_block(loop0.exit_bb);
    ctx.pop_scope(*span);
    Ok(())
}

fn extract_range(
    range_expr: &Expression,
) -> Result<(&Expression, &Expression, RangeExpressionType), LoweringError> {
    let ExpressionKind::Range(start, Some(end), range_type) = &range_expr.node else {
        return Err(LoweringError::unsupported_expression(
            "forall range must be a bounded numeric range like 'a..b' or 'a..=b'".to_string(),
            range_expr.span,
        ));
    };
    Ok((start, end, range_type.clone()))
}

/// Represents the basic blocks and loop variable for one sequential loop dimension.
///
/// The loop variable's lifetime is scoped via `push_scope`/`pop_scope` at the caller:
/// - `push_scope()` before calling this function opens the loop's scope.
/// - The loop var is pushed and used through all loop blocks.
/// - `pop_scope()` after `exit_bb` is reached closes the scope and triggers DecRef (RC insertion).
///
/// For nested loops (2D/3D), each dimension has its own `push_scope` / `pop_scope` pair,
/// with the innermost dimension's scope destroyed first. This ensures correct RC insertion cleanup
/// order even though the loop var itself is immutable.
pub struct LoopBlocks {
    pub header_bb: crate::mir::BasicBlock,
    pub body_bb: crate::mir::BasicBlock,
    pub increment_bb: crate::mir::BasicBlock,
    pub exit_bb: crate::mir::BasicBlock,
    pub loop_var: Local,
}

/// One axis's bounds, each evaluated once into a temporary of its own.
struct AxisBounds {
    start: Local,
    end: Local,
}

/// Evaluates one axis's start, then its end, into temporaries, and stops the
/// program when the range runs downward or holds a negative index. Every
/// axis is evaluated this way before any loop variable is bound, so a later
/// bound that writes a binding an earlier one read cannot change the earlier
/// one.
fn axis_bounds_once(
    ctx: &mut LoweringContext,
    (start_expr, end_expr, range_type): (&Expression, &Expression, &RangeExpressionType),
    span: &Span,
) -> Result<AxisBounds, LoweringError> {
    let start = range_end_once(ctx, start_expr, span)?;
    let end = range_end_once(ctx, end_expr, span)?;
    let range = ForallBounds {
        start: forall_bound(ctx, start, start_expr),
        end: forall_bound(ctx, end, end_expr),
        ty: ctx.body.local_decls[start.0].ty.clone(),
        inclusive: *range_type == RangeExpressionType::Inclusive,
    };
    refuse_invalid_forall_range(ctx, &range, *span);
    Ok(AxisBounds { start, end })
}

/// Emits loop initialization: assign start value to loop variable.
fn emit_loop_init(ctx: &mut LoweringContext, loop_var: Local, start_op: Operand, span: &Span) {
    ctx.push_statement(crate::mir::Statement {
        kind: crate::mir::StatementKind::Assign(Place::new(loop_var), Rvalue::Use(start_op)),
        span: *span,
    });
}

/// Emits loop header block: compare current var against end, branch to body or exit.
fn emit_loop_header(
    ctx: &mut LoweringContext,
    span: &Span,
    loop_var: Local,
    end_op: Operand,
    range_type: &RangeExpressionType,
    body_bb: crate::mir::BasicBlock,
    exit_bb: crate::mir::BasicBlock,
) -> Result<(), LoweringError> {
    let current_val = Operand::Copy(Place::new(loop_var));

    let bin_op = super::expression::range_expr::written_range_end_test(range_type)
        .ok_or_else(|| LoweringError::unsupported_range_type(*span))?;

    let bool_ty = Type::new(TypeKind::Boolean, *span);
    let cond_temp = ctx.push_temp(bool_ty, *span);

    ctx.push_statement(crate::mir::Statement {
        kind: crate::mir::StatementKind::Assign(
            Place::new(cond_temp),
            Rvalue::BinaryOp(bin_op, Box::new(current_val), Box::new(end_op)),
        ),
        span: *span,
    });

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(cond_temp)),
            targets: vec![(Discriminant::bool_true(), body_bb)],
            otherwise: exit_bb,
        },
        *span,
    ));
    Ok(())
}

/// Builds one sequential loop dimension over bounds already evaluated.
///
/// Creates the necessary basic blocks and emits the loop setup, header condition check,
/// and increment logic. The caller is responsible for lowering the body and managing
/// `enter_loop` / `exit_loop` context.
fn build_sequential_loop_dimension(
    ctx: &mut LoweringContext,
    span: &Span,
    var_decl: &VariableDeclaration,
    bounds: &AxisBounds,
    range_type: &RangeExpressionType,
) -> Result<LoopBlocks, LoweringError> {
    // TODO: the counter is always an `int`, whatever the range's element
    // type. The checker binds the loop variable at that element type, so a
    // 1-D CPU `forall` over a sub-word range such as a `u8` `250..255`
    // compares and steps at a width the bounds were not computed at, and can
    // wrap without ever reaching its end. The counter should take the range's
    // element type, as `for` does.
    let loop_var_ty = Type::new(TypeKind::Int, *span);
    let loop_var = ctx.push_local(var_decl.name.clone(), loop_var_ty.clone(), *span);
    let end_local = bounds.end;

    emit_loop_init(ctx, loop_var, Operand::Copy(Place::new(bounds.start)), span);

    let header_bb = ctx.new_basic_block();
    let body_bb = ctx.new_basic_block();
    let increment_bb = ctx.new_basic_block();
    let exit_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: header_bb },
        *span,
    ));

    ctx.set_current_block(header_bb);
    let end_op = Operand::Copy(Place::new(end_local));
    emit_loop_header(ctx, span, loop_var, end_op, range_type, body_bb, exit_bb)?;

    ctx.set_current_block(increment_bb);
    crate::mir::lowering::loops::emit_range_step(
        ctx,
        crate::mir::lowering::loops::RangeStep {
            loop_var,
            loop_var_ty,
            advance: RangeAdvance::Up,
            inclusive_end: (*range_type == RangeExpressionType::Inclusive).then_some(end_local),
            header_bb,
            exit_bb,
        },
        span,
    );

    ctx.set_current_block(exit_bb);

    Ok(LoopBlocks {
        header_bb,
        body_bb,
        increment_bb,
        exit_bb,
        loop_var,
    })
}

/// Whether a plain `forall` over `vars` runs on the device: whether its body
/// names a gpu-resident binding from outside it, the question the type
/// checker asks of the same names. A gpu-resident struct or class has no local
/// of its own, its fields do, so its name is one when its fields are bound.
pub(crate) fn names_gpu_binding(
    ctx: &LoweringContext,
    body: &Statement,
    vars: &[VariableDeclaration],
) -> bool {
    let bound = vars.iter().map(|var| var.name.clone()).collect();
    crate::ast::captures::collect_free_identifiers_excluding(body, &bound)
        .iter()
        .any(|name| match ctx.resolve_name(name) {
            Some(NameBinding::Local(local)) => {
                ctx.body.local_decls[local.0].residency == BindingResidency::Gpu
            }
            // An element slot is an element of a host collection.
            Some(NameBinding::ElementSlot(_)) => false,
            None => super::field_groups::names_field_group(ctx, name),
        })
}

/// Lowers a plain `forall` over `vars` on the host, when it only reads the
/// fields of structs this body is lent and writes a host buffer: each field is
/// copied to the host before the first pass, as `let h = s.spots` copies it.
/// Answers whether it did; nothing is emitted otherwise.
///
/// A launch hands a host buffer its kernel writes back to nobody, and the
/// function holding such a loop runs when every argument is a host value, so
/// being lent a gpu-resident struct does not stop it.
///
/// TODO: these copies are a hidden read-back, where a buffer crosses between
/// host and device only by an assignment. Refuse the host array at the call
/// that hands it to a function compiled for its device arguments, with the
/// repair `gpu let hb = h` and `h = d` to read a result back, and remove this.
pub(crate) fn lower_forall_over_lent_fields(
    ctx: &mut LoweringContext,
    span: &Span,
    vars: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<bool, LoweringError> {
    let Some(fields) = lent_fields_read_for_the_host(ctx, body, vars) else {
        return Ok(false);
    };
    ctx.push_scope();
    let mut shadowed = Vec::with_capacity(fields.len());
    for (name, field) in fields {
        let held = copy_to_host(ctx, field, *span);
        let name: Rc<str> = Rc::from(name);
        let previous = ctx.shadow_name(name.clone(), NameBinding::Local(held));
        shadowed.push((name, previous));
    }
    let lowered = lower_forall_cpu(ctx, span, vars, iterable, body);
    for (name, previous) in shadowed {
        ctx.restore_name(name, previous);
    }
    ctx.pop_scope(*span);
    lowered.map(|()| true)
}

/// The gpu-resident bindings `body` names, by name, when each is a field of a
/// struct this body is lent and only reads, and `body` writes a host buffer.
fn lent_fields_read_for_the_host(
    ctx: &LoweringContext,
    body: &Statement,
    vars: &[VariableDeclaration],
) -> Option<Vec<(String, Local)>> {
    let written = collect_written_captures(body, &LoweredWrites { ctx });
    let mut fields = Vec::new();
    let mut writes_host_buffer = false;
    for name in collect_outer_captures(body, vars, ctx) {
        let Some(NameBinding::Local(local)) = ctx.resolve_name(&name) else {
            continue;
        };
        let decl = &ctx.body.local_decls[local.0];
        let is_written = written.contains(&name);
        match decl.residency {
            BindingResidency::Gpu if is_written || !is_lent_field(ctx, &name, *local) => {
                return None;
            }
            BindingResidency::Gpu => fields.push((name, *local)),
            BindingResidency::Host => {
                writes_host_buffer |= is_written && is_gpu_buffer_capture(&decl.ty.kind);
            }
        }
    }
    (writes_host_buffer && !fields.is_empty()).then_some(fields)
}

/// Whether `name`, held in `local`, is a field of a struct this body is lent.
fn is_lent_field(ctx: &LoweringContext, name: &str, local: Local) -> bool {
    name.contains('.') && ctx.body.is_lent_param(local)
}

/// A host copy of the gpu-resident binding `binding`, released with the
/// innermost scope.
fn copy_to_host(ctx: &mut LoweringContext, binding: Local, span: Span) -> Local {
    let ty = ctx.body.local_decls[binding.0].ty.clone();
    let held = ctx.push_temp(ty, span);
    ctx.push_statement(MirStatement {
        kind: MirStatementKind::StorageLive(Place::new(held)),
        span,
    });
    ctx.register_scope_temp(held);
    let read = Rvalue::Use(Operand::Copy(Place::new(binding)));
    push_assign(ctx, held, read, span);
    held
}
