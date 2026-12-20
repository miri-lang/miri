// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a `for` loop whose body writes through its binding: the
//! binding is the element slot the loop is at, so `for row in g: row.sort()`
//! sorts the rows of `g`.
//!
//! The type checker decides which loops bind the element slot
//! ([`crate::type_checker::body_writes::LoopWrites::binds_slot`]), the same
//! verdict its refusals of a change to the walked place read, and which
//! place each walks ([`crate::type_checker::loop_places::LoopPlaces`]); this
//! module only reads both answers. Such a loop holds the path to the collection it
//! walks — the binding the path starts at and a held copy of every index on
//! it — and never a copy of the collection. Its element binding has no local
//! of its own: every mention of it reads or writes `path[index]`
//! ([`super::context::NameBinding::ElementSlot`]). A read sees the element as it
//! stands; a write makes every value on the path the program's own first,
//! outermost first, as the indexed path written out would, so a value
//! another name shares is copied and that name keeps what it held.
//!
//! While a loop writes through its binding the checker refuses every write
//! in its body that changes the length of the collection it walks or
//! replaces it, as that body names it. A class instance is shared by every
//! name holding it, so a write through another name, or a call handed one,
//! can still change the collection; the length is therefore read in the
//! loop's header on every pass, as a loop by position reads it, and a pass
//! that proves the collection unchanged around the loop hoists the read.
//!
//! A loop that only reads its binding, and a loop over a map's values, keeps
//! a binding of its own holding a copy of each element
//! ([`super::loops`]).

use crate::ast::expression::Expression;
use crate::ast::statement::Statement;
use crate::ast::{Type, TypeKind, VariableDeclaration};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{Local, Operand, Place, Rvalue};

use super::context::NameBinding;
use super::expression::unshare::{lower_iterated_path, ElementPath};
use super::loops::{
    assign, branch_while_below, emit_loop_increment, emit_secondary_loop_var,
    lower_branch_into_join, resolve_loop_elem_type, set_to_zero,
};
use super::{lower_statement, LoweringContext};
use std::rc::Rc;

/// The declarations, the iterable and the body of a `for` statement.
type ForParts<'a> = (&'a [VariableDeclaration], &'a Expression, &'a Statement);

/// Lowers the `for` statement `statement`, made of `parts`, over the element
/// slots of the collection it walks when the type checker binds its binding
/// to the slot, and answers whether it did; false, with nothing emitted, for
/// any other loop.
pub(super) fn lower_for_over_element_slots(
    ctx: &mut LoweringContext,
    statement: usize,
    (decls, iterable, body): ForParts<'_>,
    span: &Span,
) -> Result<bool, LoweringError> {
    if ctx.body.is_gpu() || !ctx.type_checker.loops.binds_slot(statement) {
        return Ok(false);
    }
    let element = decls.first().ok_or_else(|| {
        LoweringError::internal(
            DiagnosticCode::MirValidationFailed,
            "a loop binding its element slot declares no binding".to_string(),
            *span,
        )
    })?;
    let collection = lower_iterated_path(ctx, iterable)?;
    ctx.push_scope();
    let index_ty = Type::new(TypeKind::Int, *span);
    let element_ty = resolve_loop_elem_type(ctx, span, &Some(collection.ty().clone()));
    let secondary =
        (decls.get(1)).map(|decl| ctx.push_local(decl.name.clone(), index_ty.clone(), *span));
    let index = ctx.push_walking_index(index_ty.clone(), *span);
    set_to_zero(ctx, index, &index_ty, span);
    let pass = SlotPass {
        name: &element.name,
        slot: collection.element(index, element_ty),
        secondary: secondary.map(|local| (local, index)),
    };
    emit_slot_loop(ctx, (index, &collection), pass, body, span)?;
    ctx.pop_scope(*span);
    Ok(true)
}

/// Emits the loop's blocks: a header reading the length of `collection` and
/// running a pass while `index` is below it, the pass, and the increment
/// going back to the header, leaving the block the loop exits to current.
fn emit_slot_loop(
    ctx: &mut LoweringContext,
    (index, collection): (Local, &ElementPath),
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
    let length = read_length(ctx, collection, span);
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

/// One pass of a loop over element slots: the binding's name, the slot it
/// names in this pass, and the second binding with the index it copies.
struct SlotPass<'a> {
    name: &'a str,
    slot: ElementPath,
    secondary: Option<(Local, Local)>,
}

/// Lowers one pass of the loop: binds the element binding's name to the
/// slot, copies the index into the second binding, then runs the body in a
/// scope of its own. The name is given back what it named before once that
/// scope has ended, so a binding the body declares of the same name is gone
/// by then.
fn lower_slot_pass(
    ctx: &mut LoweringContext,
    pass: SlotPass<'_>,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    let name: Rc<str> = Rc::from(pass.name);
    let previous = ctx.shadow_name(name.clone(), NameBinding::ElementSlot(pass.slot));
    ctx.push_scope();
    if let Some((secondary, index)) = pass.secondary {
        emit_secondary_loop_var(ctx, secondary, index, span);
    }
    let lowered = lower_statement(ctx, body);
    if lowered.is_ok() {
        ctx.pop_scope(*span);
    }
    ctx.restore_name(name, previous);
    lowered
}

/// Reads the length of the collection `collection` names into a new local.
///
/// A length is read off the local a place starts at, so a collection reached
/// through a field or an element is read into a temp first, whose storage
/// ends right after the read: it holds the collection for no longer than
/// the read itself.
fn read_length(ctx: &mut LoweringContext, collection: &ElementPath, span: &Span) -> Local {
    let place = collection.place();
    let length = ctx.push_temp(Type::new(TypeKind::Int, *span), *span);
    if place.projection.is_empty() {
        assign(ctx, length, Rvalue::Len(place), span);
        return length;
    }
    let held = ctx.push_temp(collection.ty().clone(), *span);
    assign(ctx, held, Rvalue::Use(Operand::Copy(place)), span);
    assign(ctx, length, Rvalue::Len(Place::new(held)), span);
    ctx.emit_managed_temp_dead(held, *span);
    length
}
