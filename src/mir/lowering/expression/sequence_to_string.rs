// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders a sequence the language indexes itself, a list or an array, as
//! `Name([element, ...])` for assertion failure messages.
//!
//! A sequence longer than [`SHOWN_AT_EACH_END`] twice over shows only that
//! many elements at each end with `...` between, so a failure over a long
//! sequence prints a bounded message; a shorter one is shown in full.
//!
//! Which values are such sequences is answered by the type checker's
//! iteration plan for the value's type, the plan a `for` loop over it follows,
//! so no collection is named here. Each element is rendered by the renderer
//! the caller hands in, so a nested sequence, a struct or a string reads
//! inside a sequence as it does at the top of a message.
//!
//! Like the field-by-field form in `aggregate_to_string`, this rendering is
//! reachable only from the assertion lowering.

use super::aggregate_to_string::emit_string_literal;
use super::field_append::append_in_place;
use super::ValueRenderer;
use crate::ast::types::{Type, TypeKind, TUPLE_TYPE_NAME};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::place::Local;
use crate::mir::{
    BinOp, Constant, Discriminant, Operand, Place, PlaceElem, Rvalue,
    StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::{IterationPlan, PositionalAccess};

/// How many elements a long sequence shows at its start and at its end.
pub(super) const SHOWN_AT_EACH_END: i64 = 10;

/// Render `operand`, a value of type `kind`, as `Name([element, ...])`,
/// returning the String local.
///
/// Returns `None` when `kind` is not a sequence the language indexes itself,
/// leaving the caller to pick another rendering. A value walked through its
/// iterator, a map or a set, is rendered by `walked_to_string`.
pub(super) fn emit_sequence_debug_string(
    ctx: &mut LoweringContext,
    operand: &Operand,
    kind: &TypeKind,
    span: Span,
    render_element: ValueRenderer,
) -> Option<Result<Local, LoweringError>> {
    let (name, element_ty) = language_indexed_sequence(ctx, kind)?;
    let sequence = Sequence {
        written_name: crate::ast::type_identity::source_name(&name).to_string(),
        ty: Type::new(kind.clone(), span),
        element_ty,
    };
    Some(render_sequence(
        ctx,
        operand,
        &sequence,
        span,
        render_element,
    ))
}

/// A sequence being rendered: the name it is written with, its type and the
/// type of every element it holds.
struct Sequence {
    written_name: String,
    ty: Type,
    element_ty: Type,
}

/// The type's name and its element type when values of `kind` are walked by
/// position with the language reading each element in place.
///
/// A tuple is walked that way too, but each of its elements has a type of its
/// own, so it is not a sequence of one element type and is left out.
pub(super) fn language_indexed_sequence(
    ctx: &LoweringContext,
    kind: &TypeKind,
) -> Option<(String, Type)> {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return None;
    };
    if name == TUPLE_TYPE_NAME {
        return None;
    }
    let plan = ctx
        .type_checker
        .iteration_plan(&Type::new(kind.clone(), Span::default()))?;
    if plan != IterationPlan::Indexed(PositionalAccess::Language) {
        return None;
    }
    let element = crate::mir::lowering::resolve_argument_type(ctx.type_checker, args.first()?);
    let element = crate::mir::lowering::apply_generic_sub(&element, &ctx.generic_subs);
    Some((name.clone(), element))
}

/// The blocks of the loop walking the sequence.
struct WalkBlocks {
    header: crate::mir::BasicBlock,
    first_check: crate::mir::BasicBlock,
    separator: crate::mir::BasicBlock,
    element: crate::mir::BasicBlock,
    exit: crate::mir::BasicBlock,
}

/// The locals the loop walking the sequence reads and writes.
struct WalkState {
    sequence: Place,
    index: Local,
    length: Local,
    rendered: Local,
    watermark: usize,
}

