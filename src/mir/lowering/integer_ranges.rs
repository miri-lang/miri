// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a `for` loop walks a range of integers, and which ranges a `forall`
//! refuses at run time.
//!
//! A range of integers runs the way its values say: up from its start when
//! the start is not above the end, down when it is. Each direction is the
//! loop a person would write: a pass while `i < end` (`i <= end` for `..=`)
//! and `i + 1` between passes going up, `i > end` (`i >= end`) and `i - 1`
//! going down; an inclusive range leaves once it has run at its end, before
//! stepping, so no step overflows at either end of the type. Where both
//! bounds are constants the direction is known here and only its loop is
//! built. Otherwise the bounds are compared once, before the first pass, and
//! the loop going up is followed by a copy of itself going down, with locals
//! of its own; each run takes one of the two. So the loop going up is
//! exactly the loop a range known to rise gets, and every fact the later
//! passes prove of a counter that only rises holds of it.
//!
//! A `forall` covers its range as a set of indices: it runs upward and holds
//! no negative index. A range the compiler sees breaking either rule was
//! refused when the program was checked; one computed at run time is
//! compared before the first pass or the launch, and stops the program
//! (`MER_RT_023`) when its start is past its end (past the end plus one for
//! `..=`) or when it holds an index below zero.

use std::collections::HashMap;
use std::iter::once;

use crate::ast::expression::Expression;
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::types::{is_signed_number, Type, TypeKind};
use crate::ast::RangeExpressionType;
use crate::error::syntax::Span;
use crate::mir::place::PlaceContext;
use crate::mir::visitor::MutVisitor;
use crate::mir::{
    BasicBlock, BinOp, Constant, FlagOf, Local, LocalDecl, Operand, Place, Rvalue, StatementKind,
};

use super::context::LoweringContext;
use super::forall_gpu::const_bound_value;

/// Which way a range of integers runs, as far as lowering can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RangeDirection {
    /// The start is not above the end.
    Up,
    /// The start is above the end.
    Down,
    /// A bound is known only at run time, so the loop compares them there.
    ByValues,
}

impl RangeDirection {
    /// The direction of a range whose bounds are `start` and `end` where they
    /// are constants, `None` where they are not.
    fn of_bounds(start: Option<i64>, end: Option<i64>) -> Self {
        match (start, end) {
            (Some(start), Some(end)) if start <= end => RangeDirection::Up,
            (Some(_), Some(_)) => RangeDirection::Down,
            (None, _) | (_, None) => RangeDirection::ByValues,
        }
    }

    /// The direction of a range written with the bounds `start` and `end`:
    /// known where both are integer literals or `const`s.
    pub(super) fn of_written(ctx: &LoweringContext, start: &Expression, end: &Expression) -> Self {
        Self::of_bounds(const_bound_value(ctx, start), const_bound_value(ctx, end))
    }
}

/// Which way a range loop's variable moves between passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RangeAdvance {
    /// Adds one.
    Up,
    /// Takes one away.
    Down,
}

/// Whether a range includes its end.
#[derive(Debug, Clone, Copy)]
pub(crate) enum EndInclusion {
    Excluded,
    Included,
    /// Known only at run time: the range value's `inclusive` field.
    Flag(Local),
}

impl EndInclusion {
    /// The inclusion range syntax of `kind` spells; `None` for an iterable
    /// object, which is no range of numbers.
    pub(crate) fn of_written(kind: &RangeExpressionType) -> Option<Self> {
        match kind {
            RangeExpressionType::Exclusive => Some(EndInclusion::Excluded),
            RangeExpressionType::Inclusive => Some(EndInclusion::Included),
            RangeExpressionType::IterableObject => None,
        }
    }
}

/// The local holding whether `var` has not passed `end`, so the loop runs
/// another pass: below an exclusive end going up, or at an included one, and
/// above it going down.
pub(crate) fn emit_pass_test(
    ctx: &mut LoweringContext,
    advance: RangeAdvance,
    inclusion: EndInclusion,
    (var, end): (Local, Local),
    span: &Span,
) -> Local {
    let (short_of_end, through_end) = match advance {
        RangeAdvance::Up => (BinOp::Lt, BinOp::Le),
        RangeAdvance::Down => (BinOp::Gt, BinOp::Ge),
    };
    let flag = match inclusion {
        EndInclusion::Excluded => {
            return binary_local(ctx, short_of_end, copy(var), copy(end), span)
        }
        EndInclusion::Included => {
            return binary_local(ctx, through_end, copy(var), copy(end), span)
        }
        EndInclusion::Flag(flag) => flag,
    };
    let short = binary_local(ctx, short_of_end, copy(var), copy(end), span);
    let at_end = binary_local(ctx, BinOp::Eq, copy(var), copy(end), span);
    let at_included_end = binary_local(ctx, BinOp::BitAnd, copy(at_end), copy(flag), span);
    binary_local(ctx, BinOp::BitOr, copy(short), copy(at_included_end), span)
}

