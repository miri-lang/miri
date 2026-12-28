// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Where each field of an aggregate lives: the one authority for the
//! offsets and sizes of tuple, struct, class, boxed-optional and enum
//! payloads, and for the machine word a value of each type is held in.
//!
//! Every answer is in bytes against a pointer width the caller names, and
//! every member is described by its [`Word`] or its inline [`ValueLayout`],
//! so a backend only maps a word to its own machine type and decides no
//! offset. The construction of a value, every read and write of its fields,
//! its equality, and its drop and clone paths all place a field by these
//! answers, so the bytes a value is built with are the bytes it is read from.

use super::{
    held_value_layout, EnumDefinition, FieldRepr, StructDefinition, TypeDefinition, ValueLayout,
};
use crate::ast::type_arguments::{argument_type, TypeArguments};
use crate::ast::types::{Type, TypeKind};
use crate::mir::instantiation::{field_types, member_type_at};
use crate::mir::option_layout::{is_nullable_pointer_optional, resolve_alias, LayoutScope};
use crate::mir::place::PlaceElem;
use crate::type_checker::value_class::ScalarKind;
use std::collections::HashMap;

/// The machine word a value is held in when it is not laid out as its
/// bytes: an integer or a float of a number of bytes, or a pointer-sized
/// word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Word {
    Int(u32),
    Float(u32),
    Pointer,
}

impl Word {
    /// The bytes the word spans, a pointer `pointer` bytes wide.
    pub fn bytes(self, pointer: u32) -> u32 {
        match self {
            Word::Int(bytes) | Word::Float(bytes) => bytes,
            Word::Pointer => pointer,
        }
    }

    /// The word a scalar field of a value held as its bytes is.
    pub fn of_scalar(scalar: ScalarKind) -> Self {
        match scalar {
            ScalarKind::Boolean => Word::Int(1),
            ScalarKind::Float(bytes) => Word::Float(bytes),
            ScalarKind::Signed(bytes) | ScalarKind::Unsigned(bytes) => Word::Int(bytes),
        }
    }
}

/// The word a value of `kind` is held in.
///
/// Two unresolved kinds legitimately reach here and travel as one word. A
/// type parameter (`Generic`) does, because the shared body of a generic
/// class or function is compiled and called when a value's instantiation was
/// never recorded. `Error` does, because a place type a projection cannot
/// follow is answered as `Error`.
pub fn word_of(kind: &TypeKind) -> Word {
    match kind {
        TypeKind::I8 | TypeKind::U8 => Word::Int(1),
        TypeKind::I16 | TypeKind::U16 => Word::Int(2),
        TypeKind::I32 | TypeKind::U32 => Word::Int(4),
        TypeKind::I64 | TypeKind::U64 => Word::Int(8),
        TypeKind::I128 | TypeKind::U128 => Word::Int(16),
        // `F16` is refused by the type checker outside device code, so it
        // reaches the host only as a defensive fallback, held as an `f32`.
        TypeKind::F16 | TypeKind::F32 => Word::Float(4),
        TypeKind::F64 | TypeKind::Float => Word::Float(8),
        // A boolean is a byte; `void` takes a byte as a placeholder.
        TypeKind::Boolean | TypeKind::Void => Word::Int(1),
        // An `Atomic<T>` element is storage-equivalent to its inner scalar on
        // the host, where atomicity does not apply.
        TypeKind::Custom(name, Some(args)) if name == crate::ast::types::ATOMIC_TYPE_NAME => {
            match crate::ast::type_arguments::argument_type_at(args, 0) {
                Some(inner) => word_of(&inner.kind),
                None => Word::Pointer,
            }
        }
        // TODO: a `T` bound to `i128`/`u128` is truncated in the shared
        // generic body, where `Generic` is answered a pointer-sized word; only
        // a monomorphized body should see a width-dependent `T`.
        // TODO: an unresolved projection is answered `Error`, and so a silent
        // word; giving the place-type resolver an `Option` result would let
        // each call site decide instead.
        // The platform integer, and everything held by a pointer.
        TypeKind::Int
        | TypeKind::Linear(_)
        | TypeKind::String
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Custom(_, _)
        | TypeKind::Generic(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Error
        | TypeKind::OneOf(_) => Word::Pointer,
    }
}

/// Align an offset up to the given alignment.
fn align_to(offset: i32, alignment: i32) -> i32 {
    if alignment <= 1 {
        return offset;
    }
    (offset + alignment - 1) & !(alignment - 1)
}

/// What one member of a payload or of a value held as its bytes is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    /// A scalar or a word, read and written as this word.
    Word(Word),
    /// A value held inline as its bytes, laid out as this. A read of it
    /// yields the address of those bytes; a write copies them; equality
    /// compares them member by member.
    Inline(ValueLayout),
}

