// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a storage buffer lays out an element that is not a lone number: a
//! vector, or a struct of 32-bit numbers, vectors, `bool`s and enums without
//! payloads.
//!
//! A storage buffer lays its elements out by the WGSL rules for the storage
//! address space (std430): a 32-bit number spans and aligns to four bytes, a
//! `vec2` spans and aligns to eight, a `vec3` spans twelve and aligns to
//! sixteen, a `vec4` spans and aligns to sixteen, and a struct places each
//! field at the next offset its alignment allows, aligns to its widest field
//! and spans up to a multiple of that alignment. Elements follow one another
//! at the element's stride, its size rounded up to its alignment.
//!
//! The host lays a struct out the same way (each field at its natural
//! alignment, vectors as WGSL lays them out), so a buffer of structs crosses
//! between host and device as its bytes, unconverted. That holds only while
//! every field is held at the width the host stores it at: an `i32`, a `u32`
//! or an `f32`, a vector of one of them, a `bool` in its one byte, an enum
//! without payloads in its tag's [`ENUM_TAG_BYTES`], or a struct of those. A
//! field of any other type (an `int` the host keeps in 64 bits and the device
//! in 32, a string) keeps the struct out of a buffer, and
//! [`unbuffered_struct_field`] names it for the refusal.
//!
//! WGSL holds no `bool` in a storage buffer and no integer narrower than 32
//! bits, so a kernel reads an element holding a `bool` or an enum through a
//! view of the buffer as 32-bit words ([`BufferElementLayout::needs_word_view`]),
//! taking each field out of the word it sits in.
//!
//! The type checker admits a buffer by this rule, the WGSL backend declares
//! the element struct (or the words) the same layout describes, and the web
//! bundle tells the browser runtime the stride and each lane's offset from it.

use crate::ast::gpu_wire::{
    buffer_element_wire, device_vector, DeclaredShape, DeclaredTypes, DeviceComponent, DeviceScalar,
};
use crate::ast::type_arguments::argument_type_at;
use crate::ast::types::{vec_dim, TypeKind};

/// The bytes the host stores an enum without payloads in: its tag, a signed
/// 64-bit word. A tag is a variant's index, so it never reaches past the low
/// 32 bits, which a kernel reads it from. The type checker holds this to the
/// host's own layout of every buffer it admits.
pub const ENUM_TAG_BYTES: u32 = 8;

/// One value of a buffer element: the fields and vector components that
/// reach it from the element, joined by `.`, what it holds, and its byte
/// offset in the element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferLane {
    pub path: String,
    pub value: LaneValue,
    pub offset: u32,
}

/// What one lane of a buffer element holds, at the width the host stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneValue {
    /// A 32-bit number, held as the device reads it.
    Number(DeviceScalar),
    /// A `bool`, one byte holding 0 or 1.
    Bool,
    /// An enum without payloads, held as its tag.
    EnumTag,
}

impl LaneValue {
    /// The bytes the lane spans, which is also its alignment.
    pub fn byte_width(self) -> u32 {
        match self {
            LaneValue::Number(scalar) => u32::from(scalar.byte_width()),
            LaneValue::Bool => 1,
            LaneValue::EnumTag => ENUM_TAG_BYTES,
        }
    }

    /// Whether a storage buffer declares the lane as itself: a number does,
    /// and a `bool` or an enum's tag, which WGSL has no storage type for,
    /// does not.
    pub fn is_number(self) -> bool {
        match self {
            LaneValue::Number(_) => true,
            LaneValue::Bool | LaneValue::EnumTag => false,
        }
    }
}

/// The std430 layout of a buffer element: the bytes it spans, the alignment
/// it is placed at, and every number it holds, in declaration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferElementLayout {
    pub size: u32,
    pub align: u32,
    pub lanes: Vec<BufferLane>,
}

impl BufferElementLayout {
    /// The spacing of consecutive elements: the size rounded up to the
    /// alignment. A `vec3<f32>` spans twelve bytes and strides by sixteen.
    pub fn stride(&self) -> u32 {
        self.size.next_multiple_of(self.align.max(1))
    }