/// Move `var`, of type `ty`, one value toward the end as `advance` says.
pub(crate) fn emit_advance(
    ctx: &mut LoweringContext,
    advance: RangeAdvance,
    var: Local,
    ty: &Type,
    span: &Span,
) {
    let op = match advance {
        RangeAdvance::Up => BinOp::Add,
        RangeAdvance::Down => BinOp::Sub,
    };
    let one = integer_constant(ty, 1, span);
    let moved = Rvalue::BinaryOp(op, Box::new(copy(var)), Box::new(one));
    assign(ctx, var, moved, span);
}

/// The new local holding whether a range from `start` to `end` runs up: the
/// start is not above the end. A loop whose direction only the values tell
/// compares them once, here, before its first pass.
pub(crate) fn emit_rises(
    ctx: &mut LoweringContext,
    (start, end): (Local, Local),
    span: &Span,
) -> Local {
    binary_local(ctx, BinOp::Le, copy(start), copy(end), span)
}

/// A `for` loop over a range of integers as built going up, which
/// [`copy_loop_downward`] copies going down.
pub(crate) struct UpwardLoop {
    /// The loop's header: every block from it to the last one built belongs
    /// to the loop, but `exit`.
    pub header: BasicBlock,
    /// The block the loop leaves to, which both copies share.
    pub exit: BasicBlock,
    /// The loop variable.
    pub var: Local,
    /// The local holding the end, which the loop reads and never writes.
    pub end: Local,
    /// The first local the loop's passes declared: it and every later one
    /// belong to the loop.
    pub first_pass_local: usize,
    /// Where the loop is written.
    pub span: Span,
}

/// Append a copy of the loop `up` that runs down, and return the block that
/// enters it.
///
/// The copy holds a copy of every block of the loop and leaves to the same
/// exit. Its variable and every local the passes declared are new locals of
/// the same declarations, so each copy's locals are written only by that
/// copy; the entry block gives the copy's variable the start the loop's
/// variable holds. In the copy the header tests the variable the other way
/// (`>` for `<`, `>=` for `<=`) and the step takes one away where the loop
/// adds one.
pub(crate) fn copy_loop_downward(ctx: &mut LoweringContext, up: &UpwardLoop) -> BasicBlock {
    let body = &mut ctx.body;
    let originals: Vec<usize> = (up.header.0..body.basic_blocks.len())
        .filter(|block| *block != up.exit.0)
        .collect();
    let first_copy = body.basic_blocks.len();
    let blocks: HashMap<BasicBlock, BasicBlock> = (originals.iter().enumerate())
        .map(|(offset, block)| (BasicBlock(*block), BasicBlock(first_copy + offset)))
        .collect();
    let first_copy_local = body.local_decls.len();
    let mut rename = LocalCopies {
        copies: copied_locals(body, up),
    };
    let var = rename.copied(up.var);
    for decl in body.local_decls.iter_mut().skip(first_copy_local) {
        rename.redirect_decl(decl);
    }
    for original in originals {
        let mut data = body.basic_blocks[original].clone();
        if let Some(terminator) = data.terminator.as_mut() {
            for successor in terminator.successors() {
                if let Some(copy) = blocks.get(&successor) {
                    terminator.replace_successor(successor, *copy);
                }
            }
        }
        rename.visit_basic_block(BasicBlock(original), &mut data);
        for statement in &mut data.statements {
            turn_downward(&mut statement.kind, (var, up.end));
        }
        body.basic_blocks.push(data);
    }
    let header = (blocks.get(&up.header).copied()).unwrap_or(BasicBlock(first_copy));
    let entry = ctx.new_basic_block();
    ctx.set_current_block(entry);
    assign(ctx, var, Rvalue::Use(copy(up.var)), &up.span);
    super::loops::goto(ctx, header, &up.span);
    entry
}

/// A new local for the loop variable of `up` and for each local its passes
/// declared, keyed by the local it copies.
fn copied_locals(body: &mut crate::mir::Body, up: &UpwardLoop) -> HashMap<Local, Local> {
    let declared = (up.first_pass_local..body.local_decls.len()).map(Local);
    let copied: Vec<Local> = once(up.var).chain(declared).collect();
    copied
        .into_iter()
        .map(|local| {
            let decl: LocalDecl = body.local_decls[local.0].clone();
            (local, body.new_local(decl))
        })
        .collect()
}