impl Member {
    /// The word a word member is read as, or `None` for a value held inline.
    pub fn word(&self) -> Option<Word> {
        match self {
            Member::Word(ty) => Some(*ty),
            Member::Inline(_) => None,
        }
    }
}

/// The room one member takes in a payload: what it is, and the bytes and
/// alignment it occupies.
#[derive(Debug, Clone)]
struct Slot {
    member: Member,
    size: i32,
    align: i32,
}

impl Slot {
    /// A scalar or a word, as wide and as aligned as itself.
    fn of(word: Word, pointer: u32) -> Self {
        let bytes = word.bytes(pointer) as i32;
        Self {
            member: Member::Word(word),
            size: bytes,
            align: bytes,
        }
    }

    /// The slot a member of `kind` takes, read against `scope`: a value held
    /// as its bytes sits inline at its own size and alignment.
    fn member(kind: &TypeKind, scope: LayoutScope<'_>, pointer: u32) -> Self {
        match held_value_layout(kind, scope) {
            Some(layout) => Self {
                size: layout.size as i32,
                align: layout.align as i32,
                member: Member::Inline(layout),
            },
            None => Self::of(word_of(kind), pointer),
        }
    }

    /// The slot of a tuple element whose type argument names `element`. Only
    /// an argument naming a type has a slot of its own; anything else is
    /// pointer-sized.
    fn element(element: Option<&Type>, scope: LayoutScope<'_>, pointer: u32) -> Self {
        match element {
            Some(ty) => Self::member(&ty.kind, scope, pointer),
            None => Self::of(Word::Pointer, pointer),
        }
    }
}

/// Where member `index` of a value held as its bytes, laid out as `layout`,
/// sits, and what it is: a scalar at its own width, or a nested value. An
/// optional's one member is its payload, beside its tag.
fn value_member(
    layout: &ValueLayout,
    index: usize,
    kind: &TypeKind,
) -> Result<(i32, Member), String> {
    let field = layout.projected_field(index).ok_or_else(|| {
        format!(
            "field index {index} out of range: `{kind}` has {} fields",
            layout.fields.len()
        )
    })?;
    let member = held_member(&field.repr, kind, index)?;
    Ok((field.offset as i32, member))
}

/// What the member `repr`, numbered `index` in a value of `kind`, is read as.
///
/// An enum's payload column whose variants all store one member is that
/// member. A column of several scalars is a pointer-sized word, as a counted
/// enum's is: a reader loads it at the width of the binding it fills. A
/// column overlaying a value held inline with other members has no one
/// member to answer, and no reader reaches it here.
fn held_member(repr: &FieldRepr, kind: &TypeKind, index: usize) -> Result<Member, String> {
    match repr {
        FieldRepr::Scalar(scalar) => Ok(Member::Word(Word::of_scalar(*scalar))),
        FieldRepr::Value(inner) => Ok(Member::Inline(inner.clone())),
        FieldRepr::OptionTag => Err(format!(
            "field {index} of `{kind}` is an optional's tag, which no projection reaches"
        )),
        FieldRepr::Overlay(members) => {
            if let [sole] = members.as_slice() {
                return held_member(sole, kind, index);
            }
            if members
                .iter()
                .any(|member| matches!(member, FieldRepr::Value(_)))
            {
                return Err(format!(
                    "field {index} of `{kind}` overlays a value held inline with other members, \
                     which no single word reads"
                ));
            }
            Ok(Member::Word(Word::Pointer))
        }
    }
}

