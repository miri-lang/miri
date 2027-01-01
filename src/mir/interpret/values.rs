// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Values held as their bytes, built in place as codegen builds them.
//!
//! A struct or a tuple stores each operand into its member at the offset
//! its layout (`Body::value_layout`) gives it, a scalar converted to the
//! member's width first. A present optional sets its tag and stores its
//! payload; the absent value is every byte cleared, its tag among them.

use super::frame::{self, Frame};
use super::machine::{heap_trap, At, Machine, Passed, Trap};
use super::places::Held;
use super::scalar::Value;
use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::type_facts::{
    release_plan, FieldRepr, LayoutShape, ReleasePlan, ScalarKind, TypeDefinition,
    UnresolvedArgument, ValueLayout,
};
use crate::mir::{AggregateKind, Body, Operand, Place};
use crate::type_checker::value_class::WORD_BYTES;

impl Machine<'_> {
    /// Builds the aggregate `kind` of `operands` into `destination`, held
    /// at `held` as its bytes.
    pub(super) fn build(
        &mut self,
        body: &Body,
        frame: &mut Frame,
        (destination, held): (&Place, &Held),
        (kind, operands): (&AggregateKind, &[Operand]),
        at: &At,
    ) -> Result<(), Trap> {
        let layout = (body.value_layout(&held.ty.kind))
            .ok_or_else(|| at.fault(format!("{destination} holds no value as its bytes")))?;
        match kind {
            AggregateKind::Struct(_) | AggregateKind::Tuple(_) => {
                if operands.len() != layout.fields.len() {
                    return Err(at.fault(format!(
                        "an aggregate carries {} values for a value of {} fields",
                        operands.len(),
                        layout.fields.len()
                    )));
                }
                for (operand, field) in operands.iter().zip(&layout.fields) {
                    let member = (held.address + u64::from(field.offset), &field.repr);
                    self.store_member(body, frame, member, operand, at)?;
                }
            }
            AggregateKind::Option(_) => {
                self.build_present(body, frame, (held.address, &layout), operands, at)?
            }
            AggregateKind::Enum(name, variant) => self.build_enum(
                body,
                frame,
                (held.address, &layout),
                (name, variant),
                operands,
                at,
            )?,
            AggregateKind::Array
            | AggregateKind::List
            | AggregateKind::Map
            | AggregateKind::Set
            | AggregateKind::Class(..)
            | AggregateKind::FormattedString
            | AggregateKind::Closure(..) => {
                return Err(
                    at.unsupported(&format!("a {kind:?} built into a value held as its bytes"))
                )
            }
        }
        frame.set_written(destination.local, true);
        Ok(())
    }

    /// Builds `Some(operand)` into the optional laid out as `layout` at
    /// `address`: its tag set, its payload stored.
    fn build_present(
        &mut self,
        body: &Body,
        frame: &Frame,
        (address, layout): (u64, &ValueLayout),
        operands: &[Operand],
        at: &At,
    ) -> Result<(), Trap> {
        let (Some(tag), Some(payload), [operand]) =
            (layout.fields.first(), layout.projected_field(0), operands)
        else {
            return Err(at.fault(format!(
                "a `Some` of {} values is built into bytes laid out as no optional",
                operands.len()
            )));
        };
        if tag.repr != FieldRepr::OptionTag {
            return Err(at.fault("an optional's tag is written into bytes laid out as no optional"));
        }
        // SAFETY: the tag is one byte of the optional's bytes at `address`.
        unsafe {
            frame::store(
                address + u64::from(tag.offset),
                &TypeKind::U8,
                Value::Int {
                    bits: 1,
                    width: super::integer::Width {
                        bits: 8,
                        signed: false,
                    },
                },
            )
        };
        let member = (address + u64::from(payload.offset), &payload.repr);
        self.store_member(body, frame, member, operand, at)
    }

    /// Stores `operand` into the member `repr` held at `address`.
    fn store_member(
        &mut self,
        body: &Body,
        frame: &Frame,
        (address, repr): (u64, &FieldRepr),
        operand: &Operand,
        at: &At,
    ) -> Result<(), Trap> {
        match repr {
            FieldRepr::Scalar(scalar) => {
                let kind = scalar_kind(*scalar);
                let value = match operand {
                    Operand::Constant(constant) => Value::of_literal(&constant.literal, &kind)
                        .map_err(|fault| at.fault(format!("{fault:?}")))?,
                    Operand::Copy(place) | Operand::Move(place) => {
                        let reader = Type::new(kind.clone(), Span::default());
                        self.read_place_as(body, frame, place, Some(&reader), at)?
                    }
                    Operand::Function(_) => self.operand(body, frame, operand, at)?,
                };
                let value = match value {
                    Value::Bool(_) => value,
                    Value::Int { .. }
                    | Value::F32(_)
                    | Value::F64(_)
                    | Value::Unit
                    | Value::Addr(_) => value
                        .cast(&kind)
                        .map_err(|fault| at.fault(format!("{fault:?}")))?,
                };
                // SAFETY: the member is a scalar of `kind` inside the value's bytes.
                unsafe { frame::store(address, &kind, value) };
                Ok(())
            }
            FieldRepr::Value(inner) => {
                if is_absent(operand) {
                    // SAFETY: the member spans `inner.size` bytes inside the
                    // value held at `address`.
                    unsafe { clear(address, inner.size) };
                    return Ok(());
                }
                let (Operand::Copy(source) | Operand::Move(source)) = operand else {
                    return Err(at.fault(format!("{operand:?} names no value held as its bytes")));
                };
                let bytes = self.place_bytes(body, frame, source, at)?;
                if bytes.len() != inner.size as usize {
                    return Err(at.fault(format!(
                        "{} bytes stored into a member of {}",
                        bytes.len(),
                        inner.size
                    )));
                }
                // SAFETY: the member spans `inner.size` bytes inside the value.
                unsafe { frame::copy(bytes.as_ptr() as u64, address, inner.size) };
                Ok(())
            }
            FieldRepr::Counted => {
                let word = self.member_word(body, frame, operand, at)?;
                // SAFETY: the member is a counted word inside the value's bytes.
                unsafe { frame::store(address, &TypeKind::RawPtr, word) };
                Ok(())
            }
            FieldRepr::OptionTag => Err(at.fault("an aggregate stores into an optional's tag")),
            FieldRepr::Overlay(_) => {
                Err(at
                    .fault("an aggregate stores into an enum's payload column without its variant"))
            }
        }
    }

    /// The word `operand` puts into a counted member: the address of the
    /// block it names, or null for the absent value.
    fn member_word(
        &mut self,
        body: &Body,
        frame: &Frame,
        operand: &Operand,
        at: &At,
    ) -> Result<Value, Trap> {
        if is_absent(operand) {
            return Ok(Value::Addr(0));
        }
        match self.argument(body, frame, (operand, None), at)? {
            Passed::Word(value) => Ok(value),
            Passed::Bytes(_) => {
                Err(at.fault("a value held as its bytes stored into a counted member"))
            }
        }
    }

    /// The counted words among the bytes of a value of `kind` held at
    /// `address`, as its release plan lists them: each block a present member
    /// names, with the type it is released as. A null word, an absent optional
    /// or a member moved out, names none.
    pub(super) fn counted_members(
        &self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<Vec<(u64, Type)>, Trap> {
        let plan = release_plan(kind, body.layout_scope())
            .map_err(|UnresolvedArgument(why)| at.fault(why))?;
        let ReleasePlan::Inline { members } = plan else {
            return Err(at.fault(format!("`{kind}` holds no counted member inline")));
        };
        // SAFETY: each tag is a byte, and each member a word, inside the
        // bytes of the value held at `address`.
        let is_set = |tag: &u32| unsafe { *((address + u64::from(*tag)) as *const u8) != 0 };
        let word =
            |offset: u32| unsafe { ((address + u64::from(offset)) as *const u64).read_unaligned() };
        Ok((members.into_iter())
            .filter(|member| member.present_when.iter().all(is_set))
            .map(|member| (word(member.offset), member.ty))
            .filter(|(block, _)| *block != 0)
            .collect())
    }

    /// Retains each counted member of the value of `kind` held as its bytes
    /// at `address`, as a copy of it does.
    pub(super) fn retain_members(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        for (block, _) in self.counted_members(body, kind, address, at)? {
            (self.heap.retain(block)).map_err(|fault| heap_trap(fault, at))?;
        }
        Ok(())
    }

    /// Releases each counted member of the value of `kind` held as its bytes
    /// at `address`, as its end does.
    pub(super) fn release_members(
        &mut self,
        body: &Body,
        kind: &TypeKind,
        address: u64,
        at: &At,
    ) -> Result<(), Trap> {
        for (block, ty) in self.counted_members(body, kind, address, at)? {
            if (self.heap.release(block)).map_err(|fault| heap_trap(fault, at))? {
                self.free(body, &ty.kind, block, at)?;
            }
        }
        Ok(())
    }
}

