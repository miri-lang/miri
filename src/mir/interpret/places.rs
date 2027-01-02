// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Where a place's value is held, and its reads and writes there.
//!
//! A place is walked from its local's slot one projection at a time, as
//! codegen walks it, keeping the address of the bytes that hold the value
//! reached so far:
//!
//! - a field of a value held as its bytes is that value's bytes at the
//!   field's offset;
//! - a field of a counted block is the block's payload at the field's
//!   offset, the block's address first read from where the value is held and
//!   checked live against the shadow;
//! - the payload of an optional held as its payload's own pointer is the
//!   optional's own word.
//!
//! Every offset is the MIR layout's (`payload_layout::field_layout`), and
//! every type reached is the place-type authority's (`PlaceTypes`).

use super::blocks::converted;
use super::frame::{self, Frame, POINTER};
use super::heap::offset_into;
use super::machine::{heap_trap, At, Machine, Trap};
use super::scalar::Value;
use crate::ast::types::{Type, TypeKind};
use crate::mir::option_layout::is_nullable_pointer_optional;
use crate::mir::place_type::PlaceTypes;
use crate::mir::type_facts::payload_layout::{
    field_layout, numbered_variant, variant_field_layout, word_of, Member, Word,
};
use crate::mir::{Body, Place, PlaceElem};
use crate::type_checker::context::TypeDefinition;

/// A place's storage: the address its value is held at, and its type.
pub(super) struct Held {
    pub(super) address: u64,
    pub(super) ty: Type,
}