/// The byte offset of field `field_idx` of a value of `local_type`, and what
/// the field is.
///
/// An optional held as its payload's own pointer is refused: it has no box,
/// its word is the payload, and no offset into the payload reaches it — an
/// answer of 0 would read the payload's own first word as the payload.
pub fn field_layout(
    local_type: &TypeKind,
    field_idx: usize,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    let ptr_size = pointer as i32;
    if let Some(layout) = held_value_layout(local_type, scope) {
        return value_member(&layout, field_idx, local_type);
    }
    match local_type {
        TypeKind::Tuple(element_exprs) => placed_field(
            tuple_payload_layout(element_exprs, scope, pointer),
            field_idx,
            local_type,
        ),
        TypeKind::Option(_) => boxed_optional_field_layout(local_type, field_idx, scope, pointer),
        // An open type parameter names no definition, however the program
        // spells its own types.
        TypeKind::Custom(name, None) if scope.is_parameter(name) => {
            Ok(((field_idx as i32) * ptr_size, Member::Word(Word::Pointer)))
        }
        TypeKind::Custom(name, type_args) => {
            custom_field_layout(name, type_args.as_deref(), field_idx, scope, pointer)
        }
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => Ok(((field_idx as i32) * ptr_size, Member::Word(Word::Pointer))),
    }
}

/// Field `field_idx` of the optional `kind` held in a box: a word of the box.
/// One held as its payload's own pointer has no box and is refused.
fn boxed_optional_field_layout(
    kind: &TypeKind,
    field_idx: usize,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    if is_nullable_pointer_optional(kind, scope) {
        return Err(format!(
            "field {field_idx} of `{kind:?}` has no offset: the optional is its payload's own \
             pointer, with no box to hold the payload"
        ));
    }
    Ok((
        (field_idx as i32) * pointer as i32,
        Member::Word(Word::Pointer),
    ))
}