/// Emit `Name([` + each element joined by `, ` + `])`, eliding the middle of
/// a long sequence.
///
/// The loop reads the sequence's length once and each element in place, as a
/// `for` loop over it does; the text grows in one String local appended in
/// place, and every element and its rendering are released within their pass.
/// Once the first [`SHOWN_AT_EACH_END`] elements are rendered, a sequence too
/// long to show in full gets `, ...` and the index jumps to the last
/// [`SHOWN_AT_EACH_END`].
fn render_sequence(
    ctx: &mut LoweringContext,
    operand: &Operand,
    sequence: &Sequence,
    span: Span,
    render_element: ValueRenderer,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let (walked, copy) = whole_value(ctx, operand, &sequence.ty, span);
    let state = WalkState {
        rendered: emit_string_literal(ctx, &format!("{}([", sequence.written_name), span),
        length: int_temp(ctx, Rvalue::Len(walked.clone()), span),
        index: int_temp(ctx, Rvalue::Use(int_constant(0, span)), span),
        sequence: walked,
        watermark,
    };
    let blocks = WalkBlocks {
        header: ctx.new_basic_block(),
        first_check: ctx.new_basic_block(),
        separator: ctx.new_basic_block(),
        element: ctx.new_basic_block(),
        exit: ctx.new_basic_block(),
    };
    goto(ctx, blocks.header, span);

    ctx.set_current_block(blocks.header);
    let more = compare(
        ctx,
        BinOp::Lt,
        &state,
        Operand::Copy(Place::new(state.length)),
        span,
    );
    branch(ctx, more, (blocks.first_check, blocks.exit), span);

    ctx.set_current_block(blocks.first_check);
    let first = compare(ctx, BinOp::Eq, &state, int_constant(0, span), span);
    branch(ctx, first, (blocks.element, blocks.separator), span);

    ctx.set_current_block(blocks.separator);
    append_text(ctx, &state, ", ", span);
    goto(ctx, blocks.element, span);

    ctx.set_current_block(blocks.element);
    append_element(ctx, &state, &sequence.element_ty, span, render_element)?;
    advance(ctx, &state, span);
    skip_middle_when_long(ctx, &state, blocks.header, span);

    ctx.set_current_block(blocks.exit);
    append_text(ctx, &state, "])", span);
    if let Some(copy) = copy {
        ctx.emit_temp_drop(copy, watermark, span);
    }
    Ok(state.rendered)
}

/// Once the index reaches [`SHOWN_AT_EACH_END`] in a sequence too long to
/// show in full, append `, ...` and move the index to the first of the last
/// [`SHOWN_AT_EACH_END`] elements; either way, go on to `header`.
fn skip_middle_when_long(
    ctx: &mut LoweringContext,
    state: &WalkState,
    header: crate::mir::BasicBlock,
    span: Span,
) {
    let length_check = ctx.new_basic_block();
    let elision = ctx.new_basic_block();
    let head_end = compare(
        ctx,
        BinOp::Eq,
        state,
        int_constant(SHOWN_AT_EACH_END, span),
        span,
    );
    branch(ctx, head_end, (length_check, header), span);

    ctx.set_current_block(length_check);
    let too_long = too_long_to_show(ctx, state, span);
    branch(ctx, too_long, (elision, header), span);

    ctx.set_current_block(elision);
    append_text(ctx, state, ", ...", span);
    jump_to_tail(ctx, state, span);
    goto(ctx, header, span);
}

/// The rendered value, of type `ty`, as a whole local the rendering can
/// index or call a method on, and the copy made to get one, which the
/// rendering owns and releases.
///
/// A value reached through a field or an element is first read into a temp
/// of its own type: a projected place is read at its base local's type, which
/// is not the value's.
pub(super) fn whole_value(
    ctx: &mut LoweringContext,
    operand: &Operand,
    ty: &Type,
    span: Span,
) -> (Place, Option<Local>) {
    let place = crate::mir::lowering::helpers::ensure_place(ctx, operand.clone(), span);
    if place.projection.is_empty() {
        return (place, None);
    }
    let temp = ctx.push_temp(ty.clone(), span);
    assign(ctx, temp, Rvalue::Use(Operand::Copy(place)), span);
    (Place::new(temp), Some(temp))
}