    /// Whether a kernel reads the element through a view of the buffer as
    /// 32-bit words, for a lane no storage type declares: a `bool` or an
    /// enum's tag.
    pub fn needs_word_view(&self) -> bool {
        !self.lanes.iter().all(|lane| lane.value.is_number())
    }

    /// Whether consecutive elements share a 32-bit word: their stride is no
    /// multiple of four bytes, so two threads writing their own elements may
    /// write one word.
    pub fn shares_words(&self) -> bool {
        !self.stride().is_multiple_of(WORD_VIEW_BYTES)
    }

    /// The layout of one lane holding `value` at offset 0, reached by `path`.
    fn lane(path: String, value: LaneValue) -> Self {
        let width = value.byte_width();
        BufferElementLayout {
            size: width,
            align: width,
            lanes: vec![BufferLane {
                path,
                value,
                offset: 0,
            }],
        }
    }

    /// The layout of a vector of `dim` components of `scalar`, each reached by
    /// `prefix` and its component's name.
    fn vector(prefix: &str, dim: u8, scalar: DeviceScalar) -> Self {
        let width = u32::from(scalar.byte_width());
        let aligned_components = if dim == 2 { 2 } else { 4 };
        BufferElementLayout {
            size: u32::from(dim) * width,
            align: aligned_components * width,
            lanes: (COMPONENT_NAMES.iter().take(usize::from(dim)))
                .zip(0..)
                .map(|(component, index)| BufferLane {
                    path: joined(prefix, component),
                    value: LaneValue::Number(scalar),
                    offset: index * width,
                })
                .collect(),
        }
    }
}

/// The names a vector's components are read by, in order.
pub const COMPONENT_NAMES: [&str; 4] = ["x", "y", "z", "w"];

/// The bytes of one word of a buffer's word view.
pub const WORD_VIEW_BYTES: u32 = 4;

/// A field that keeps a struct out of a storage buffer: the fields reaching
/// it from the struct, joined by `.`, and its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbufferedField<'d> {
    pub path: String,
    pub kind: &'d TypeKind,
}

/// The std430 layout of a buffer element of type `kind` that is no lone
/// number: a vector of a device lane type, laid out at the scalar the device
/// holds its component in, or a struct [`unbuffered_struct_field`] admits.
/// `None` for a number and for every other type.
pub fn buffer_element_layout<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
) -> Option<BufferElementLayout> {
    if let Some((dim, DeviceComponent::Number(scalar))) = device_vector(kind) {
        return (scalar.byte_width() == 4).then(|| BufferElementLayout::vector("", dim, scalar));
    }
    top_level_layout(kind, declared)?.ok()
}

/// The first field keeping the struct `kind` out of a storage buffer, reached
/// through any struct it holds; `None` when `kind` is a struct a buffer holds,
/// and for every type that is no struct.
///
/// A buffer holds a struct when every field is an `i32`, a `u32` or an `f32`,
/// a vector of one of them, a `bool`, an enum without payloads, or such a
/// struct: the values the host stores at the width the device reads them at.
/// A struct holding itself is refused at the field that reaches it again.
pub fn unbuffered_struct_field<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
) -> Option<UnbufferedField<'d>> {
    top_level_layout(kind, declared)?.err()
}

/// The layout of the struct `kind` as a buffer element, or the field a buffer
/// cannot hold; `None` for a type that is no struct, and for a struct with no
/// field, which WGSL declares no struct for.
fn top_level_layout<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
) -> Option<Result<BufferElementLayout, UnbufferedField<'d>>> {
    let fields = struct_fields(kind, declared).filter(|fields| !fields.is_empty())?;
    Some(struct_layout("", &fields, declared, &mut vec![kind]))
}

