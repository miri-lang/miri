// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The element ABI: how a call hands a collection one of its elements.
//!
//! A call that stores or looks up an element is lowered with the element as
//! one argument, which is how reference counting and verification read it: the
//! element is a value the container takes or borrows. The runtime entry point
//! takes that argument as two — the address of the element's bytes and the
//! number of those bytes that are the element — for every collection and every
//! element width. This pass spells that expansion in MIR, so no backend has to
//! know which arguments are elements or how wide each one is.
//!
//! An element the entry point writes over is the caller's place, an `out`
//! argument, and the address handed for it is where the runtime writes: the
//! address of its bytes when it is held as them, and otherwise the place
//! itself passed `out`, which the backend hands over as a slot it reads back.
//!
//! A call that hands an element back is lowered with the element as its
//! result. The runtime entry point instead writes the element into storage the
//! caller names — again an address and a byte count, appended after its other
//! arguments — and returns nothing, so an element of any width arrives whole
//! and at its own width. This pass spells that too: the destination becomes an
//! `out` argument, or the address of the bytes of the value it is held as.
//!
//! The positions come from the callee's record,
//! [`RuntimeEffect::element_positions`] and
//! [`RuntimeEffect::returns_element_value`]; the width from
//! [`crate::type_checker::element_layout::element_layout`], read against the
//! body's own layout scope.
//! The pass runs after reference counting, which has already accounted for the
//! element as the value it is.

use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::place_type::PlaceTypes;
use crate::mir::{
    ArgMode, BasicBlock, BasicBlockData, Body, Constant, Local, LocalDecl, MirType, Operand, Place,
    Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
pub use crate::type_checker::element_layout::{element_layout, ElementLayout};

/// Rewrite every element argument in `body` into its address and byte count,
/// and every element result into caller storage the runtime writes.
///
/// An element that cannot be sized — a projection reaching a type this pass
/// cannot read — is reported rather than guessed at.
pub fn pass_elements_by_address(body: &mut Body) -> Result<(), String> {
    for block in 0..body.basic_blocks.len() {
        pass_element_arguments(body, block)?;
        return_element_through_storage(body, block)?;
    }
    Ok(())
}

/// Expand each element argument of the call ending `block` into its address
/// and byte count.
fn pass_element_arguments(body: &mut Body, block: usize) -> Result<(), String> {
    let Some(call) = element_call(body, block) else {
        return Ok(());
    };
    let span = call.span;
    let mut expanded = Vec::with_capacity(call.args.len() + call.positions.len());
    let mut modes = Vec::new();
    for (index, arg) in call.args.into_iter().enumerate() {
        if !call.positions.contains(&index) {
            expanded.push(arg);
            continue;
        }
        let (address, payload) = if call.overwritten.contains(&index) {
            let (address, payload, mode) = overwritten_place(body, block, arg, span)?;
            modes.push((index, mode));
            (address, payload)
        } else if call.stored.contains(&index) {
            let arg = copy_stored_element(body, block, arg, span);
            element_address(body, block, arg, span)?
        } else {
            element_address(body, block, arg, span)?
        };
        expanded.push(address);
        expanded.push(payload);
    }
    replace_call_args(body, block, expanded, (&call.positions, &modes));
    Ok(())
}

/// What [`element_call`] finds of a call taking an element: the element
/// positions, the stored and the overwritten ones among them, the arguments
/// and the call's span.
struct ElementCall {
    positions: Vec<usize>,
    stored: Vec<usize>,
    overwritten: Vec<usize>,
    args: Vec<Operand>,
    span: Span,
}

/// What the call ending `block` hands as elements, when it calls a runtime
/// entry point that takes one.
fn element_call(body: &Body, block: usize) -> Option<ElementCall> {
    let terminator = body.basic_blocks[block].terminator.as_ref()?;
    let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
        return None;
    };
    let effect = func.called_runtime_effect()?;
    let positions = effect.element_positions();
    if positions.is_empty() {
        return None;
    }
    let overwritten = (positions.iter().copied())
        .filter(|&position| effect.overwrites(position))
        .collect();
    Some(ElementCall {
        positions,
        stored: effect.stored_positions(),
        overwritten,
        args: args.clone(),
        span: terminator.span,
    })
}