impl Machine<'_> {
    /// Writes the absent value into `destination`, held at `held`: every
    /// byte cleared.
    pub(super) fn clear_place(
        &self,
        body: &Body,
        frame: &mut Frame,
        (destination, held): (&Place, &Held),
    ) -> Result<(), Trap> {
        // SAFETY: `held` names the bytes of a value of its type, which span
        // its size.
        unsafe { clear(held.address, frame::size_of(body, &held.ty.kind)) };
        frame.set_written(destination.local, true);
        Ok(())
    }

    /// `destination = operand as T`, a value held as its bytes: the absent
    /// value cleared, a value laid out the same way copied.
    pub(super) fn cast_whole(
        &self,
        body: &Body,
        frame: &mut Frame,
        (destination, held): (&Place, &Held),
        operand: &Operand,
        at: &At,
    ) -> Result<(), Trap> {
        if is_absent(operand) {
            return self.clear_place(body, frame, (destination, held));
        }
        let (Operand::Copy(source) | Operand::Move(source)) = operand else {
            return Err(at.unsupported(&format!("{operand:?} cast into a value held as its bytes")));
        };
        let from = self.held(body, frame, source, at)?.ty.kind;
        if body.value_layout(&from) != body.value_layout(&held.ty.kind) {
            return Err(at.unsupported(&format!(
                "a `{from}` cast into a `{}` held as its bytes",
                held.ty.kind
            )));
        }
        let bytes = self.place_bytes(body, frame, source, at)?;
        self.write_bytes(body, frame, destination, &bytes, at)
    }
}

