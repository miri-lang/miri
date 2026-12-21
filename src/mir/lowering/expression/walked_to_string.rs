// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders a value walked through its iterator, a map or a set, as
//! `Name({key: value, ...})` or `Name({element, ...})` for assertion failure
//! messages.
//!
//! Which values are shown this way, and through which iterator, is answered
//! by the type checker (`rendered_walk`): a class declaring no fields that a
//! `for` loop walks through its iterator. No collection is named here. The
//! walk calls `iterator()`, `next()` and, when the iterator implements
//! `Entries`, `value()` as a `for` loop over the value calls them, so the
//! elements appear in the order iteration gives them. Each element and value
//! is rendered by the renderer the caller hands in, so a nested collection, a
//! struct or a string reads inside a map or a set as it does at the top of a
//! message.
//!
//! Like the other assertion renderings, this one is reachable only from the
//! assertion lowering.

use super::aggregate_to_string::emit_string_literal;
use super::field_append::append_in_place;
use super::sequence_to_string::{assign, branch, goto, int_constant, int_temp, whole_value};
use super::ValueRenderer;
use crate::ast::types::{
    Type, TypeKind, ENTRY_VALUE_METHOD_NAME, ITERATOR_METHOD_NAME, NEXT_METHOD_NAME,
};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::iterator_loop::{call_iterator_method, payload_of, switch_on_presence};
use crate::mir::lowering::method_dispatch::{emit_held_receiver_method_call, HeldReceiverCall};
use crate::mir::place::Local;
use crate::mir::symbol::TypeInstance;
use crate::mir::{BinOp, Operand, Place, Rvalue};
use crate::type_checker::RenderedWalk;

/// Render `operand`, a value of type `kind`, through its iterator, returning
/// the String local.
///
/// Returns `None` when the type checker does not show values of `kind` by
/// their iterator, leaving the caller to pick another rendering.
///
/// TODO: every entry is rendered, so a failing assertion over a long map or
/// set prints all of it; a list or an array shows only its ends
/// (`sequence_to_string::SHOWN_AT_EACH_END`). An iterator can not skip to its
/// tail, so the bound here would be the first entries and a count of the rest.
///
/// TODO: a class that declares fields keeps its fields form even when a `for`
/// loop walks it, so a failing assertion on two queues prints their private
/// `front` and `back` lists (`Queue(front=List([1]), back=List([2]))`), not
/// the items in the order the queue yields them, and two equal queues split
/// differently print differently. Showing such a class by what it yields
/// needs `rendered_walk` to accept it, and a rule for which classes with
/// fields qualify.
pub(super) fn emit_walked_debug_string(
    ctx: &mut LoweringContext,
    operand: &Operand,
    kind: &TypeKind,
    span: Span,
    render_element: ValueRenderer,
) -> Option<Result<Local, LoweringError>> {
    let shown =
        crate::mir::lowering::apply_generic_sub(&Type::new(kind.clone(), span), &ctx.generic_subs);
    let walked = (ctx.type_checker).rendered_walk(&shown, ctx.type_checker.resource_types())?;
    let TypeKind::Custom(name, _) = &shown.kind else {
        return None;
    };
    if !iterator_is_decided(ctx, &walked) {
        return None;
    }
    let shape = WalkedShape {
        written_name: crate::ast::type_identity::source_name(name).to_string(),
        ty: shown.clone(),
        walked,
    };
    Some(render_walked(ctx, operand, &shape, span, render_element))
}