/// The fields of the plain struct `kind` names, in declaration order; `None`
/// for any other type.
fn struct_fields<'d, D: DeclaredTypes + ?Sized>(
    kind: &TypeKind,
    declared: &'d D,
) -> Option<Vec<(&'d str, &'d TypeKind)>> {
    let TypeKind::Custom(name, args) = kind else {
        return None;
    };
    if args.as_ref().is_some_and(|args| !args.is_empty()) {
        return None;
    }
    match declared.declared_shape(name) {
        DeclaredShape::Struct(fields) => Some(fields),
        DeclaredShape::FieldlessEnum | DeclaredShape::Other => None,
    }
}

/// The layout of a struct of `fields`, each reached by `prefix` and its name,
/// or the first field a buffer cannot hold. `structs` names the structs being
/// laid out around this one, so a struct holding itself is refused.
fn struct_layout<'d, D: DeclaredTypes + ?Sized>(
    prefix: &str,
    fields: &[(&'d str, &'d TypeKind)],
    declared: &'d D,
    structs: &mut Vec<&'d TypeKind>,
) -> Result<BufferElementLayout, UnbufferedField<'d>> {
    let mut end = 0u32;
    let mut align = 1u32;
    let mut lanes = Vec::new();
    for &(name, kind) in fields {
        let path = joined(prefix, name);
        let member = member_layout(&path, kind, declared, structs)?;
        let offset = end.next_multiple_of(member.align);
        end = offset + member.size;
        align = align.max(member.align);
        lanes.extend(member.lanes.into_iter().map(|lane| BufferLane {
            offset: lane.offset + offset,
            ..lane
        }));
    }
    Ok(BufferElementLayout {
        size: end.next_multiple_of(align),
        align,
        lanes,
    })
}

/// The layout of a field of type `kind` reached by `path`, or the field itself
/// when a buffer cannot hold it.
fn member_layout<'d, D: DeclaredTypes + ?Sized>(
    path: &str,
    kind: &'d TypeKind,
    declared: &'d D,
    structs: &mut Vec<&'d TypeKind>,
) -> Result<BufferElementLayout, UnbufferedField<'d>> {
    let refused = || UnbufferedField {
        path: path.to_string(),
        kind,
    };
    if let Some(value) = held_lane(kind, declared) {
        return Ok(BufferElementLayout::lane(path.to_string(), value));
    }
    if let Some((dim, scalar)) = unconverted_vector(kind) {
        return Ok(BufferElementLayout::vector(path, dim, scalar));
    }
    let fields = struct_fields(kind, declared).filter(|fields| !fields.is_empty());
    let Some(fields) = fields.filter(|_| !structs.contains(&kind)) else {
        return Err(refused());
    };
    structs.push(kind);
    let layout = struct_layout(path, &fields, declared, structs);
    structs.pop();
    layout
}

/// The lane a field of type `kind` is held in at the width the host stores
/// it: a number [`unconverted_lane`] admits, a `bool`, or an enum without
/// payloads.
fn held_lane<D: DeclaredTypes + ?Sized>(kind: &TypeKind, declared: &D) -> Option<LaneValue> {
    if let Some(scalar) = unconverted_lane(kind) {
        return Some(LaneValue::Number(scalar));
    }
    if matches!(kind, TypeKind::Boolean) {
        return Some(LaneValue::Bool);
    }
    let TypeKind::Custom(name, args) = kind else {
        return None;
    };
    if args.as_ref().is_some_and(|args| !args.is_empty()) {
        return None;
    }
    match declared.declared_shape(name) {
        DeclaredShape::FieldlessEnum => Some(LaneValue::EnumTag),
        DeclaredShape::Struct(_) | DeclaredShape::Other => None,
    }
}

/// The scalar a number of type `kind` is held in when the host stores it at
/// the 32-bit width the device reads it at: `i32`, `u32` and `f32`.
fn unconverted_lane(kind: &TypeKind) -> Option<DeviceScalar> {
    let wire = buffer_element_wire(kind)?;
    (wire.conversion.is_identity() && wire.device.byte_width() == 4).then_some(wire.device)
}