/// How the caller's place `arg` an entry point writes over is handed to it:
/// the argument standing for its address, its byte count, and the mode the
/// argument is passed under.
///
/// The place is an `out` argument, which is always a whole local. Held as its
/// bytes, it is handed as the address of those bytes, which the runtime
/// writes in place. Held in a register, it is handed as itself, passed `out`:
/// the backend passes the address of a slot holding its value and reads the
/// slot back once the call returns. The address of a register-held local
/// would name a copy the runtime's write never reaches.
fn overwritten_place(
    body: &mut Body,
    block: usize,
    arg: Operand,
    span: Span,
) -> Result<(Operand, Operand, ArgMode), String> {
    let place = match arg {
        Operand::Copy(place) | Operand::Move(place) if place.projection.is_empty() => place,
        other => {
            return Err(format!(
                "the runtime writes the element {other}, which is not a whole local"
            ))
        }
    };
    let kind = &body.local_decls[place.local.0].ty.kind;
    let payload = byte_count(element_layout(kind, body.layout_scope()).payload, span);
    if body.value_layout(kind).is_none() {
        return Ok((Operand::Copy(place), payload, ArgMode::Out));
    }
    let address = body.new_local(LocalDecl::new(Type::new(TypeKind::RawPtr, span), span));
    push_assign(body, block, Place::new(address), Rvalue::Ref(place), span);
    Ok((
        Operand::Copy(Place::new(address)),
        payload,
        ArgMode::Borrowed,
    ))
}

/// The element a container keeps, read into a slot of its own when it is a
/// place of the body.
///
/// The address the entry point is handed then names a slot only the call
/// reads, never a local or a field the body goes on to use: a local whose
/// address is taken is one every later analysis must treat as written through
/// that address, so a loop counter stored in a list would stop proving the
/// indexes it guards. The copy is the element's bytes, read once; reference
/// counting has already funded the reference the container keeps. A place
/// whose type cannot be read is handed over as it is.
fn copy_stored_element(body: &mut Body, block: usize, arg: Operand, span: Span) -> Operand {
    let Some(place) = arg.place() else {
        return arg;
    };
    let ty = if place.projection.is_empty() {
        Some(body.local_decls[place.local.0].ty.clone())
    } else {
        PlaceTypes::of(body).declared(place)
    };
    let Some(ty) = ty else {
        return arg;
    };
    let slot = body.new_local(LocalDecl::new(ty, span));
    let read = Rvalue::Use(Operand::Copy(place.clone()));
    push_assign(body, block, Place::new(slot), read, span);
    Operand::Copy(Place::new(slot))
}

/// Whether the call `kind` hands `address` to a runtime entry point as the
/// address of an element argument: one this pass spelled as an address and a
/// byte count.
///
/// The entry point copies the element's bytes out during the call and never
/// writes them, so the place whose address was taken is only read. A place
/// the entry point overwrites ([`RuntimeEffect::overwrites`]) is written
/// through its address, so its address is never one this answers for.
pub fn reads_element_through(kind: &TerminatorKind, address: Local) -> bool {
    let TerminatorKind::Call { func, args, .. } = kind else {
        return false;
    };
    let Some(effect) = func.called_runtime_effect() else {
        return false;
    };
    let is_address = |arg: &Operand| {
        matches!(arg, Operand::Copy(place) | Operand::Move(place)
            if place.local == address && place.projection.is_empty())
    };
    expanded_element_positions(effect)
        .filter(|&(declared, _)| !effect.overwrites(declared))
        .any(|(_, position)| args.get(position).is_some_and(is_address))
}

/// The declared position of each element of a call to the entry point doing
/// `effect`, with the position of its address in the expanded arguments:
/// every element before it gained a byte count after it.
fn expanded_element_positions(effect: &RuntimeEffect) -> impl Iterator<Item = (usize, usize)> {
    (effect.element_positions().into_iter())
        .enumerate()
        .map(|(earlier, position)| (position, position + earlier))
}