impl Machine<'_> {
    /// The value a branch on `operand` tests: the tag of an optional or an
    /// enum held as its bytes (an optional's is 1 when present), any other
    /// operand's word.
    pub(super) fn tested(
        &self,
        body: &Body,
        frame: &Frame,
        operand: &Operand,
        at: &At,
    ) -> Result<Value, Trap> {
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return self.operand(body, frame, operand, at);
        };
        // A branch tests a word: an enum's tag held in a pointer-sized
        // column is read as one.
        let word = Type::new(TypeKind::Int, Span::default());
        let held = self.held_as(body, frame, place, Some(&word), at)?;
        let Some(layout) = body.value_layout(&held.ty.kind) else {
            return self.read_place_as(body, frame, place, Some(&word), at);
        };
        if !frame.is_written(place.local) {
            return Err(at.fault(format!("a branch on {place}, which holds no value")));
        }
        let tag = (layout.fields.first())
            .ok_or_else(|| at.fault(format!("a branch on {place}, which has no tag")))?;
        let kind = match &tag.repr {
            FieldRepr::OptionTag => TypeKind::U8,
            FieldRepr::Scalar(scalar) => scalar_kind(*scalar),
            FieldRepr::Value(_) | FieldRepr::Counted | FieldRepr::Overlay(_) => {
                return Err(at.fault(format!(
                    "a branch on {place}, a `{}` with no tag",
                    held.ty.kind
                )))
            }
        };
        // SAFETY: the tag is a scalar of `kind` inside the value's bytes.
        Ok(unsafe { frame::load(held.address + u64::from(tag.offset), &kind, false) })
    }
}