/// The dimension and component scalar of a vector whose component the host
/// stores at the width the device reads it at ([`unconverted_lane`]).
fn unconverted_vector(kind: &TypeKind) -> Option<(u8, DeviceScalar)> {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return None;
    };
    let dim = vec_dim(name)?;
    let scalar = unconverted_lane(&argument_type_at(args, 0)?.kind)?;
    Some((dim, scalar))
}

fn joined(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::type_arguments::type_argument;
    use crate::ast::types::{Type, VEC2_TYPE_NAME, VEC3_TYPE_NAME};
    use crate::error::syntax::Span;

    struct Declared(Vec<(&'static str, Vec<(&'static str, TypeKind)>)>);

    /// The one enum without payloads the tests declare.
    const PHASE: &str = "Phase";

    impl DeclaredTypes for Declared {
        fn declared_shape(&self, name: &str) -> DeclaredShape<'_> {
            if name == PHASE {
                return DeclaredShape::FieldlessEnum;
            }
            match self.0.iter().find(|(declared, _)| *declared == name) {
                Some((_, fields)) => DeclaredShape::Struct(
                    (fields.iter())
                        .map(|(field, kind)| (*field, kind))
                        .collect(),
                ),
                None => DeclaredShape::Other,
            }
        }
    }

    fn named(name: &str) -> TypeKind {
        TypeKind::Custom(name.to_string(), None)
    }

    fn vector_of(name: &str, component: TypeKind) -> TypeKind {
        let argument = type_argument(Type::new(component, Span::new(0, 0)));
        TypeKind::Custom(name.to_string(), Some(vec![argument]))
    }

    fn declared() -> Declared {
        Declared(vec![
            ("Bolt", vec![("x", TypeKind::F32), ("count", TypeKind::I32)]),
            (
                "Padded",
                vec![
                    ("a", TypeKind::F32),
                    ("v", vector_of(VEC3_TYPE_NAME, TypeKind::F32)),
                ],
            ),
            (
                "Nested",
                vec![
                    ("id", TypeKind::U32),
                    ("bolt", named("Bolt")),
                    ("at", vector_of(VEC2_TYPE_NAME, TypeKind::F32)),
                ],
            ),
            ("Wide", vec![("x", TypeKind::F32), ("n", TypeKind::Int)]),
            ("Holder", vec![("inner", named("Wide"))]),
            ("Flag", vec![("on", TypeKind::Boolean)]),
            (
                "Ship",
                vec![
                    ("alive", TypeKind::Boolean),
                    ("phase", named(PHASE)),
                    ("fuel", TypeKind::F32),
                    ("hits", TypeKind::I32),
                ],
            ),
            (
                "Trio",
                vec![
                    ("a", TypeKind::Boolean),
                    ("b", TypeKind::Boolean),
                    ("c", TypeKind::Boolean),
                ],
            ),
            ("Loop", vec![("next", named("Loop"))]),
            (
                "Inferred",
                vec![("v", vector_of(VEC2_TYPE_NAME, TypeKind::Float))],
            ),
        ])
    }

    fn layout_of(kind: &TypeKind) -> BufferElementLayout {
        buffer_element_layout(kind, &declared())
            .unwrap_or_else(|| panic!("a buffer holds {kind:?}"))
    }

    fn lanes(layout: &BufferElementLayout) -> Vec<(&str, u32)> {
        (layout.lanes.iter())
            .map(|lane| (lane.path.as_str(), lane.offset))
            .collect()
    }

    #[test]
    fn test_a_struct_of_32_bit_numbers_packs_its_fields() {
        let layout = layout_of(&named("Bolt"));
        assert_eq!((layout.size, layout.align, layout.stride()), (8, 4, 8));
        assert_eq!(lanes(&layout), [("x", 0), ("count", 4)]);
    }

    /// A `vec3` aligns to sixteen bytes, so a number before it leaves a gap
    /// and the struct strides by thirty-two.
    #[test]
    fn test_a_vec3_after_a_number_starts_at_sixteen() {
        let layout = layout_of(&named("Padded"));
        assert_eq!((layout.size, layout.align, layout.stride()), (32, 16, 32));
        assert_eq!(
            lanes(&layout),
            [("a", 0), ("v.x", 16), ("v.y", 20), ("v.z", 24)]
        );
    }

    #[test]
    fn test_a_nested_struct_is_laid_out_inline_at_its_alignment() {
        let layout = layout_of(&named("Nested"));
        assert_eq!((layout.size, layout.align, layout.stride()), (24, 8, 24));
        assert_eq!(
            lanes(&layout),
            [
                ("id", 0),
                ("bolt.x", 4),
                ("bolt.count", 8),
                ("at.x", 16),
                ("at.y", 20)
            ]
        );
    }

    #[test]
    fn test_a_vector_element_strides_by_its_alignment() {
        let vec3 = vector_of(VEC3_TYPE_NAME, TypeKind::F32);
        let layout = layout_of(&vec3);
        assert_eq!((layout.size, layout.stride()), (12, 16));
        assert_eq!(lanes(&layout), [("x", 0), ("y", 4), ("z", 8)]);
    }

    /// A field the host stores at another width than the device, or that no
    /// buffer holds, is named through the structs that reach it.
    #[test]
    fn test_a_field_with_no_unconverted_lane_is_named() {
        let declared = declared();
        let refused = [
            ("Wide", "n"),
            ("Holder", "inner.n"),
            ("Loop", "next"),
            ("Inferred", "v"),
        ];
        for (name, path) in refused {
            assert_eq!(buffer_element_layout(&named(name), &declared), None);
            let kind = named(name);
            let field = unbuffered_struct_field(&kind, &declared);
            assert_eq!(field.map(|field| field.path), Some(path.to_string()));
        }
    }

    /// A `bool` takes its one byte and an enum its tag's eight, each at its
    /// own alignment, as the host lays them out; neither is a number a
    /// storage buffer declares, so the element is read through words.
    #[test]
    fn test_a_bool_and_an_enum_take_their_host_widths() {
        let layout = layout_of(&named("Ship"));
        assert_eq!((layout.size, layout.align, layout.stride()), (24, 8, 24));
        assert_eq!(
            lanes(&layout),
            [("alive", 0), ("phase", 8), ("fuel", 16), ("hits", 20)]
        );
        let values: Vec<LaneValue> = layout.lanes.iter().map(|lane| lane.value).collect();
        assert_eq!(
            values,
            [
                LaneValue::Bool,
                LaneValue::EnumTag,
                LaneValue::Number(DeviceScalar::F32),
                LaneValue::Number(DeviceScalar::I32)
            ]
        );
        assert!(layout.needs_word_view());
        assert!(!layout.shares_words());
    }

    /// A struct of `bool`s alone is spaced by its bytes, so neighbouring
    /// elements share a word.
    #[test]
    fn test_a_struct_of_bools_shares_words_with_its_neighbours() {
        let flag = layout_of(&named("Flag"));
        assert_eq!((flag.size, flag.stride()), (1, 1));
        let trio = layout_of(&named("Trio"));
        assert_eq!(lanes(&trio), [("a", 0), ("b", 1), ("c", 2)]);
        assert_eq!(trio.stride(), 3);
        assert!(flag.shares_words() && trio.shares_words());
    }

    #[test]
    fn test_a_struct_of_numbers_needs_no_word_view() {
        let layout = layout_of(&named("Nested"));
        assert!(!layout.needs_word_view());
        assert!(!layout.shares_words());
    }

    #[test]
    fn test_a_number_and_an_undeclared_name_have_no_element_layout() {
        let declared = declared();
        assert_eq!(buffer_element_layout(&TypeKind::F32, &declared), None);
        assert_eq!(buffer_element_layout(&named("Undeclared"), &declared), None);
        assert_eq!(unbuffered_struct_field(&TypeKind::F32, &declared), None);
    }
}
