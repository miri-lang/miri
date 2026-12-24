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
//! ([`super::context::NameBinding::ElementSlot`]), and neither has a name a
//! destructured element binding binds: each names its part of the slot,
//! `path[index].0` for `a` in `for (a, b) in xs` (`variable.rs`
//! `bind_slot_part`). A read sees the element as it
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
//! A loop over a map whose body writes its value binding walks the map's
//! table slot by slot through the map's declared slot functions: each pass
//! binds the key binding to the key in the slot it is at, and the value
//! binding names the entry under that key, so a read looks the entry up and
//! a write is a store under the key, the map made the program's own first,
//! as `m[k] = v` is. A store under a key the map holds keeps every entry in
//! its slot, and a copy of a map keeps the slots of the original, so the
//! walk is unmoved by either; the checker refuses a write in the body that
//! adds or removes an entry.
//!
//! A loop that only reads its binding keeps a binding of its own holding a
//! copy of each element ([`super::loops`]).

use crate::ast::expression::Expression;
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::statement::Statement;
use crate::ast::{Type, TypeKind, VariableDeclaration};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{
    BasicBlock, BinOp, Constant, Discriminant, Local, Operand, Place, Rvalue, Terminator,
    TerminatorKind,
};
use crate::runtime_fns::rt;
use crate::type_checker::loop_places::LoopPlace;

use super::context::NameBinding;
use super::dispatch::{collection_slot_type, emit_call_terminator, ELEMENT_SLOT, MAP_VALUE_SLOT};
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
/// slots of the list or array it walks when the type checker binds its
/// binding to the slot, and answers whether it did; false, with nothing
/// emitted, for any other loop.
pub(super) fn lower_for_over_element_slots(
    ctx: &mut LoweringContext,
    statement: usize,
    parts: ForParts<'_>,
    span: &Span,
) -> Result<bool, LoweringError> {
    if !binds_slot(ctx, statement) {
        return Ok(false);
    }
    lower_slot_loop(ctx, parts, span, lower_for_over_elements)?;
    Ok(true)
}

/// Lowers the `for` statement `statement`, made of `parts`, over the entries
/// of the map it walks when the type checker binds its value binding to the
/// entry, and answers whether it did; false, with nothing emitted, for any
/// other loop.
pub(super) fn lower_for_over_entry_slots(
    ctx: &mut LoweringContext,
    statement: usize,
    parts: ForParts<'_>,
    span: &Span,
) -> Result<bool, LoweringError> {
    let walks_entries = matches!(
        ctx.type_checker.loops.places.place(statement),
        Some(LoopPlace::MapValue(_))
    );
    if !walks_entries || !binds_slot(ctx, statement) {
        return Ok(false);
    }
    lower_slot_loop(ctx, parts, span, lower_for_over_entries)?;
    Ok(true)
}

/// Whether the type checker binds the binding of the host `for` statement
/// `statement` to the slot it is at. Device code holds no path a write
/// could go along.
fn binds_slot(ctx: &LoweringContext, statement: usize) -> bool {
    !ctx.body.is_gpu() && ctx.type_checker.loops.binds_slot(statement)
}

/// Lowers the path to the collection the loop made of `parts` walks, then
/// the loop over it with `lower_loop`, in a scope of its own.
fn lower_slot_loop(
    ctx: &mut LoweringContext,
    (decls, iterable, body): ForParts<'_>,
    span: &Span,
    lower_loop: fn(&mut LoweringContext, SlotLoopParts<'_>, &Span) -> Result<(), LoweringError>,
) -> Result<(), LoweringError> {
    let collection = lower_iterated_path(ctx, iterable)?;
    ctx.push_scope();
    lower_loop(ctx, (decls, &collection, body), span)?;
    ctx.pop_scope(*span);
    Ok(())
}

/// The declarations, the lowered path to the walked collection and the body
/// of a loop binding its element slot.
type SlotLoopParts<'a> = (&'a [VariableDeclaration], &'a ElementPath, &'a Statement);

/// Lowers a loop over the element slots of the list or array `collection`:
/// the element binding names `collection[index]`, the second binding holds
/// a copy of the index.
fn lower_for_over_elements(
    ctx: &mut LoweringContext,
    (decls, collection, body): SlotLoopParts<'_>,
    span: &Span,
) -> Result<(), LoweringError> {
    let element = decls.first().ok_or_else(|| unbound_slot(span))?;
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
    emit_slot_loop(ctx, (index, collection), pass, body, span)
}

/// The internal error for a loop the type checker binds to its element slot
/// that declares no binding naming it.
fn unbound_slot(span: &Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirValidationFailed,
        "a loop binding its element slot declares no binding naming it".to_string(),
        *span,
    )
}