/// Rewrites a test or a step of the copied loop's variable `var` to run
/// down: `var < end` to `var > end`, `var <= end` to `var >= end`, and
/// `var = var + 1` to `var = var - 1`. Nothing else names `var` with `end`,
/// and nothing else writes `var`.
fn turn_downward(kind: &mut StatementKind, (var, end): (Local, Local)) {
    let StatementKind::Assign(place, Rvalue::BinaryOp(op, left, right)) = kind else {
        return;
    };
    let reads = |operand: &Operand, local: Local| match operand {
        Operand::Copy(read) => read.local == local && read.projection.is_empty(),
        Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => false,
    };
    let tests_var = reads(left, var) && reads(right, end);
    let steps_var = place.local == var && place.projection.is_empty() && reads(left, var);
    if tests_var && *op == BinOp::Lt {
        *op = BinOp::Gt;
    } else if tests_var && *op == BinOp::Le {
        *op = BinOp::Ge;
    } else if steps_var && *op == BinOp::Add {
        *op = BinOp::Sub;
    }
}

/// Renames each local of a copied loop to its copy.
struct LocalCopies {
    copies: HashMap<Local, Local>,
}

impl LocalCopies {
    /// The copy of `local`, or `local` itself when the loop shares it.
    fn copied(&self, local: Local) -> Local {
        self.copies.get(&local).copied().unwrap_or(local)
    }

    /// Points a copy's declaration that names another copied local at that
    /// local's copy.
    fn redirect_decl(&self, decl: &mut LocalDecl) {
        if let Some(holder) = decl.holds_for.as_mut() {
            *holder = self.copied(*holder);
        }
        if let Some(FlagOf::Drop(binding)) = decl.flag_of.as_mut() {
            *binding = self.copied(*binding);
        }
    }
}

impl MutVisitor for LocalCopies {
    fn visit_local(&mut self, local: &mut Local, _context: PlaceContext, _location: BasicBlock) {
        *local = self.copied(*local);
    }
}

/// The bounds of one `forall` range as the host evaluated them, of the
/// integer type `ty`, and whether the end is included.
pub(crate) struct ForallBounds {
    pub start: Operand,
    pub end: Operand,
    pub ty: Type,
    pub inclusive: bool,
}

/// The bound `written`, evaluated into `local`, as the operand the range
/// check reads: the constant itself where the bound is a literal or a
/// `const`, so a bound the compiler checked is not compared again.
pub(crate) fn forall_bound(ctx: &LoweringContext, local: Local, written: &Expression) -> Operand {
    let ty = &ctx.body.local_decls[local.0].ty;
    match const_bound_value(ctx, written) {
        Some(value) => Operand::Constant(Box::new(Constant {
            span: written.span,
            ty: ty.clone(),
            literal: Literal::Integer(
                IntegerLiteral::from_type_kind(&ty.kind, i128::from(value))
                    .unwrap_or(IntegerLiteral::I64(value)),
            ),
        })),
        None => copy(local),
    }
}

/// Stop the program with `MER_RT_023` when the `forall` range `bounds` runs
/// downward (its start past its end, or past the end plus one for `..=`) or
/// holds a negative index (it covers an index and starts below zero). A range
/// whose bounds are both constants was checked when the program was
/// compiled, and an unsigned start is never negative, so neither is compared.
pub(crate) fn refuse_invalid_forall_range(
    ctx: &mut LoweringContext,
    bounds: &ForallBounds,
    span: Span,
) {
    let is_constant = |operand: &Operand| matches!(operand, Operand::Constant(_));
    if is_constant(&bounds.start) && is_constant(&bounds.end) {
        return;
    }
    let refused = ctx.new_basic_block();
    let downward = emit_downward_test(ctx, bounds, span);
    let next = ctx.new_basic_block();
    super::loops::switch_on(ctx, copy(downward), (refused, next), &span);
    ctx.set_current_block(next);
    if let Some(negative) = emit_negative_index_test(ctx, bounds, span) {
        let accepted = ctx.new_basic_block();
        super::loops::switch_on(ctx, copy(negative), (refused, accepted), &span);
        ctx.set_current_block(accepted);
    }
    let resume = ctx.current_block;
    ctx.set_current_block(refused);
    let int = Type::new(TypeKind::Int, span);
    let start = widened_to_int(ctx, bounds.start.clone(), &bounds.ty, span);
    let end = widened_to_int(ctx, bounds.end.clone(), &bounds.ty, span);
    let inclusive = integer_constant(&int, i8::from(bounds.inclusive), &span);
    super::emit_diverging_intrinsic_and_seal(
        ctx,
        &crate::mir::compiler_intrinsics::FORALL_RANGE_INVALID_PANIC,
        vec![start, end, inclusive],
        span,
    );
    ctx.set_current_block(resume);
}

