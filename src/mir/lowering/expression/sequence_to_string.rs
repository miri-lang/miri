// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders a sequence the language indexes itself, a list or an array, as
//! `Name([element, ...])` for assertion failure messages.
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

/// Renders one element of type `kind` held by `operand` into a String local.
pub(super) type ElementRenderer =
    fn(&mut LoweringContext, &TypeKind, Operand, Span) -> Result<Local, LoweringError>;

/// Render `operand`, a value of type `kind`, as `Name([element, ...])`,
/// returning the String local.
///
/// Returns `None` when `kind` is not a sequence the language indexes itself,
/// leaving the caller to pick another rendering.
///
/// TODO: a value walked through its iterator (a map, a set, a class
/// implementing `Iterable`) is not rendered here, so it still shows as its
/// fields, which for a map or a set is `Map()` or `Set()`. Rendering it needs
/// the `iterator()`/`next()`/`value()` calls a `for` loop over it makes,
/// planned for a compared value rather than for a `for` statement.
pub(super) fn emit_sequence_debug_string(
    ctx: &mut LoweringContext,
    operand: &Operand,
    kind: &TypeKind,
    span: Span,
    render_element: ElementRenderer,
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
fn language_indexed_sequence(ctx: &LoweringContext, kind: &TypeKind) -> Option<(String, Type)> {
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

/// Emit `Name([` + each element joined by `, ` + `])`.
///
/// The loop reads the sequence's length once and each element in place, as a
/// `for` loop over it does; the text grows in one String local appended in
/// place, and every element and its rendering are released within their pass.
fn render_sequence(
    ctx: &mut LoweringContext,
    operand: &Operand,
    sequence: &Sequence,
    span: Span,
    render_element: ElementRenderer,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let (walked, copy) = whole_sequence(ctx, operand, &sequence.ty, span);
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
    goto(ctx, blocks.header, span);

    ctx.set_current_block(blocks.exit);
    append_text(ctx, &state, "])", span);
    if let Some(copy) = copy {
        ctx.emit_temp_drop(copy, watermark, span);
    }
    Ok(state.rendered)
}

/// The sequence as a whole local the loop can index, and the copy made to
/// get one, which the rendering owns and releases.
///
/// A sequence reached through a field or an element is first read into a
/// temp of its own type: a projected place is read at its base local's type,
/// which is not the sequence's.
fn whole_sequence(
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
    render_element: ElementRenderer,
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
fn int_temp(ctx: &mut LoweringContext, value: Rvalue, span: Span) -> Local {
    let temp = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    assign(ctx, temp, value, span);
    temp
}

/// The `int` constant `value`.
fn int_constant(value: i64, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(
            value,
        )),
    }))
}

fn assign(ctx: &mut LoweringContext, local: Local, value: Rvalue, span: Span) {
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(local), value),
        span,
    });
}

fn goto(ctx: &mut LoweringContext, target: crate::mir::BasicBlock, span: Span) {
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, span));
}

/// Go to the first block when `condition` holds, else to the second.
fn branch(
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