/// Lowers a loop over the entries of the map `map` whose value binding the
/// body writes: each pass binds the key binding to a key the map holds and
/// names the entry under it with the value binding, so a write through the
/// value binding is a store under that key.
///
/// The map is walked by the slot its table holds each entry in, asking the
/// map for the next occupied slot from one past the last. A store under a
/// key the map holds keeps every entry in its slot, and a copy of the map
/// keeps the slots of the original, so making the map the program's own in
/// the middle of the walk leaves the walk where it was; the checker refuses
/// every write in the body that adds or removes an entry.
fn lower_for_over_entries(
    ctx: &mut LoweringContext,
    (decls, map, body): SlotLoopParts<'_>,
    span: &Span,
) -> Result<(), LoweringError> {
    let (Some(key), Some(value)) = (decls.first(), decls.get(1)) else {
        return Err(unbound_slot(span));
    };
    let entry_ty =
        |slot| collection_slot_type(ctx, map.ty(), slot).ok_or_else(|| unbound_slot(span));
    let (key_ty, value_ty) = (entry_ty(ELEMENT_SLOT)?, entry_ty(MAP_VALUE_SLOT)?);
    let slot_ty = Type::new(TypeKind::Int, *span);
    let from = ctx.push_temp(slot_ty.clone(), *span);
    set_to_zero(ctx, from, &slot_ty, span);

    let header_bb = ctx.new_basic_block();
    let body_bb = ctx.new_basic_block();
    let increment_bb = ctx.new_basic_block();
    let exit_bb = ctx.new_basic_block();
    super::loops::goto(ctx, header_bb, span);
    ctx.set_current_block(header_bb);
    let found = ctx.push_temp(slot_ty.clone(), *span);
    emit_slot_call(ctx, rt::MAP_NEXT_SLOT, (map, from), found, span)?;
    branch_while_found(ctx, found, (body_bb, exit_bb), span);

    ctx.enter_loop(exit_bb, increment_bb);
    ctx.set_current_block(body_bb);
    assign(
        ctx,
        from,
        Rvalue::Use(Operand::Copy(Place::new(found))),
        span,
    );
    let pass = EntryPass {
        key: (&key.name, key_ty),
        value: (&value.name, value_ty),
        slot: found,
    };
    lower_entry_pass(ctx, map, pass, body, span)?;
    lower_branch_into_join(ctx, None, increment_bb, *span)?;
    ctx.exit_loop();

    ctx.set_current_block(increment_bb);
    emit_loop_increment(ctx, from, &slot_ty, header_bb, span);
    ctx.set_current_block(exit_bb);
    Ok(())
}

/// One pass of a loop over a map's entries: the key binding's name and
/// type, the value binding's name and type, and the local holding the slot
/// of the entry the pass is at.
struct EntryPass<'a> {
    key: (&'a str, Type),
    value: (&'a str, Type),
    slot: Local,
}

/// Lowers one pass of a loop over the entries of `map`: in a scope of its
/// own, binds the key binding to the key in the pass's slot, which the scope
/// releases at its end, and the value binding's name to the entry under that
/// key, then runs the body. The value binding's name is given back what it
/// named before once that scope has ended.
fn lower_entry_pass(
    ctx: &mut LoweringContext,
    map: &ElementPath,
    pass: EntryPass<'_>,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    let (key_name, key_ty) = pass.key;
    let (value_name, value_ty) = pass.value;
    ctx.push_scope();
    let key = ctx.push_local(key_name.to_string(), key_ty, *span);
    emit_slot_call(ctx, rt::MAP_KEY_IN_SLOT, (map, pass.slot), key, span)?;
    let name: Rc<str> = Rc::from(value_name);
    let entry = NameBinding::ElementSlot(map.entry(key, value_ty, *span));
    let previous = ctx.shadow_name(name.clone(), entry);
    let lowered = lower_statement(ctx, body);
    if lowered.is_ok() {
        ctx.pop_scope(*span);
    }
    ctx.restore_name(name, previous);
    lowered
}

/// Calls the map slot function `function` on the map `map` and the slot in
/// `slot`, its result landing in `destination`.
fn emit_slot_call(
    ctx: &mut LoweringContext,
    function: &str,
    (map, slot): (&ElementPath, Local),
    destination: Local,
    span: &Span,
) -> Result<(), LoweringError> {
    let callee = ctx.declared_runtime_operand(function, *span)?;
    let map_op = Operand::Copy(map.read_place(ctx, *span));
    let args = vec![map_op, Operand::Copy(Place::new(slot))];
    let destination = Place::new(destination);
    emit_call_terminator(
        ctx,
        callee,
        args,
        Vec::new(),
        Vec::new(),
        destination,
        *span,
    );
    Ok(())
}

/// Ends the header of a loop over a map's entries: a pass runs while the map
/// found an occupied slot, `found` holding no negative slot, and the loop
/// exits otherwise.
fn branch_while_found(
    ctx: &mut LoweringContext,
    found: Local,
    (body_bb, exit_bb): (BasicBlock, BasicBlock),
    span: &Span,
) {
    let zero = Operand::Constant(Box::new(Constant {
        span: *span,
        ty: Type::new(TypeKind::Int, *span),
        literal: Literal::Integer(IntegerLiteral::I64(0)),
    }));
    let is_found = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    let comparison = Rvalue::BinaryOp(
        BinOp::Ge,
        Box::new(Operand::Copy(Place::new(found))),
        Box::new(zero),
    );
    assign(ctx, is_found, comparison, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(is_found)),
            targets: vec![(Discriminant::bool_true(), body_bb)],
            otherwise: exit_bb,
        },
        *span,
    ));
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
    let place = collection.read_place(ctx, *span);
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