/// The position each of the `passed` arguments of a call to the entry point
/// doing `effect`, as the element and closure ABIs spell it, had before they
/// did: `None` for an element's byte count, for a closure's trampoline and
/// for the storage an element result is written to, which the passes added.
/// How many words each declared parameter travels as is
/// [`crate::runtime_fns::param_abi`]'s answer.
pub fn declared_positions(effect: &RuntimeEffect, passed: usize) -> Vec<Option<usize>> {
    let storage = if effect.returns_element_value() { 2 } else { 0 };
    let mut positions = Vec::with_capacity(passed);
    let mut position = 0;
    while positions.len() + storage < passed {
        positions.push(Some(position));
        let words = crate::runtime_fns::param_abi(effect, position).words();
        positions.extend((1..words).map(|_| None));
        position += 1;
    }
    positions.resize(passed, None);
    positions
}

/// Install `expanded` as the arguments of the call ending `block`, widening its
/// per-argument metadata to match: each element position gained one argument
/// after it, which is passed borrowed and carries no device handle, and an
/// overwritten place is passed under the mode `modes` gives it.
fn replace_call_args(
    body: &mut Body,
    block: usize,
    expanded: Vec<Operand>,
    (positions, modes): (&[usize], &[(usize, ArgMode)]),
) {
    let Some(terminator) = body.basic_blocks[block].terminator.as_mut() else {
        return;
    };
    let TerminatorKind::Call {
        args,
        arg_modes,
        arg_handles,
        ..
    } = &mut terminator.kind
    else {
        return;
    };
    for &(position, mode) in modes {
        if let Some(recorded) = arg_modes.get_mut(position) {
            *recorded = mode;
        }
    }
    for &position in positions.iter().rev() {
        if position < arg_modes.len() {
            arg_modes.insert(position + 1, ArgMode::Borrowed);
        }
        if position < arg_handles.len() {
            arg_handles.insert(position + 1, None);
        }
    }
    *args = expanded;
}

/// The address of the element `arg` and the byte count to read from it,
/// taking the address in `block` when the element is a value.
///
/// A collection method's shared body declares its element at the bare type
/// parameter, whose layout here is a value word. That body is reached only by
/// elements that are one: every other element type gets a body of its own,
/// compiled at the instantiation's element type.
fn element_address(
    body: &mut Body,
    block: usize,
    arg: Operand,
    span: Span,
) -> Result<(Operand, Operand), String> {
    let layout = argument_layout(body, &arg)?;
    let payload = byte_count(layout.payload, span);
    let place = match arg {
        Operand::Copy(place) | Operand::Move(place) => place,
        Operand::Constant(constant) => {
            let temp = body.new_local(LocalDecl::new(constant.ty.clone(), span));
            let value = Rvalue::Use(Operand::Constant(constant));
            push_assign(body, block, Place::new(temp), value, span);
            Place::new(temp)
        }
        Operand::Function(function) => {
            return Err(format!(
                "the function {} cannot be passed as a collection element",
                function.symbol
            ));
        }
    };
    let address = body.new_local(LocalDecl::new(Type::new(TypeKind::RawPtr, span), span));
    push_assign(body, block, Place::new(address), Rvalue::Ref(place), span);
    Ok((Operand::Copy(Place::new(address)), payload))
}

/// The layout of the element an argument carries.
///
/// A local or a constant is sized by its declared type. A projected place — a
/// field or an element read straight into the call — is sized by the type its
/// projection reaches.
fn argument_layout(body: &Body, arg: &Operand) -> Result<ElementLayout, String> {
    match arg {
        Operand::Copy(place) | Operand::Move(place) if place.projection.is_empty() => {
            Ok(element_layout(
                &body.local_decls[place.local.0].ty.kind,
                body.layout_scope(),
            ))
        }
        Operand::Constant(constant) => Ok(element_layout(&constant.ty.kind, body.layout_scope())),
        Operand::Function(function) => Ok(element_layout(&function.ty.kind, body.layout_scope())),
        Operand::Copy(place) | Operand::Move(place) => {
            if let Some(value) = projected_value(body, place) {
                return Ok(element_layout(&value, body.layout_scope()));
            }
            let reached = arg.ty_projected(body).ok_or_else(|| {
                format!("the collection element {place} reaches a type this pass cannot size")
            })?;
            Ok(projected_layout(body, &reached))
        }
    }
}

/// The type of the value held as its bytes that the projected `place`
/// reaches, or `None` when it reaches anything else.
fn projected_value(body: &Body, place: &Place) -> Option<TypeKind> {
    let declared = PlaceTypes::of(body).declared(place)?;
    body.value_layout(&declared.kind)?;
    Some(declared.kind)
}