/// Whether ownership was decided over the iterator `walked` holds: a trait,
/// a class declaring no parameters, or a generic class instance the type
/// checker recorded.
///
/// The checker records the walk an assertion runs for every type it can see
/// the assertion show. Inside a generic body a value of the body's own
/// parameter shows no type, so the iterator instance it would hold at the
/// body's instantiation may be one ownership was not decided over; such a
/// value keeps its fields form.
///
/// TODO: a value of a generic body's own parameter (`assert_eq(a, b)` inside
/// `fn same<T>(a T, b T)` reached with a map) still shows as `Map()` unless the
/// program walks that same map type elsewhere. Showing it needs the walk
/// stated as a requirement of the generic body and recorded where the body is
/// reached at concrete types, as a hashed parameter's `hash` is.
fn iterator_is_decided(ctx: &LoweringContext, walked: &RenderedWalk) -> bool {
    let iterator = &walked.walk.iterator;
    let arguments = ctx.type_checker.argument_types(iterator);
    if !walked.walk.iterator_is_class || arguments.is_empty() {
        return true;
    }
    let TypeKind::Custom(class, _) = &iterator.kind else {
        return false;
    };
    let wanted = TypeInstance::new(class, &arguments);
    let decided = ctx.type_checker.ownership_instantiations();
    (decided.get(class).into_iter().flatten()).any(|args| TypeInstance::new(class, args) == wanted)
}

/// A value being rendered through its iterator: the name its type is written
/// with, its type and the walk the type checker settled for it.
struct WalkedShape {
    written_name: String,
    ty: Type,
    walked: RenderedWalk,
}

/// The locals each pass of the walk reads and writes.
struct WalkState<'a> {
    walked: &'a RenderedWalk,
    iterator: Local,
    rendered: Local,
    count: Local,
    watermark: usize,
}

/// Emit `Name({` + each element, or `key: value`, joined by `, ` + `})`.
///
/// The iterator is held in a temp the rendering owns and releases once the
/// walk ends; every element, value and rendering is released within its
/// pass, and the optional `next` returns `None` in is released on the way
/// out.
fn render_walked(
    ctx: &mut LoweringContext,
    operand: &Operand,
    shape: &WalkedShape,
    span: Span,
    render_element: ValueRenderer,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let (receiver, copy) = whole_value(ctx, operand, &shape.ty, span);
    let rendered = emit_string_literal(ctx, &format!("{}({{", shape.written_name), span);
    let iterator = start_iterator(ctx, shape, receiver, span)?;
    let state = WalkState {
        walked: &shape.walked,
        iterator,
        rendered,
        count: int_temp(ctx, Rvalue::Use(int_constant(0, span)), span),
        watermark,
    };
    let header = ctx.new_basic_block();
    let present = ctx.new_basic_block();
    let exhausted = ctx.new_basic_block();
    let exit = ctx.new_basic_block();
    goto(ctx, header, span);

    ctx.set_current_block(header);
    let element_ty = state.walked.element.clone();
    let next = (NEXT_METHOD_NAME, element_ty);
    let element = call_iterator_method(ctx, &state.walked.walk, iterator, next, &span)?;
    switch_on_presence(ctx, element, (present, exhausted), &span);

    ctx.set_current_block(exhausted);
    release(ctx, element, span);
    goto(ctx, exit, span);

    ctx.set_current_block(present);
    append_separator(ctx, &state, span);
    append_entry(ctx, &state, element, span, render_element)?;
    release(ctx, element, span);
    advance(ctx, &state, span);
    goto(ctx, header, span);

    ctx.set_current_block(exit);
    append_text(ctx, &state, "})", span);
    ctx.emit_temp_drop(iterator, watermark, span);
    if let Some(copy) = copy {
        ctx.emit_temp_drop(copy, watermark, span);
    }
    Ok(state.rendered)
}

/// Call the value's `iterator()` into a temp of the walk's iterator type,
/// dispatched as a written `c.iterator()` is. The value is lent, or handed
/// over as a funded copy when the `iterator()` body keeps its receiver.
fn start_iterator(
    ctx: &mut LoweringContext,
    shape: &WalkedShape,
    receiver: Place,
    span: Span,
) -> Result<Local, LoweringError> {
    let iterator = ctx.push_temp(shape.walked.walk.iterator.clone(), span);
    let call = HeldReceiverCall {
        receiver_ty: &shape.ty,
        method_name: ITERATOR_METHOD_NAME,
        args: vec![Operand::Copy(receiver)],
        written_receiver: None,
    };
    emit_held_receiver_method_call(ctx, call, &Place::new(iterator), span)?;
    Ok(iterator)
}