impl Machine<'_> {
    /// `lhs == rhs` or `lhs != rhs` (`equal` says which) when either reads
    /// an optional held as its bytes, as codegen compares them: against the
    /// absent value, its tag is zero; against another such optional, the
    /// tags agree and so do the payloads of present ones. `None` when
    /// neither reads one.
    pub(super) fn optional_equality(
        &self,
        body: &Body,
        frame: &Frame,
        (lhs, rhs): (&Operand, &Operand),
        equal: bool,
        at: &At,
    ) -> Result<Option<Value>, Trap> {
        let held = |operand: &Operand| -> Result<Option<(u64, ValueLayout)>, Trap> {
            let (Operand::Copy(place) | Operand::Move(place)) = operand else {
                return Ok(None);
            };
            let held = self.held(body, frame, place, at)?;
            Ok(body
                .value_layout(&held.ty.kind)
                .filter(ValueLayout::is_optional)
                .map(|layout| (held.address, layout)))
        };
        let answer = match (held(lhs)?, held(rhs)?) {
            (Some(one), None) if is_absent(rhs) => !optional_present(one.0, &one.1)?,
            (None, Some(one)) if is_absent(lhs) => !optional_present(one.0, &one.1)?,
            (Some(a), Some(b)) => held_values_equal((a.0, b.0), &a.1, at)?,
            (Some(_) | None, Some(_) | None) => return Ok(None),
        };
        Ok(Some(Value::Bool(answer == equal)))
    }
}

/// Whether the optional held at `address` as `layout` is present.
fn optional_present(address: u64, layout: &ValueLayout) -> Result<bool, Trap> {
    let tag = layout.fields.first().map_or(0, |tag| tag.offset);
    // SAFETY: the tag is the optional's first byte member.
    let value = unsafe { frame::load(address + u64::from(tag), &TypeKind::U8, false) };
    Ok(value
        != Value::Int {
            bits: 0,
            width: super::integer::Width {
                bits: 8,
                signed: false,
            },
        })
}

/// Whether the member `repr` held at each address of `pair` is equal, as
/// codegen compares it: a scalar by `==`, a counted member by the reference it
/// holds, a nested value member by member.
fn members_equal(pair: (u64, u64), repr: &FieldRepr, at: &At) -> Result<bool, Trap> {
    let kind = match repr {
        FieldRepr::Scalar(scalar) => scalar_kind(*scalar),
        FieldRepr::Counted => TypeKind::RawPtr,
        FieldRepr::Value(inner) => return held_values_equal(pair, inner, at),
        // Only an optional's layout holds a tag, compared before its payload.
        FieldRepr::OptionTag => return Ok(true),
        FieldRepr::Overlay(_) => {
            return Err(at.unsupported("an equality of enums held as their bytes"))
        }
    };
    // SAFETY: each address holds a member of this kind.
    let (x, y) = unsafe {
        (
            frame::load(pair.0, &kind, false),
            frame::load(pair.1, &kind, false),
        )
    };
    match x.binary(crate::mir::BinOp::Eq, y) {
        Ok(Value::Bool(equal)) => Ok(equal),
        Ok(other) => Err(at.fault(format!("an equality answered {other:?}"))),
        Err(fault) => Err(at.fault(format!("{fault:?}"))),
    }
}