/// The layout of an element whose type is known only as the MIR type a
/// projection reaches: a scalar, or a value word.
fn projected_layout(body: &Body, reached: &MirType) -> ElementLayout {
    element_layout(
        &register_scalar(reached).unwrap_or(TypeKind::RawPtr),
        body.layout_scope(),
    )
}

/// The scalar type a value of MIR type `reached` is held as in one register,
/// or `None` for anything held as a reference or laid out inline.
fn register_scalar(reached: &MirType) -> Option<TypeKind> {
    let scalar = match reached {
        MirType::I8 => TypeKind::I8,
        MirType::I16 => TypeKind::I16,
        MirType::I32 => TypeKind::I32,
        MirType::I64 => TypeKind::I64,
        MirType::I128 => TypeKind::I128,
        MirType::U8 => TypeKind::U8,
        MirType::U16 => TypeKind::U16,
        MirType::U32 => TypeKind::U32,
        MirType::U64 => TypeKind::U64,
        MirType::U128 => TypeKind::U128,
        MirType::F32 => TypeKind::F32,
        MirType::F16 => TypeKind::F16,
        MirType::F64 => TypeKind::F64,
        MirType::Int => TypeKind::Int,
        MirType::Float => TypeKind::Float,
        MirType::Boolean => TypeKind::Boolean,
        MirType::Void
        | MirType::Identifier
        | MirType::RawPtr
        | MirType::Error
        | MirType::String
        | MirType::List(_)
        | MirType::Array(_)
        | MirType::Map(_, _)
        | MirType::Set(_)
        | MirType::Tuple(_)
        | MirType::Result(_, _)
        | MirType::Option(_)
        | MirType::Future(_)
        | MirType::Custom(_)
        | MirType::Function
        | MirType::Generic
        | MirType::Unknown => return None,
    };
    Some(scalar)
}

/// Append `place = rvalue` to the statements of `block`, ahead of its call.
fn push_assign(body: &mut Body, block: usize, place: Place, rvalue: Rvalue, span: Span) {
    body.basic_blocks[block].statements.push(Statement {
        kind: StatementKind::Assign(place, rvalue),
        span,
    });
}

/// The pointer-sized count of an element's bytes, as the call passes it.
fn byte_count(bytes: i64, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: Literal::Integer(IntegerLiteral::I64(bytes)),
    }))
}

/// Route the element the call ending `block` hands back into storage the
/// runtime writes, when the call is to an entry point that hands one back.
///
/// The call gains two trailing arguments — where the element goes and how many
/// bytes it is there — and its result becomes nothing. A destination held in
/// one register is itself the `out` argument. A value held as its bytes hands
/// over the address of those bytes. Anything else — a reference, or a
/// destination reached through a projection — is written into a fresh
/// register-sized slot that the destination is assigned from once the call
/// returns.
fn return_element_through_storage(body: &mut Body, block: usize) -> Result<(), String> {
    let Some((destination, target, span)) = element_returning_call(body, block) else {
        return Ok(());
    };
    let kind = destination_kind(body, &destination)?;
    let layout = element_layout(&kind, body.layout_scope());
    let (storage, is_out) = if body.value_layout(&kind).is_some() {
        (
            value_storage(body, block, (destination, target), &kind, span),
            false,
        )
    } else if destination.projection.is_empty() && register_scalar_kind(&kind) {
        (destination, true)
    } else {
        let slot_kind = if register_scalar_kind(&kind) {
            kind
        } else {
            TypeKind::Int
        };
        let slot = Place::new(body.new_local(LocalDecl::new(Type::new(slot_kind, span), span)));
        if let Some(target) = target {
            assign_after_call(body, block, target, destination, slot.clone(), span);
        }
        (slot, true)
    };
    let nothing = body.new_local(LocalDecl::new(Type::new(TypeKind::Void, span), span));
    append_result_storage(
        body,
        block,
        storage,
        is_out,
        byte_count(layout.payload, span),
    );
    set_call_destination(body, block, Place::new(nothing));
    Ok(())
}