/// Append `, ` before every element but the first.
fn append_separator(ctx: &mut LoweringContext, state: &WalkState, span: Span) {
    let separator = ctx.new_basic_block();
    let entry = ctx.new_basic_block();
    let first = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let test = Rvalue::BinaryOp(
        BinOp::Eq,
        Box::new(Operand::Copy(Place::new(state.count))),
        Box::new(int_constant(0, span)),
    );
    assign(ctx, first, test, span);
    branch(ctx, first, (entry, separator), span);
    ctx.set_current_block(separator);
    append_text(ctx, state, ", ", span);
    goto(ctx, entry, span);
    ctx.set_current_block(entry);
}

/// Append the element `next` handed back in the optional `element` and, when
/// the iterator implements `Entries`, `: ` and the value `value()` hands back
/// for it.
fn append_entry(
    ctx: &mut LoweringContext,
    state: &WalkState,
    element: Local,
    span: Span,
    render_element: ValueRenderer,
) -> Result<(), LoweringError> {
    let element_ty = state.walked.element.clone();
    append_rendered(
        ctx,
        state,
        (payload_of(element), &element_ty),
        span,
        render_element,
    )?;
    let Some(value_ty) = state.walked.walk.entries.clone() else {
        return Ok(());
    };
    let method = (ENTRY_VALUE_METHOD_NAME, value_ty.clone());
    let value = call_iterator_method(ctx, &state.walked.walk, state.iterator, method, &span)?;
    let present = ctx.new_basic_block();
    let done = ctx.new_basic_block();
    switch_on_presence(ctx, value, (present, done), &span);
    ctx.set_current_block(present);
    append_text(ctx, state, ": ", span);
    append_rendered(
        ctx,
        state,
        (payload_of(value), &value_ty),
        span,
        render_element,
    )?;
    goto(ctx, done, span);
    ctx.set_current_block(done);
    release(ctx, value, span);
    Ok(())
}

/// Read `source`, of type `ty`, into a temp of its own, render it and append
/// the rendering, releasing both.
///
/// The temp is what keeps the payload read at its own type: a projected place
/// is read at its base local's type, which is the optional's.
fn append_rendered(
    ctx: &mut LoweringContext,
    state: &WalkState,
    (source, ty): (Operand, &Type),
    span: Span,
    render_element: ValueRenderer,
) -> Result<(), LoweringError> {
    let held = ctx.push_temp(ty.clone(), span);
    assign(ctx, held, Rvalue::Use(source), span);
    let rendered = render_element(ctx, &ty.kind, Operand::Copy(Place::new(held)), span)?;
    append_in_place(ctx, state.rendered, rendered, span);
    ctx.emit_temp_drop(rendered, state.watermark, span);
    ctx.emit_temp_drop(held, state.watermark, span);
    Ok(())
}

/// Append the literal `text` to the rendering.
fn append_text(ctx: &mut LoweringContext, state: &WalkState, text: &str, span: Span) {
    let piece = emit_string_literal(ctx, text, span);
    append_in_place(ctx, state.rendered, piece, span);
    ctx.emit_temp_drop(piece, state.watermark, span);
}

/// Count one more element shown.
fn advance(ctx: &mut LoweringContext, state: &WalkState, span: Span) {
    let next = Rvalue::BinaryOp(
        BinOp::Add,
        Box::new(Operand::Copy(Place::new(state.count))),
        Box::new(int_constant(1, span)),
    );
    assign(ctx, state.count, next, span);
}

/// End the optional `optional`'s life, which releases what it holds.
fn release(ctx: &mut LoweringContext, optional: Local, span: Span) {
    crate::mir::lowering::iterator_loop::release_temp(ctx, optional, &span);
}