/// Read the element at the loop's index, render it and append the rendering.
fn append_element(
    ctx: &mut LoweringContext,
    state: &WalkState,
    element_ty: &Type,
    span: Span,
    render_element: ValueRenderer,
) -> Result<(), LoweringError> {
    let mut slot = state.sequence.clone();
    slot.projection.push(PlaceElem::index(state.index));
    let element = ctx.push_temp(element_ty.clone(), span);
    assign(ctx, element, Rvalue::Use(Operand::Copy(slot)), span);
    let rendered = render_element(
        ctx,
        &element_ty.kind,
        Operand::Copy(Place::new(element)),
        span,
    )?;
    append_in_place(ctx, state.rendered, rendered, span);
    ctx.emit_temp_drop(rendered, state.watermark, span);
    ctx.emit_temp_drop(element, state.watermark, span);
    Ok(())
}

/// Append the literal `text` to the rendering.
fn append_text(ctx: &mut LoweringContext, state: &WalkState, text: &str, span: Span) {
    let piece = emit_string_literal(ctx, text, span);
    append_in_place(ctx, state.rendered, piece, span);
    ctx.emit_temp_drop(piece, state.watermark, span);
}

/// A boolean temp holding whether the sequence is too long to show in full:
/// `length > 2 * SHOWN_AT_EACH_END`.
fn too_long_to_show(ctx: &mut LoweringContext, state: &WalkState, span: Span) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let test = Rvalue::BinaryOp(
        BinOp::Gt,
        Box::new(Operand::Copy(Place::new(state.length))),
        Box::new(int_constant(2 * SHOWN_AT_EACH_END, span)),
    );
    assign(ctx, result, test, span);
    result
}

/// Move the loop's index to the first of the last [`SHOWN_AT_EACH_END`]
/// elements.
fn jump_to_tail(ctx: &mut LoweringContext, state: &WalkState, span: Span) {
    let tail_start = Rvalue::BinaryOp(
        BinOp::Sub,
        Box::new(Operand::Copy(Place::new(state.length))),
        Box::new(int_constant(SHOWN_AT_EACH_END, span)),
    );
    assign(ctx, state.index, tail_start, span);
}

/// Step the loop's index by one.
fn advance(ctx: &mut LoweringContext, state: &WalkState, span: Span) {
    let next = Rvalue::BinaryOp(
        BinOp::Add,
        Box::new(Operand::Copy(Place::new(state.index))),
        Box::new(int_constant(1, span)),
    );
    assign(ctx, state.index, next, span);
}

/// A boolean temp holding `index <op> other`.
fn compare(
    ctx: &mut LoweringContext,
    op: BinOp,
    state: &WalkState,
    other: Operand,
    span: Span,
) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let test = Rvalue::BinaryOp(
        op,
        Box::new(Operand::Copy(Place::new(state.index))),
        Box::new(other),
    );
    assign(ctx, result, test, span);
    result
}

/// An `int` temp assigned `value`.
pub(super) fn int_temp(ctx: &mut LoweringContext, value: Rvalue, span: Span) -> Local {
    let temp = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    assign(ctx, temp, value, span);
    temp
}

/// The `int` constant `value`.
pub(super) fn int_constant(value: i64, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(
            value,
        )),
    }))
}

pub(super) fn assign(ctx: &mut LoweringContext, local: Local, value: Rvalue, span: Span) {
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(local), value),
        span,
    });
}

pub(super) fn goto(ctx: &mut LoweringContext, target: crate::mir::BasicBlock, span: Span) {
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, span));
}

/// Go to the first block when `condition` holds, else to the second.
pub(super) fn branch(
    ctx: &mut LoweringContext,
    condition: Local,
    (when_true, otherwise): (crate::mir::BasicBlock, crate::mir::BasicBlock),
    span: Span,
) {
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(condition)),
            targets: vec![(Discriminant::bool_true(), when_true)],
            otherwise,
        },
        span,
    ));
}
