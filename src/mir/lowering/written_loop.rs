// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a `for` loop whose body writes through its binding: the
//! binding is the element slot the loop is at, so `for row in g: row.sort()`
//! sorts the rows of `g`.
//!
//! The type checker decides which loops are written
//! ([`crate::type_checker::body_writes::LoopWrites::writes`]) and which place
//! each walks ([`crate::type_checker::loop_places::LoopPlaces`]); this module
//! only reads both answers. Such a loop holds the path to the collection it
//! walks — the binding the path starts at and a held copy of every index on
//! it — and never a copy of the collection. Its element binding has no local
//! of its own: every mention of it reads or writes `path[index]`
//! ([`LoweringContext::element_slot`]). A read sees the element as it
//! stands; a write makes every value on the path the program's own first,
//! outermost first, as the indexed path written out would, so a value
//! another name shares is copied and that name keeps what it held.
//!
//! While a loop writes through its binding the checker refuses every write
//! that changes the length of the collection it walks or replaces it, so the
//! length is read once, before the first pass.
//!
//! A loop that only reads its binding, and a loop over a map's values, keeps
//! a binding of its own holding a copy of each element
//! ([`super::loops`]).

use crate::ast::expression::Expression;
use crate::ast::statement::Statement;
use crate::ast::{Type, TypeKind, VariableDeclaration};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{Local, Operand, Place, Rvalue};
use crate::type_checker::context::ForVariable;
use crate::type_checker::loop_places::{LoopPlace, RootKind};
use crate::type_checker::writable_places::PlaceStep;

use super::expression::unshare::{lower_iterated_path, ElementPath};
use super::loops::{
    assign, branch_while_below, emit_loop_increment, emit_secondary_loop_var,
    lower_branch_into_join, resolve_loop_elem_type, start_index,
};
use super::{lower_statement, LoweringContext};

/// The declarations, the iterable and the body of a `for` statement.
type ForParts<'a> = (&'a [VariableDeclaration], &'a Expression, &'a Statement);

/// Lowers the `for` statement `statement`, made of `parts`, over the element
/// slots of the collection it walks when its body writes through its
/// binding, and answers whether it did; false, with nothing emitted, for
/// any other loop.
pub(super) fn lower_for_over_element_slots(
    ctx: &mut LoweringContext,
    statement: usize,
    (decls, iterable, body): ForParts<'_>,
    span: &Span,
) -> Result<bool, LoweringError> {
    let Some(element) = decls.first() else {
        return Ok(false);
    };
    if !walks_element_slots(ctx, statement) {
        return Ok(false);
    }
    let Some(collection) = lower_iterated_path(ctx, iterable)? else {
        return Ok(false);
    };
    ctx.push_scope();
    let index_ty = Type::new(TypeKind::Int, *span);
    let iterable_ty = ctx.recorded_type(iterable.id);
    let element_ty = resolve_loop_elem_type(ctx, span, &iterable_ty);
    let secondary =
        (decls.get(1)).map(|decl| ctx.push_local(decl.name.clone(), index_ty.clone(), *span));
    let length = read_length(ctx, &collection, span);
    let index = start_index(ctx, &index_ty, span);
    if let Some(decl) = ctx.body.local_decls.get_mut(index.0) {
        decl.is_walking_index = true;
    }
    let pass = SlotPass {
        name: &element.name,
        slot: collection.element(index, element_ty),
        secondary: secondary.map(|local| (local, index)),
    };
    emit_slot_loop(ctx, (index, length), pass, body, span)?;
    ctx.pop_scope(*span);
    Ok(true)
}

/// Emits the loop's blocks: a header running a pass while `index` is below
/// `length`, the pass, and the increment going back to the header, leaving
/// the block the loop exits to current.
fn emit_slot_loop(
    ctx: &mut LoweringContext,
    (index, length): (Local, Local),
    pass: SlotPass<'_>,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    let header_bb = ctx.new_basic_block();
    let body_bb = ctx.new_basic_block();
    let increment_bb = ctx.new_basic_block();
    let exit_bb = ctx.new_basic_block();
    super::loops::goto(ctx, header_bb, span);
    ctx.set_current_block(header_bb);
    branch_while_below(ctx, (index, length), (body_bb, exit_bb), span);

    ctx.enter_loop(exit_bb, increment_bb);
    ctx.set_current_block(body_bb);
    lower_slot_pass(ctx, pass, body, span)?;
    lower_branch_into_join(ctx, None, increment_bb, *span)?;
    ctx.exit_loop();

    ctx.set_current_block(increment_bb);
    let index_ty = Type::new(TypeKind::Int, *span);
    emit_loop_increment(ctx, index, &index_ty, header_bb, span);
    ctx.set_current_block(exit_bb);
    Ok(())
}

/// Whether the `for` statement `statement` walks the element slots of a
/// list or an array its body writes through its binding: the checker found
/// the binding written, and its place a path of fields and elements from a
/// binding a write may go through. Device code holds no counts and is
/// lowered as before.
fn walks_element_slots(ctx: &LoweringContext, statement: usize) -> bool {
    let checker = ctx.type_checker;
    if ctx.body.is_gpu() || !checker.loop_writes.writes(statement) {
        return false;
    }
    let places = &checker.loop_places;
    if !matches!(places.place(statement), Some(LoopPlace::Addressable(_))) {
        return false;
    }
    let element = ForVariable {
        statement,
        position: 0,
    };
    places.resolve(element).is_ok_and(|place| {
        let is_constant = place.root.kind == RootKind::Constant;
        !is_constant && !place.steps.contains(&PlaceStep::Entry)
    })
}

/// One pass of a loop over element slots: the binding's name, the slot it
/// names in this pass, and the second binding with the index it copies.
struct SlotPass<'a> {
    name: &'a str,
    slot: ElementPath,
    secondary: Option<(Local, Local)>,
}

/// Lowers one pass of the loop: binds the element binding's name to the
/// slot, copies the index into the second binding, then runs the body in a
/// scope of its own.
fn lower_slot_pass(
    ctx: &mut LoweringContext,
    pass: SlotPass<'_>,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    let previous = ctx.bind_element_slot(pass.name, pass.slot);
    if let Some((secondary, index)) = pass.secondary {
        emit_secondary_loop_var(ctx, secondary, index, span);
    }
    let lowered = lower_statement(ctx, body);
    ctx.unbind_element_slot(pass.name, previous);
    lowered?;
    ctx.pop_scope(*span);
    Ok(())
}

/// Reads the length of the collection `collection` names into a new local.
///
/// A length is read off the local a place starts at, so a collection reached
/// through a field or an element is read into a temp first, which the loop's
/// scope releases.
fn read_length(ctx: &mut LoweringContext, collection: &ElementPath, span: &Span) -> Local {
    let place = collection.place();
    let read = if place.projection.is_empty() {
        place
    } else {
        let held = ctx.push_temp(collection.ty().clone(), *span);
        assign(ctx, held, Rvalue::Use(Operand::Copy(place)), span);
        ctx.register_scope_temp(held);
        Place::new(held)
    };
    let length = ctx.push_temp(Type::new(TypeKind::Int, *span), *span);
    assign(ctx, length, Rvalue::Len(read), span);
    length
}