/// The box an optional of type `optional` holds its payload in: the payload
/// at offset 0, at the slot its own type takes — a word as wide as the
/// payload, or the payload's bytes inline — and the bytes the box needs.
///
/// The box is never smaller than a pointer: a read through [`field_layout`]
/// loads a whole pointer word from offset 0 before narrowing it to the
/// binding it fills, and that load must stay inside the allocation.
///
/// The answer comes from the optional's type alone, never from the values a
/// construction hands over, so every reader of the layout finds the same box.
/// An optional held as its payload's own pointer has no box and is refused,
/// as is a type that is not an optional.
pub fn boxed_optional_layout(
    optional: &TypeKind,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<PayloadLayout, String> {
    let TypeKind::Option(payload) = optional else {
        return Err(format!(
            "`{optional}` is not an optional, so it has no box to lay out"
        ));
    };
    if is_nullable_pointer_optional(optional, scope) {
        return Err(format!(
            "`{optional}` is its payload's own pointer, with no box to lay out"
        ));
    }
    let mut layout = place_fields(0, [Slot::member(&payload.kind, scope, pointer)]);
    layout.size = layout.size.max(pointer);
    Ok(layout)
}

/// Where each field of a struct or tuple of `kind` sits in its payload, and how many bytes the payload needs; `None` for any
/// other kind.
///
/// This is the one authority for those payloads: the aggregate that builds a
/// value, every field read and write, equality, and the drop and clone paths
/// all place a field by it, so the bytes a value is built with are the bytes it
/// is read from. Fields are laid out from the declaration, each at its natural
/// alignment in declaration order, at the instantiation `kind` names; a tuple
/// keeps its element count in the word ahead of its first element.
pub fn aggregate_layout(
    kind: &TypeKind,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Option<PayloadLayout> {
    match kind {
        TypeKind::Tuple(element_exprs) => Some(tuple_payload_layout(element_exprs, scope, pointer)),
        // An open type parameter names no definition, however the program
        // spells its own types.
        TypeKind::Custom(name, None) if scope.is_parameter(name) => None,
        TypeKind::Custom(name, type_args) => {
            custom_aggregate_layout(name, type_args.as_deref(), scope, pointer)
        }
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => None,
    }
}

/// [`aggregate_layout`] of `Custom(name, type_args)`: a struct, or an alias
/// of one.
fn custom_aggregate_layout(
    name: &str,
    type_args: Option<&TypeArguments>,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Option<PayloadLayout> {
    match scope.definitions.get(name)? {
        TypeDefinition::Struct(struct_def) => {
            Some(struct_payload_layout(struct_def, type_args, scope, pointer))
        }
        TypeDefinition::Alias(_) => {
            let written = TypeKind::Custom(name.to_string(), type_args.map(<[_]>::to_vec));
            let target = resolve_alias(&written, scope.definitions)?;
            aggregate_layout(&target.kind, scope, pointer)
        }
        TypeDefinition::Enum(_)
        | TypeDefinition::Class(_)
        | TypeDefinition::Generic(_)
        | TypeDefinition::Trait(_) => None,
    }
}

/// The payload of a tuple held as a reference-counted allocation: the
/// element count in the first word, then each element at the type its type
/// argument names.
fn tuple_payload_layout(
    element_exprs: &TypeArguments,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> PayloadLayout {
    let elements = element_exprs
        .iter()
        .map(|element| Slot::element(argument_type(element), scope, pointer));
    place_fields(pointer as i32, elements)
}

/// The payload of a struct at the instantiation `type_args` names.
fn struct_payload_layout(
    struct_def: &StructDefinition,
    type_args: Option<&TypeArguments>,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> PayloadLayout {
    let fields = struct_def.fields.iter().map(|(_name, field_ty, _vis)| {
        struct_field_slot(struct_def, field_ty, type_args, scope, pointer)
    });
    place_fields(0, fields)
}

/// Field `field_idx` of `layout`, the payload of a value of `kind`. An index
/// past the last field names no field, and no offset answers it.
fn placed_field(
    layout: PayloadLayout,
    field_idx: usize,
    kind: &TypeKind,
) -> Result<(i32, Member), String> {
    layout.fields.get(field_idx).cloned().ok_or_else(|| {
        format!(
            "field index {field_idx} out of range: `{kind}` has {} fields",
            layout.fields.len()
        )
    })
}

/// Lays `slots` out after `header` bytes, each at its natural alignment in
/// order, and pads the whole to the widest alignment among the fields and the
/// header word.
fn place_fields(header: i32, slots: impl IntoIterator<Item = Slot>) -> PayloadLayout {
    let mut fields = Vec::new();
    let mut offset = header;
    let mut max_align = header.max(1);
    for slot in slots {
        max_align = max_align.max(slot.align);
        offset = align_to(offset, slot.align);
        fields.push((offset, slot.member));
        offset += slot.size;
    }
    PayloadLayout {
        fields,
        size: align_to(offset, max_align) as u32,
    }
}

fn custom_field_layout(
    name: &str,
    type_args: Option<&TypeArguments>,
    field_idx: usize,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    let type_definitions = scope.definitions;
    let ptr_size = pointer as i32;
    let Some(def) = type_definitions.get(name) else {
        // Type not found — assume pointer-sized fields
        return Ok(((field_idx as i32) * ptr_size, Member::Word(Word::Pointer)));
    };
    Ok(match def {
        TypeDefinition::Struct(struct_def) => {
            let written = TypeKind::Custom(name.to_string(), type_args.map(<[_]>::to_vec));
            let layout = struct_payload_layout(struct_def, type_args, scope, pointer);
            return placed_field(layout, field_idx, &written);
        }
        TypeDefinition::Enum(enum_def) => {
            return enum_field_layout(enum_def, type_args, field_idx, scope, pointer);
        }
        TypeDefinition::Alias(_) => {
            let written = TypeKind::Custom(name.to_string(), type_args.map(<[_]>::to_vec));
            return match resolve_alias(&written, type_definitions) {
                Some(target) => field_layout(&target.kind, field_idx, scope, pointer),
                None => Ok(((field_idx as i32) * ptr_size, Member::Word(Word::Pointer))),
            };
        }
        TypeDefinition::Class(_) => class_field_layout(name, type_args, field_idx, scope, pointer),
        TypeDefinition::Generic(_) | TypeDefinition::Trait(_) => {
            ((field_idx as i32) * ptr_size, Member::Word(Word::Pointer))
        }
    })
}

/// The slot a struct field occupies at the instantiation `type_args` names.
///
/// A field spelled as the struct's type parameter is laid out at its argument,
/// the way a generic class's field is: the constructor stores the argument's
/// value at its own width, so a read must find it at that width too.
fn struct_field_slot(
    struct_def: &StructDefinition,
    field_ty: &crate::ast::types::Type,
    type_args: Option<&TypeArguments>,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Slot {
    let stored = member_type_at(struct_def.generics.as_deref(), type_args, field_ty);
    Slot::member(&stored.kind, scope, pointer)
}

/// Where field `field_idx` of an enum value sits: the discriminant is field 0,
/// and payload field `k` of whichever variant the value holds is field `k + 1`.
///
/// The offset is the column [`enum_payload_layout`] gives that position. The
/// type returned is a pointer-sized word, which every column holds at least; a
/// reader loads at the width of the binding it fills. An index past the last
/// column names no field any variant carries.
fn enum_field_layout(
    enum_def: &EnumDefinition,
    type_args: Option<&TypeArguments>,
    field_idx: usize,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    let layout = enum_payload_layout(enum_def, type_args, scope, pointer);
    let column = layout.columns.get(field_idx).ok_or_else(|| {
        format!(
            "field index {field_idx} out of range: the enum carries at most {} fields",
            layout.columns.len()
        )
    })?;
    Ok((column.offset, Member::Word(Word::Pointer)))
}

/// The byte offset of payload field `field` of the variant numbered
/// `variant` of an enum value of `enum_type`, and what that variant stores
/// there.
///
/// The offset is the column payload position `field` takes, the one a
/// `Field(field + 1)` of the enum names ([`field_layout`]); the member is the
/// variant's own: in an enum held as its bytes, the member of the column's
/// overlay the variant writes, and in a counted one, the slot its declared
/// payload takes at the enum's arguments. So a write through the place
/// stores exactly the member the variant's constructor stores, and a read
/// loads it, whatever other variants keep in the column.
pub fn variant_field_layout(
    enum_type: &TypeKind,
    (variant, field): (usize, usize),
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    let no_field = || format!("`{enum_type}` has no payload field {field} in variant {variant}");
    if let Some(layout) = held_value_layout(enum_type, scope) {
        let (offset, repr) = layout.variant_field(variant, field).ok_or_else(no_field)?;
        let member = held_member(repr, enum_type, field + 1)?;
        let offset = i32::try_from(offset).map_err(|_| no_field())?;
        return Ok((offset, member));
    }
    let TypeKind::Custom(name, type_args) = enum_type else {
        return Err(no_field());
    };
    let Some(TypeDefinition::Enum(enum_def)) = scope.definitions.get(name) else {
        return Err(format!("`{enum_type}` names no enum"));
    };
    let stored =
        variant_field_kind(enum_type, (variant, field), scope.definitions).ok_or_else(no_field)?;
    let layout = enum_payload_layout(enum_def, type_args.as_deref(), scope, pointer);
    let column = layout.columns.get(field + 1).ok_or_else(no_field)?;
    Ok((column.offset, Slot::member(&stored, scope, pointer).member))
}

/// The byte offset of the field `elem` projects out of a value of `holder`,
/// and what that field is: a field by [`field_layout`], a payload field of a
/// variant by [`variant_field_layout`]. An index and a dereference reach no
/// field at an offset of the holder's own.
pub fn projected_layout(
    holder: &TypeKind,
    elem: &PlaceElem,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> Result<(i32, Member), String> {
    match elem {
        PlaceElem::Field(index) => field_layout(holder, *index, scope, pointer),
        PlaceElem::VariantField { variant, field } => {
            variant_field_layout(holder, (*variant, *field), scope, pointer)
        }
        PlaceElem::Index(_, _) | PlaceElem::Deref => Err(format!(
            "`{elem:?}` reaches no field at an offset of a `{holder}`"
        )),
    }
}

/// The variant numbered `variant` of `definition`, by name, with its
/// payload types: variants are numbered in the order of their names, the
/// number a tag stores.
pub fn numbered_variant(definition: &EnumDefinition, variant: usize) -> Option<(&str, &[Type])> {
    let (name, payloads) = definition.variants.iter().nth(variant)?;
    Some((name.as_str(), payloads.as_slice()))
}

/// The number a tag stores for the variant `name` of `definition`
/// ([`numbered_variant`]).
pub fn variant_number(definition: &EnumDefinition, name: &str) -> Option<usize> {
    definition.variants.keys().position(|key| key == name)
}

/// The kind payload field `field` of the variant numbered `variant` of an
/// enum value of `enum_type` is stored at: the variant's declared payload at
/// the enum's arguments ([`enum_payload_field_kind`]); `None` when
/// `enum_type` is no enum or its variant carries no such field.
pub fn variant_field_kind(
    enum_type: &TypeKind,
    (variant, field): (usize, usize),
    definitions: &HashMap<String, TypeDefinition>,
) -> Option<TypeKind> {
    let TypeKind::Custom(name, type_args) = enum_type else {
        return None;
    };
    let Some(TypeDefinition::Enum(enum_def)) = definitions.get(name) else {
        return None;
    };
    let declared = numbered_variant(enum_def, variant)?.1.get(field)?;
    Some(enum_payload_field_kind(
        enum_def,
        &declared.kind,
        type_args.as_deref(),
    ))
}

/// The bytes one field position of an enum value occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumColumn {
    /// Offset of the position from the start of the value.
    pub offset: i32,
    /// Bytes the position spans: enough for the widest field any variant
    /// stores there, and never less than a pointer.
    pub size: i32,
}

/// Where each field position of an enum value sits, and how many bytes the
/// widest value needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumLayout {
    /// The discriminant's column first, then payload position `k` at index
    /// `k + 1`.
    pub columns: Vec<EnumColumn>,
    /// Bytes a value carrying every column needs, padded to the widest
    /// column alignment.
    ///
    /// This is the bound of the enum, not the size of any one value: each
    /// variant is allocated at [`EnumLayout::value_size`] of its own field
    /// count, which is smaller for a variant that leaves trailing columns
    /// unused. Nothing may copy or clear a whole enum value by `size`, since
    /// that reads or writes past a short variant's allocation.
    pub size: u32,
}

impl EnumLayout {
    /// Every one of `count` columns one pointer word wide: the layout of a
    /// value whose enum definition is not known, where each field sits in a
    /// word of its own.
    pub fn words(count: usize, pointer: u32) -> Self {
        let word = pointer as i32;
        let columns: Vec<EnumColumn> = (0..count)
            .map(|position| EnumColumn {
                offset: position as i32 * word,
                size: word,
            })
            .collect();
        let size = (columns.len() as i32 * word) as u32;
        Self { columns, size }
    }

    /// Bytes a value carrying its first `field_count` fields — the
    /// discriminant and its variant's payload — needs, or `None` when the
    /// enum has fewer columns than that.
    pub fn value_size(&self, field_count: usize) -> Option<u32> {
        let last = match field_count.checked_sub(1) {
            Some(last) => self.columns.get(last)?,
            None => return Some(0),
        };
        u32::try_from(last.offset + last.size).ok()
    }
}

/// Lay out the values of an enum at the instantiation `type_args` names.
///
/// A read of a payload field does not know which variant it reads — the match
/// arm that reached it does, but the projection only carries the index — so
/// the offset of a field must not depend on the variant. Each field position
/// is therefore one column shared by every variant: the discriminant takes the
/// first, one pointer word, and payload position `k` takes a column as wide as
/// the widest field any variant stores at `k` and as aligned as the most
/// aligned of them. A column is never narrower or less aligned than a pointer,
/// so a reader loading a whole word from it stays inside it. A payload held as
/// its bytes sits inline at its own size; one spelled as a type parameter takes
/// the argument bound to it, and one with no bound argument is pointer-sized.
///
/// This is the one authority for enum payload offsets: construction, the
/// field reads and writes of a match, and the drop path all lay a value out
/// by it, so none of them can disagree about where a field lives.
pub fn enum_payload_layout(
    enum_def: &EnumDefinition,
    type_args: Option<&TypeArguments>,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> EnumLayout {
    let word = Slot::of(Word::Pointer, pointer);
    let positions = enum_def.variants.values().map(Vec::len).max().unwrap_or(0);
    let mut extents = vec![(word.size, word.align); positions + 1];
    for fields in enum_def.variants.values() {
        for (position, field_ty) in fields.iter().enumerate() {
            let stored = enum_payload_field_kind(enum_def, &field_ty.kind, type_args);
            let slot = Slot::member(&stored, scope, pointer);
            if let Some((size, align)) = extents.get_mut(position + 1) {
                *size = (*size).max(slot.size);
                *align = (*align).max(slot.align);
            }
        }
    }
    let mut columns = Vec::with_capacity(extents.len());
    let mut end = 0;
    let mut max_align = word.align;
    for (size, align) in extents {
        let offset = align_to(end, align);
        columns.push(EnumColumn { offset, size });
        end = offset + size;
        max_align = max_align.max(align);
    }
    EnumLayout {
        columns,
        size: align_to(end, max_align) as u32,
    }
}

/// The kind an enum payload field declared as `declared` stores at the
/// instantiation `type_args`: a payload spelled as a type parameter takes the
/// argument bound to it, and any other payload is stored as declared. A
/// parameter with no bound argument is returned unresolved.
///
/// The column widths of [`enum_payload_layout`], and the drop path's choice of
/// which fields to release, both resolve payloads through this, so the offsets
/// a value is written at and the offsets it is released from cannot disagree.
pub fn enum_payload_field_kind(
    enum_def: &EnumDefinition,
    declared: &TypeKind,
    type_args: Option<&TypeArguments>,
) -> TypeKind {
    let declared =
        crate::ast::types::Type::new(declared.clone(), crate::error::syntax::Span::default());
    member_type_at(enum_def.generics.as_deref(), type_args, &declared).kind
}

/// Where each field of a heap payload sits, and how much memory the fields
/// need.
///
/// Both answers come from one walk so they cannot disagree. Sizing a payload
/// from anything other than the fields it holds — the widths of the values a
/// constructor happens to hand over, say — gives an object whose allocation is
/// smaller than the offsets written into it, and the write past the end lands
/// in whatever the allocator put next.
pub struct PayloadLayout {
    /// Offset and member of each field, in declaration order.
    pub fields: Vec<(i32, Member)>,
    /// Bytes the payload occupies, counting any header ahead of its first
    /// field: a class's vtable slot, a tuple's element count.
    pub size: u32,
}

/// Where a class instance's class word sits, in bytes from the start of its
/// payload: the address of the vtable of the class the instance was built
/// as, null for a class without one. Every build, virtual call, release and
/// runtime class comparison reads or writes the word here.
///
/// Every class carries the word, not only one that dispatches: a body
/// compiled for a base runs on instances of every class extending it, and a
/// subclass that dispatches while its base does not must still find each
/// inherited field where the base's bodies read it.
pub const CLASS_WORD_OFFSET: i32 = 0;

/// Lay out one class instance's payload, its fields in the order
/// [`field_types`] lists them, past its class word ([`CLASS_WORD_OFFSET`]).
/// See [`PayloadLayout`].
pub fn class_payload_layout(
    name: &str,
    type_args: Option<&TypeArguments>,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> PayloadLayout {
    let field_kinds = class_field_kinds(name, type_args, scope.definitions);
    let fields = field_kinds
        .iter()
        .map(|field_kind| Slot::member(field_kind, scope, pointer));
    place_fields(CLASS_WORD_OFFSET + pointer as i32, fields)
}

/// The kind each field of an instance of `name` at `type_args` stores, in the
/// order the class lays them out, as [`field_types`] answers it.
fn class_field_kinds(
    name: &str,
    type_args: Option<&TypeArguments>,
    type_definitions: &HashMap<String, TypeDefinition>,
) -> Vec<TypeKind> {
    field_types(type_definitions, name, type_args)
        .unwrap_or_default()
        .into_iter()
        .map(|ty| ty.kind)
        .collect()
}

fn class_field_layout(
    name: &str,
    type_args: Option<&TypeArguments>,
    field_idx: usize,
    scope: LayoutScope<'_>,
    pointer: u32,
) -> (i32, Member) {
    let layout = class_payload_layout(name, type_args, scope, pointer);
    match layout.fields.get(field_idx) {
        Some(placed) => placed.clone(),
        // An index past the last field belongs to no declared field. The slot
        // after the payload is the closest thing to an answer, and a caller
        // reaching it is already asking about a field the class does not have.
        None => (layout.size as i32, Member::Word(Word::Pointer)),
    }
}

/// Compute total size of an aggregate for stack slot allocation.
///
/// Returns the size in bytes needed to represent the given aggregate type
/// on the stack. For structs, this is the sum of field sizes. For enums,
/// it is the discriminant plus the largest variant payload. For an optional
/// it is the box [`boxed_optional_layout`] lays out, or a pointer when the
/// optional is its payload's own pointer.
pub fn aggregate_size(
    local_type: &TypeKind,
    type_definitions: &HashMap<String, TypeDefinition>,
    pointer: u32,
) -> u32 {
    let ptr_size = pointer;
    match local_type {
        TypeKind::Tuple(element_exprs) => {
            tuple_payload_layout(
                element_exprs,
                LayoutScope::program(type_definitions),
                pointer,
            )
            .size
        }
        TypeKind::Custom(name, type_args) => {
            custom_aggregate_size(name, type_args.as_deref(), type_definitions, pointer)
        }
        // An optional with a box needs the box; one held as its payload's
        // own pointer is that pointer.
        TypeKind::Option(_) => {
            boxed_optional_layout(local_type, LayoutScope::program(type_definitions), pointer)
                .map_or(ptr_size, |layout| layout.size)
        }
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => ptr_size,
    }
}

/// Size of a `Custom(name, _)` aggregate by dispatching on the resolved
/// `TypeDefinition`. Unknown names and definitions that carry no on-stack
/// payload (classes, traits, generics) fall back to a pointer slot.
fn custom_aggregate_size(
    name: &str,
    type_args: Option<&TypeArguments>,
    type_definitions: &HashMap<String, TypeDefinition>,
    pointer: u32,
) -> u32 {
    let ptr_size = pointer;
    match type_definitions.get(name) {
        Some(TypeDefinition::Struct(struct_def)) => {
            struct_aggregate_size(struct_def, type_args, type_definitions, pointer)
        }
        Some(TypeDefinition::Enum(enum_def)) => {
            enum_aggregate_size(enum_def, type_args, type_definitions, pointer)
        }
        Some(TypeDefinition::Alias(alias_def)) => {
            aggregate_size(&alias_def.template.kind, type_definitions, pointer)
        }
        None
        | Some(TypeDefinition::Generic(_))
        | Some(TypeDefinition::Class(_))
        | Some(TypeDefinition::Trait(_)) => ptr_size,
    }
}

/// Size of a struct aggregate: its payload, padded to at least a pointer's
/// alignment.
fn struct_aggregate_size(
    struct_def: &StructDefinition,
    type_args: Option<&TypeArguments>,
    type_definitions: &HashMap<String, TypeDefinition>,
    pointer: u32,
) -> u32 {
    let scope = LayoutScope::program(type_definitions);
    let payload = struct_payload_layout(struct_def, type_args, scope, pointer).size as i32;
    align_to(payload, pointer as i32) as u32
}

/// Size of an enum aggregate: every column [`enum_payload_layout`] lays out.
fn enum_aggregate_size(
    enum_def: &EnumDefinition,
    type_args: Option<&TypeArguments>,
    type_definitions: &HashMap<String, TypeDefinition>,
    pointer: u32,
) -> u32 {
    let scope = LayoutScope::program(type_definitions);
    enum_payload_layout(enum_def, type_args, scope, pointer).size
}