/// The local holding whether `bounds` runs downward. An exclusive range does
/// when `start > end`; an inclusive one when `start > end` and `start - 1`
/// is not `end`, so `a..=a - 1` covers nothing and runs no pass. `start - 1`
/// is taken only past an end below the start, so it never overflows.
fn emit_downward_test(ctx: &mut LoweringContext, bounds: &ForallBounds, span: Span) -> Local {
    let past = binary_local(
        ctx,
        BinOp::Gt,
        bounds.start.clone(),
        bounds.end.clone(),
        &span,
    );
    if !bounds.inclusive {
        return past;
    }
    let downward = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    assign(
        ctx,
        downward,
        Rvalue::Use(bool_constant(false, &span)),
        &span,
    );
    let (apart_test, join) = (ctx.new_basic_block(), ctx.new_basic_block());
    super::loops::switch_on(ctx, copy(past), (apart_test, join), &span);
    ctx.set_current_block(apart_test);
    let one = integer_constant(&bounds.ty, 1, &span);
    let below = ctx.push_temp(bounds.ty.clone(), span);
    let before_start = Rvalue::BinaryOp(BinOp::Sub, Box::new(bounds.start.clone()), Box::new(one));
    assign(ctx, below, before_start, &span);
    let apart = Rvalue::BinaryOp(
        BinOp::Ne,
        Box::new(copy(below)),
        Box::new(bounds.end.clone()),
    );
    assign(ctx, downward, apart, &span);
    super::loops::goto(ctx, join, &span);
    ctx.set_current_block(join);
    downward
}

/// The local holding whether `bounds`, which runs upward, holds a negative
/// index: its start is below zero and it covers its start. `None` when the
/// start cannot be negative: an unsigned one, or a constant at or above zero.
fn emit_negative_index_test(
    ctx: &mut LoweringContext,
    bounds: &ForallBounds,
    span: Span,
) -> Option<Local> {
    let start_may_be_negative = match &bounds.start {
        Operand::Constant(constant) => {
            matches!(&constant.literal, Literal::Integer(value) if value.to_i128() < 0)
        }
        Operand::Copy(_) | Operand::Move(_) => is_signed_number(&bounds.ty.kind) == Some(true),
        Operand::Function(_) => false,
    };
    if !start_may_be_negative {
        return None;
    }
    let zero = integer_constant(&bounds.ty, 0, &span);
    let below_zero = binary_local(ctx, BinOp::Lt, bounds.start.clone(), zero, &span);
    let covers = if bounds.inclusive {
        BinOp::Le
    } else {
        BinOp::Lt
    };
    let covers = binary_local(ctx, covers, bounds.start.clone(), bounds.end.clone(), &span);
    Some(binary_local(
        ctx,
        BinOp::BitAnd,
        copy(below_zero),
        copy(covers),
        &span,
    ))
}

/// `value`, of the integer type `ty`, as the `int` the runtime reports.
fn widened_to_int(ctx: &mut LoweringContext, value: Operand, ty: &Type, span: Span) -> Operand {
    if matches!(ty.kind, TypeKind::Int | TypeKind::I64) {
        return value;
    }
    let int = Type::new(TypeKind::Int, span);
    let widened = ctx.push_temp(int.clone(), span);
    assign(ctx, widened, Rvalue::Cast(Box::new(value), int), &span);
    copy(widened)
}

/// A new boolean local holding `left op right`.
fn binary_local(
    ctx: &mut LoweringContext,
    op: BinOp,
    left: Operand,
    right: Operand,
    span: &Span,
) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    assign(
        ctx,
        result,
        Rvalue::BinaryOp(op, Box::new(left), Box::new(right)),
        span,
    );
    result
}

/// The integer constant `value` at type `ty`.
fn integer_constant(ty: &Type, value: i8, span: &Span) -> Operand {
    let literal = IntegerLiteral::from_type_kind(&ty.kind, i128::from(value))
        .unwrap_or(IntegerLiteral::I64(i64::from(value)));
    Operand::Constant(Box::new(Constant {
        span: *span,
        ty: ty.clone(),
        literal: Literal::Integer(literal),
    }))
}

/// The boolean constant `value`.
fn bool_constant(value: bool, span: &Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: *span,
        ty: Type::new(TypeKind::Boolean, *span),
        literal: Literal::Boolean(value),
    }))
}

/// A read of the whole of `local`.
fn copy(local: Local) -> Operand {
    Operand::Copy(Place::new(local))
}

/// Append `local = rvalue` to the current block.
fn assign(ctx: &mut LoweringContext, local: Local, rvalue: Rvalue, span: &Span) {
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(Place::new(local), rvalue),
        span: *span,
    });
}