impl Machine<'_> {
    /// Where the value `place` names is held.
    pub(super) fn held(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Held, Trap> {
        self.held_as(body, frame, place, None, at)
    }

    /// [`Self::held`], the place read at `reader` when the place-type
    /// authority gives its last projection no type: an enum's payload field,
    /// which the variant decides and which codegen reads at the width of the
    /// binding it fills.
    pub(super) fn held_as(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        reader: Option<&Type>,
        at: &At,
    ) -> Result<Held, Trap> {
        let types = PlaceTypes::of(body);
        let mut address = (frame.address(place.local))
            .ok_or_else(|| at.fault(format!("{place} names a local the body does not declare")))?;
        let mut ty = body.local_decls[place.local.0].ty.clone();
        let last = place.projection.len().saturating_sub(1);
        for (depth, elem) in place.projection.iter().enumerate() {
            let reached = Place {
                local: place.local,
                projection: place.projection[..=depth].to_vec(),
            };
            let index = match elem {
                PlaceElem::Field(index) => index,
                PlaceElem::Index(index, _) => {
                    // A receiver written without its arguments leaves its
                    // element to the reader, as it leaves an enum's payload.
                    let declared = (types.declared(&reached))
                        .or_else(|| reader.filter(|_| depth == last).cloned());
                    let collection = Place {
                        local: place.local,
                        projection: place.projection[..depth].to_vec(),
                    };
                    (address, ty) = self.element_address(
                        body,
                        frame,
                        (&collection, address, &ty, declared),
                        *index,
                        at,
                    )?;
                    continue;
                }
                PlaceElem::VariantField { variant, field } => {
                    self.check_held_variant(body, (address, &ty), *variant, at)?;
                    let placed = variant_field_layout(
                        &ty.kind,
                        (*variant, *field),
                        body.layout_scope(),
                        POINTER,
                    );
                    address = self.placed_address(body, (address, &ty), placed, at)?;
                    ty = (types.declared(&reached)).ok_or_else(|| {
                        at.fault(format!("{reached} has no type the body can read"))
                    })?;
                    continue;
                }
                PlaceElem::Deref => {
                    return Err(at.unsupported(&format!("the projection {elem:?} of {place}")))
                }
            };
            let owner = ty.clone();
            address = self.field_address(body, (address, &ty), *index, at)?;
            ty = match (
                types.declared(&reached),
                scalar_member(body, &owner, *index),
                reader,
            ) {
                (Some(declared), _, _) => declared,
                // A field the place types leave open (an enum's tag or
                // payload) that is one scalar in the layout is that scalar.
                (None, Some(scalar), _) => scalar,
                (None, None, Some(reader)) if depth == last => reader.clone(),
                (None, None, Some(_) | None) => {
                    return Err(at.fault(format!("{reached} has no type the body can read")))
                }
            };
        }
        Ok(Held { address, ty })
    }

    /// Traps unless the enum of type `ty` held at `address` holds the
    /// variant numbered `variant`, which a payload field of it is projected
    /// through: a field of any other variant overlays bytes this one lays
    /// out differently.
    fn check_held_variant(
        &self,
        body: &Body,
        (address, ty): (u64, &Type),
        variant: usize,
        at: &At,
    ) -> Result<(), Trap> {
        let held = self.held_tag(body, (address, ty), at)?;
        if held == i128::try_from(variant).ok() {
            return Ok(());
        }
        let name = |index: Option<usize>| {
            index
                .and_then(|index| variant_name(body, ty, index))
                .unwrap_or("an unknown variant")
                .to_string()
        };
        let held = name(held.and_then(|tag| usize::try_from(tag).ok()));
        Err(at.fault(format!(
            "a payload field of the variant `{}` of `{}` is projected, but the value holds the variant `{held}`",
            name(Some(variant)),
            ty.kind
        )))
    }

    /// The discriminant of the enum of type `ty` held at `address`.
    fn held_tag(
        &self,
        body: &Body,
        (address, ty): (u64, &Type),
        at: &At,
    ) -> Result<Option<i128>, Trap> {
        // An enum held as its bytes lays its tag out at its own width; a
        // counted block's first column is its tag word, as a release reads it.
        let tag_kind = match body.value_layout(&ty.kind) {
            Some(_) => {
                scalar_member(body, ty, 0)
                    .ok_or_else(|| at.fault(format!("`{}` has no tag the body can read", ty.kind)))?
                    .kind
            }
            None => TypeKind::Int,
        };
        let tag_address = self.field_address(body, (address, ty), 0, at)?;
        // SAFETY: `field_address` placed the tag inside the value held at
        // `address`, which the walk reached as readable storage.
        Ok(unsafe { frame::load(tag_address, &tag_kind, false) }.integer())
    }

    /// Where `place`, whose count a statement changes, is held.
    ///
    /// The statement names no type, and an enum's payload field that names no
    /// variant has none of its own: it is the payload of the variant the enum
    /// holds. A place nothing types is one counted word.
    pub(super) fn held_for_count(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Held, Trap> {
        let counted_word = Type::new(TypeKind::String, crate::error::syntax::Span::default());
        let held = self.held_as(body, frame, place, Some(&counted_word), at)?;
        let Some((PlaceElem::Field(index), reached)) = place.projection.split_last() else {
            return Ok(held);
        };
        let types = PlaceTypes::of(body);
        if types.declared(place).is_some() {
            return Ok(held);
        }
        let owner = Place {
            local: place.local,
            projection: reached.to_vec(),
        };
        let owner = self.held(body, frame, &owner, at)?;
        if variant_name(body, &owner.ty, 0).is_none() {
            return Ok(held);
        }
        let tag = self.held_tag(body, (owner.address, &owner.ty), at)?;
        let payload = (tag.and_then(|tag| usize::try_from(tag).ok()))
            .zip(index.checked_sub(1))
            .and_then(|(variant, field)| types.variant_payload(&owner.ty, variant, field));
        Ok(match payload {
            Some(ty) => Held { ty, ..held },
            None => held,
        })
    }

    /// Where field `index` of the value of type `ty` held at `address` is
    /// held.
    pub(super) fn field_address(
        &self,
        body: &Body,
        (address, ty): (u64, &Type),
        index: usize,
        at: &At,
    ) -> Result<u64, Trap> {
        let scope = body.layout_scope();
        if is_nullable_pointer_optional(&ty.kind, scope) {
            return Ok(address);
        }
        let placed = field_layout(&ty.kind, index, scope, POINTER);
        self.placed_address(body, (address, ty), placed, at)
    }

    /// Where the member `placed` answers, at its offset in the value of type
    /// `ty` held at `address`, is held: inside the value's own bytes, or
    /// inside the counted block it names, checked live and long enough.
    fn placed_address(
        &self,
        body: &Body,
        (address, ty): (u64, &Type),
        placed: Result<(i32, Member), String>,
        at: &At,
    ) -> Result<u64, Trap> {
        let (offset, member) = placed.map_err(|why| at.fault(why))?;
        let offset =
            u64::try_from(offset).map_err(|_| at.fault(format!("a field at offset {offset}")))?;
        if body.value_layout(&ty.kind).is_some() {
            return Ok(address + offset);
        }
        // SAFETY: `address` holds a value of `ty`, a word that is the
        // block's address.
        let block = match unsafe { frame::load(address, &ty.kind, true) } {
            Value::Addr(block) => block,
            other => return Err(at.fault(format!("a field of {other:?}, which names no block"))),
        };
        if block == 0 {
            return Err(at.fault(format!("a field of a `{}` that holds no block", ty.kind)));
        }
        self.heap
            .check_known_live(block)
            .map_err(|fault| heap_trap(fault, at))?;
        if let Some(size) = self.heap.size_of(block) {
            let end = offset + u64::from(member_size(&member));
            if end > u64::from(size) {
                return Err(at.fault(format!(
                    "a field of a `{}` ends at byte {end} of a block of {size}",
                    ty.kind
                )));
            }
        }
        offset_into(block, offset).map_err(|fault| heap_trap(fault, at))
    }

    /// The value `place` holds, read as one word.
    pub(super) fn read_place(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Value, Trap> {
        self.read_place_as(body, frame, place, None, at)
    }

    /// [`Self::read_place`], read at `reader` where the place has no type
    /// of its own (see [`Self::held_as`]).
    pub(super) fn read_place_as(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        reader: Option<&Type>,
        at: &At,
    ) -> Result<Value, Trap> {
        if !frame.is_written(place.local) {
            return Err(at.fault(format!("a read of {place}, which holds no value")));
        }
        let held = self.held_as(body, frame, place, reader, at)?;
        if body.value_layout(&held.ty.kind).is_some() {
            return Err(at.fault(format!(
                "{place} holds a `{}` as its bytes, which no one word reads",
                held.ty.kind
            )));
        }
        let counted = body.is_block(&held.ty.kind);
        // SAFETY: `held` names the bytes of a value of its type.
        Ok(unsafe { frame::load(held.address, &held.ty.kind, counted) })
    }

    /// Writes `value` into `place`.
    pub(super) fn write_place(
        &self,
        body: &Body,
        frame: &mut Frame,
        place: &Place,
        value: Value,
        at: &At,
    ) -> Result<(), Trap> {
        self.write_place_as(body, frame, place, (value, None), at)
    }

    /// [`Self::write_place`], the place written as `writer` where it has no
    /// type of its own (see [`Self::held_as`]). The value is converted to the
    /// width of the place, as codegen converts what it assigns.
    pub(super) fn write_place_as(
        &self,
        body: &Body,
        frame: &mut Frame,
        place: &Place,
        (value, writer): (Value, Option<&Type>),
        at: &At,
    ) -> Result<(), Trap> {
        if !place.projection.is_empty() && !frame.is_written(place.local) {
            return Err(at.fault(format!("a write into {place}, whose value was never built")));
        }
        let held = self.held_as(body, frame, place, writer, at)?;
        if body.value_layout(&held.ty.kind).is_some() && value != Value::Unit {
            return Err(at.fault(format!(
                "a word written into {place}, which holds a `{}` as its bytes",
                held.ty.kind
            )));
        }
        // An operator's result may be wider than the place: a constant beside
        // an operand is computed with at its own width.
        let value = converted(value, word_of(&held.ty.kind));
        // SAFETY: `held` names the bytes of a value of its type.
        unsafe { frame::store(held.address, &held.ty.kind, value) };
        frame.set_written(place.local, true);
        Ok(())
    }

    /// The bytes of the value held as its bytes that `place` names.
    pub(super) fn place_bytes(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        at: &At,
    ) -> Result<Vec<u8>, Trap> {
        self.place_bytes_as(body, frame, place, None, at)
    }

    /// [`Self::place_bytes`], read as `reader` where the place has no type
    /// of its own (see [`Self::held_as`]).
    pub(super) fn place_bytes_as(
        &self,
        body: &Body,
        frame: &Frame,
        place: &Place,
        reader: Option<&Type>,
        at: &At,
    ) -> Result<Vec<u8>, Trap> {
        if !frame.is_written(place.local) {
            return Err(at.fault(format!("a read of {place}, which holds no value")));
        }
        let held = self.held_as(body, frame, place, reader, at)?;
        let size = frame::size_of(body, &held.ty.kind);
        // SAFETY: `held` names the `size` bytes of a value of its type.
        Ok(unsafe { frame::bytes_at(held.address, size) })
    }

    /// Writes `bytes`, a value held as its bytes, into `place`.
    pub(super) fn write_bytes(
        &self,
        body: &Body,
        frame: &mut Frame,
        place: &Place,
        bytes: &[u8],
        at: &At,
    ) -> Result<(), Trap> {
        let held = self.held(body, frame, place, at)?;
        let size = frame::size_of(body, &held.ty.kind);
        if bytes.len() != size as usize {
            return Err(at.fault(format!(
                "{} bytes written into {place}, which holds {size}",
                bytes.len()
            )));
        }
        // SAFETY: `held` names `size` writable bytes, and `bytes` is that long.
        unsafe { frame::copy(bytes.as_ptr() as u64, held.address, size) };
        frame.set_written(place.local, true);
        Ok(())
    }
}

/// The bytes the member `member` spans.
fn member_size(member: &Member) -> u32 {
    match member {
        Member::Word(word) => word.bytes(POINTER),
        Member::Inline(layout) => layout.size,
    }
}

/// The name of the variant numbered `index` of the enum `ty`.
fn variant_name<'b>(body: &'b Body, ty: &Type, index: usize) -> Option<&'b str> {
    let TypeKind::Custom(name, _) = &ty.kind else {
        return None;
    };
    let Some(TypeDefinition::Enum(definition)) = body.layout_scope().definitions.get(name.as_str())
    else {
        return None;
    };
    numbered_variant(definition, index).map(|(name, _)| name)
}

/// The type of field `index` of a value of `owner` when the layout holds it
/// as one integer or float: what the bytes there are, whatever reads them.
fn scalar_member(body: &Body, owner: &Type, index: usize) -> Option<Type> {
    let (_, member) = field_layout(&owner.kind, index, body.layout_scope(), POINTER).ok()?;
    let kind = match member {
        Member::Word(Word::Int(1)) => TypeKind::I8,
        Member::Word(Word::Int(2)) => TypeKind::I16,
        Member::Word(Word::Int(4)) => TypeKind::I32,
        Member::Word(Word::Int(8)) => TypeKind::I64,
        Member::Word(Word::Int(16)) => TypeKind::I128,
        Member::Word(Word::Float(4)) => TypeKind::F32,
        Member::Word(Word::Float(8)) => TypeKind::F64,
        Member::Word(Word::Int(_) | Word::Float(_) | Word::Pointer) | Member::Inline(_) => {
            return None
        }
    };
    Some(Type::new(kind, crate::error::syntax::Span::default()))
}