/// The address the runtime writes an element held as its bytes into, taken
/// in `block` ahead of the call: the destination's own bytes when it is a
/// whole local, otherwise a value local of `kind` the destination is assigned
/// from once the call returns.
fn value_storage(
    body: &mut Body,
    block: usize,
    (destination, target): (Place, Option<BasicBlock>),
    kind: &TypeKind,
    span: Span,
) -> Place {
    let bytes = if destination.projection.is_empty() {
        destination
    } else {
        let slot = Place::new(body.new_local(LocalDecl::new(Type::new(kind.clone(), span), span)));
        if let Some(target) = target {
            assign_after_call(body, block, target, destination, slot.clone(), span);
        }
        slot
    };
    let address = body.new_local(LocalDecl::new(Type::new(TypeKind::RawPtr, span), span));
    push_assign(body, block, Place::new(address), Rvalue::Ref(bytes), span);
    Place::new(address)
}

/// The destination, successor and span of the call ending `block`, when it
/// calls a runtime entry point that hands an element back.
fn element_returning_call(body: &Body, block: usize) -> Option<(Place, Option<BasicBlock>, Span)> {
    let terminator = body.basic_blocks[block].terminator.as_ref()?;
    let TerminatorKind::Call {
        func,
        destination,
        target,
        ..
    } = &terminator.kind
    else {
        return None;
    };
    if !func.called_runtime_effect()?.returns_element_value() {
        return None;
    }
    Some((destination.clone(), *target, terminator.span))
}

/// The type of the element a call's destination receives.
///
/// A whole local answers with its declared type; a projected destination with
/// the value held as its bytes or the scalar its projection reaches, or a
/// value word for anything held by reference.
fn destination_kind(body: &Body, destination: &Place) -> Result<TypeKind, String> {
    if destination.projection.is_empty() {
        return Ok(body.local_decls[destination.local.0].ty.kind.clone());
    }
    if let Some(value) = projected_value(body, destination) {
        return Ok(value);
    }
    let reached = Operand::Copy(destination.clone())
        .ty_projected(body)
        .ok_or_else(|| {
            format!(
                "the collection element result {destination} reaches a type this pass cannot size"
            )
        })?;
    Ok(register_scalar(&reached).unwrap_or(TypeKind::Int))
}

/// Whether a value of type `kind` is one scalar held in one register.
fn register_scalar_kind(kind: &TypeKind) -> bool {
    register_scalar(&MirType::from_type_kind(kind)).is_some()
}

/// Route the call ending `block` through a new block that assigns
/// `destination` from `slot` before continuing to `target`.
fn assign_after_call(
    body: &mut Body,
    block: usize,
    target: BasicBlock,
    destination: Place,
    slot: Place,
    span: Span,
) {
    let mut copy =
        BasicBlockData::new(Some(Terminator::new(TerminatorKind::Goto { target }, span)));
    copy.statements.push(Statement {
        kind: StatementKind::Assign(destination, Rvalue::Use(Operand::Copy(slot))),
        span,
    });
    let copy_block = BasicBlock(body.basic_blocks.len());
    body.basic_blocks.push(copy);
    body.cfg_changed();
    if let Some(Terminator {
        kind: TerminatorKind::Call { target, .. },
        ..
    }) = body.basic_blocks[block].terminator.as_mut()
    {
        *target = Some(copy_block);
    }
}

/// Append the result storage and its byte count as the last two arguments of
/// the call ending `block`, marking the storage `out` when the call writes it
/// back into a register-held place.
fn append_result_storage(
    body: &mut Body,
    block: usize,
    storage: Place,
    is_out: bool,
    payload: Operand,
) {
    let Some(Terminator {
        kind: TerminatorKind::Call {
            args, arg_modes, ..
        },
        ..
    }) = body.basic_blocks[block].terminator.as_mut()
    else {
        return;
    };
    if is_out {
        arg_modes.resize(args.len(), ArgMode::Borrowed);
        arg_modes.extend([ArgMode::Out, ArgMode::Borrowed]);
    }
    args.push(Operand::Copy(storage));
    args.push(payload);
}

/// Make `place` the destination of the call ending `block`.
fn set_call_destination(body: &mut Body, block: usize, place: Place) {
    if let Some(Terminator {
        kind: TerminatorKind::Call { destination, .. },
        ..
    }) = body.basic_blocks[block].terminator.as_mut()
    {
        *destination = place;
    }
}
