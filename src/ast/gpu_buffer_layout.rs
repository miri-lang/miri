// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a storage buffer lays out an element that is not a lone number: a
//! vector, or a struct of 32-bit numbers and vectors.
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
//! every field is a number the host stores at the width the device reads it
//! at: an `i32`, a `u32` or an `f32`, a vector of one of them, or a struct of
//! those. A field of any other type (an `int` the host keeps in 64 bits, a
//! `bool`, a string) keeps the struct out of a buffer, and
//! [`unbuffered_struct_field`] names it for the refusal.
//!
//! The type checker admits a buffer by this rule, the WGSL backend declares
//! the element struct the same layout describes, and the web bundle tells the
//! browser runtime the stride and each number's offset from it.

use crate::ast::gpu_wire::{
    buffer_element_wire, device_vector, DeclaredShape, DeclaredTypes, DeviceComponent, DeviceScalar,
};
use crate::ast::type_arguments::argument_type_at;
use crate::ast::types::{vec_dim, TypeKind};

/// One number of a buffer element: the fields and vector components that
/// reach it from the element, joined by `.`, the scalar it is, and its byte
/// offset in the element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferLane {
    pub path: String,
    pub scalar: DeviceScalar,
    pub offset: u32,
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

    /// The layout of one number at offset 0, reached by `path`.
    fn number(path: String, scalar: DeviceScalar) -> Self {
        let width = u32::from(scalar.byte_width());
        BufferElementLayout {
            size: width,
            align: width,
            lanes: vec![BufferLane {
                path,
                scalar,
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
                    scalar,
                    offset: index * width,
                })
                .collect(),
        }
    }
}

/// The names a vector's components are read by, in order.
const COMPONENT_NAMES: [&str; 4] = ["x", "y", "z", "w"];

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
/// a vector of one of them, or such a struct: the numbers the host stores at
/// the width the device reads them at. A struct holding itself is refused at
/// the field that reaches it again.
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
    if let Some(scalar) = unconverted_lane(kind) {
        return Ok(BufferElementLayout::number(path.to_string(), scalar));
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

    impl DeclaredTypes for Declared {
        fn declared_shape(&self, name: &str) -> DeclaredShape<'_> {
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
            ("Flag", "on"),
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

    #[test]
    fn test_a_number_and_an_undeclared_name_have_no_element_layout() {
        let declared = declared();
        assert_eq!(buffer_element_layout(&TypeKind::F32, &declared), None);
        assert_eq!(buffer_element_layout(&named("Undeclared"), &declared), None);
        assert_eq!(unbuffered_struct_field(&TypeKind::F32, &declared), None);
    }
}