/// Whether the two values held as their bytes at `a` and `b`, laid out as
/// `layout`, are equal. An absent optional's payload is never compared.
fn held_values_equal((a, b): (u64, u64), layout: &ValueLayout, at: &At) -> Result<bool, Trap> {
    if layout.is_optional() {
        let present = (optional_present(a, layout)?, optional_present(b, layout)?);
        if present != (true, true) {
            return Ok(present.0 == present.1);
        }
    }
    for field in &layout.fields {
        let offset = u64::from(field.offset);
        if !members_equal((a + offset, b + offset), &field.repr, at)? {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Machine<'_> {
    /// Builds the value of `variant` of the enum `name` from `operands` (its
    /// discriminant, then its fields) into the bytes laid out as `layout` at
    /// `address`, as codegen builds it: the tag; each field into the member
    /// of its column the variant stores, the rest of that column cleared;
    /// every column past them cleared.
    fn build_enum(
        &mut self,
        body: &Body,
        frame: &Frame,
        (address, layout): (u64, &ValueLayout),
        (name, variant): (&str, &str),
        operands: &[Operand],
        at: &At,
    ) -> Result<(), Trap> {
        let Some(TypeDefinition::Enum(definition)) = body.rc_classifier.definitions().get(name)
        else {
            return Err(at.fault(format!("`{name}` names no enum")));
        };
        let discriminant = (definition.variants.keys().position(|key| key == variant))
            .ok_or_else(|| at.fault(format!("`{name}` has no variant `{variant}`")))?;
        let LayoutShape::Enum { variants } = &layout.shape else {
            return Err(at.fault(format!("`{name}` is built into bytes laid out as no enum")));
        };
        let members = (variants.get(discriminant))
            .ok_or_else(|| at.fault(format!("`{name}` has no variant {discriminant}")))?;
        let (Some(tag), Some((tag_operand, payloads))) =
            (layout.fields.first(), operands.split_first())
        else {
            return Err(at.fault("an enum value is built with no discriminant"));
        };
        if payloads.len() != members.len() {
            return Err(at.fault(format!(
                "`{name}.{variant}` is built with {} fields for {}",
                payloads.len(),
                members.len()
            )));
        }
        self.store_member(
            body,
            frame,
            (address + u64::from(tag.offset), &tag.repr),
            tag_operand,
            at,
        )?;
        for (position, (operand, &member)) in payloads.iter().zip(members).enumerate() {
            let column = (layout.fields.get(position + 1))
                .ok_or_else(|| at.fault(format!("`{name}` has no payload column {position}")))?;
            let FieldRepr::Overlay(overlaid) = &column.repr else {
                return Err(at.fault(format!(
                    "payload position {position} of `{name}` is no column"
                )));
            };
            let repr = (overlaid.get(member)).ok_or_else(|| {
                at.fault(format!(
                    "column {position} of `{name}` has no member {member}"
                ))
            })?;
            let start = address + u64::from(column.offset);
            // SAFETY: the column spans its widest member inside the bytes
            // laid out as `layout` at `address`.
            unsafe { clear(start, repr_size(&column.repr)) };
            self.store_member(body, frame, (start, repr), operand, at)?;
        }
        for column in layout.fields.iter().skip(1 + payloads.len()) {
            // SAFETY: as for the columns the variant stores.
            unsafe { clear(address + u64::from(column.offset), repr_size(&column.repr)) };
        }
        Ok(())
    }
}

/// The bytes the member `repr` spans: a column, its widest member.
fn repr_size(repr: &FieldRepr) -> u32 {
    match repr {
        FieldRepr::Scalar(scalar) => scalar.size(),
        FieldRepr::Value(layout) => layout.size,
        FieldRepr::Counted => WORD_BYTES,
        FieldRepr::OptionTag => 1,
        FieldRepr::Overlay(members) => members.iter().map(repr_size).max().unwrap_or(0),
    }
}

/// Whether `operand` is the absent value, `None`.
pub(super) fn is_absent(operand: &Operand) -> bool {
    matches!(operand, Operand::Constant(constant) if matches!(constant.literal, Literal::None))
}

/// Clears the `size` bytes at `address`: the absent value.
///
/// # Safety
///
/// `address` names `size` writable bytes: a frame slot, a member of one, or
/// a member of a block the heap shadow knows to be live.
pub(super) unsafe fn clear(address: u64, size: u32) {
    // SAFETY: as the caller states.
    unsafe { std::ptr::write_bytes(address as *mut u8, 0, size as usize) };
}

/// The type a scalar member of a value held as its bytes is read at.
fn scalar_kind(scalar: ScalarKind) -> TypeKind {
    match scalar {
        ScalarKind::Boolean => TypeKind::Boolean,
        ScalarKind::Float(2) => TypeKind::F16,
        ScalarKind::Float(4) => TypeKind::F32,
        ScalarKind::Float(_) => TypeKind::F64,
        ScalarKind::Signed(1) => TypeKind::I8,
        ScalarKind::Signed(2) => TypeKind::I16,
        ScalarKind::Signed(4) => TypeKind::I32,
        ScalarKind::Signed(16) => TypeKind::I128,
        ScalarKind::Signed(_) => TypeKind::I64,
        ScalarKind::Unsigned(1) => TypeKind::U8,
        ScalarKind::Unsigned(2) => TypeKind::U16,
        ScalarKind::Unsigned(4) => TypeKind::U32,
        ScalarKind::Unsigned(16) => TypeKind::U128,
        ScalarKind::Unsigned(_) => TypeKind::U64,
    }
}
