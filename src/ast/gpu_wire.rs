// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The GPU wire format: the one rule for how a scalar of each width lives on
//! the device and crosses the host/device boundary.
//!
//! The device has no 8- or 16-bit integers, and the portable (WebGPU) device
//! has no 64-bit integers either, so most integer widths travel in a 32-bit
//! lane: the host widens each narrow element on upload and narrows it back on
//! readback, and a 64-bit value is range-checked into the lane on upload and
//! extended back on readback. `float` is the host's `f64` default and travels
//! as `f32`, the same way `int` travels as `i32`. A float width the source
//! named (`f16`, `f32`, `f64`) keeps that width on the device.
//!
//! The type checker decides admissibility from this table, MIR lowering and
//! the host launch code decide the marshalling from it, and the WGSL backend
//! decides the declared device type from it — so none of them can disagree on
//! a width. Which types device code can hold at all is answered here too
//! ([`is_device_value`]), for the refusal of every other one and for the WGSL
//! backend that declares those values.

use crate::ast::literal::Literal;
use crate::ast::type_arguments::{argument_type, argument_type_at};
use crate::ast::types::{
    atomic_inner_kind, is_gpu_context_type, resolve_element_type_kind, vec_dim,
    BuiltinCollectionKind, TypeKind,
};

/// The scalar a value occupies on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceScalar {
    I32,
    U32,
    F16,
    F32,
    F64,
}

impl DeviceScalar {
    /// The Miri spelling of this scalar's type.
    pub fn name(self) -> &'static str {
        match self {
            DeviceScalar::I32 => "i32",
            DeviceScalar::U32 => "u32",
            DeviceScalar::F16 => "f16",
            DeviceScalar::F32 => "f32",
            DeviceScalar::F64 => "f64",
        }
    }

    /// Width of one device element in bytes.
    pub fn byte_width(self) -> u8 {
        match self {
            DeviceScalar::F16 => 2,
            DeviceScalar::I32 | DeviceScalar::U32 | DeviceScalar::F32 => 4,
            DeviceScalar::F64 => 8,
        }
    }

    /// The inclusive range of the integers an integer scalar holds; `None`
    /// for a float.
    pub fn integer_range(self) -> Option<(i128, i128)> {
        match self {
            DeviceScalar::I32 => Some((i32::MIN.into(), i32::MAX.into())),
            DeviceScalar::U32 => Some((0, u32::MAX.into())),
            DeviceScalar::F16 | DeviceScalar::F32 | DeviceScalar::F64 => None,
        }
    }

    /// Whether a shader may write the integer `value` as this scalar: an
    /// integer scalar holds its own range, and a 32-bit or wider float rounds
    /// any 64-bit integer, where `f16` has no value for one past 32 bits.
    pub fn takes_integer(self, value: i128) -> bool {
        match self.integer_range() {
            Some((min, max)) => (min..=max).contains(&value),
            None => self != DeviceScalar::F16,
        }
    }
}

/// How the host converts one element between its host width and its device
/// width. The discriminant is the per-buffer code the GPU runtime reads from
/// the launch descriptor, so the numbering is ABI and must not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WireConversion {
    /// Host and device bytes are identical.
    Identity = 0,
    /// Host `i64` to device `i32`: range-checked on upload, sign-extended on
    /// readback.
    NarrowI64 = 1,
    /// Host `u64` to device `u32`: range-checked on upload, zero-extended on
    /// readback.
    NarrowU64 = 2,
    /// Host `i8` to device `i32`: sign-extended on upload, truncated on
    /// readback.
    WidenI8 = 3,
    /// Host `u8` (or `bool`) to device `u32`: zero-extended on upload,
    /// truncated on readback.
    WidenU8 = 4,
    /// Host `i16` to device `i32`: sign-extended on upload, truncated on
    /// readback.
    WidenI16 = 5,
    /// Host `u16` to device `u32`: zero-extended on upload, truncated on
    /// readback.
    WidenU16 = 6,
    /// Host `f64` to device `f32`: rounded on upload, extended on readback.
    DemoteF64 = 7,
}

impl WireConversion {
    /// The code the GPU runtime reads for this conversion.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The inclusive integer range a value must lie in to survive the upload,
    /// for a conversion that can lose an integer value; `None` when every host
    /// value reaches the device intact (or, for `DemoteF64`, is rounded rather
    /// than refused).
    pub fn checked_range(self) -> Option<(i128, i128)> {
        match self {
            WireConversion::NarrowI64 => DeviceScalar::I32.integer_range(),
            WireConversion::NarrowU64 => DeviceScalar::U32.integer_range(),
            WireConversion::Identity
            | WireConversion::WidenI8
            | WireConversion::WidenU8
            | WireConversion::WidenI16
            | WireConversion::WidenU16
            | WireConversion::DemoteF64 => None,
        }
    }

    /// The integer the host's saturating conversion makes of the float
    /// `value`, for a conversion whose integers the device lane may not hold
    /// ([`Self::checked_range`]); `None` for every other.
    pub fn saturated_float(self, value: f64) -> Option<i128> {
        match self {
            WireConversion::NarrowI64 => Some(i128::from(value as i64)),
            WireConversion::NarrowU64 => Some(i128::from(value as u64)),
            WireConversion::Identity
            | WireConversion::WidenI8
            | WireConversion::WidenU8
            | WireConversion::WidenI16
            | WireConversion::WidenU16
            | WireConversion::DemoteF64 => None,
        }
    }

    /// Whether the host must convert the bytes rather than copy them.
    pub fn is_identity(self) -> bool {
        self == WireConversion::Identity
    }
}

/// The complete wire description of one scalar: its device scalar, its host
/// width in bytes, and the conversion between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireFormat {
    pub device: DeviceScalar,
    pub host_bytes: u8,
    pub conversion: WireConversion,
}

impl WireFormat {
    const fn new(device: DeviceScalar, host_bytes: u8, conversion: WireConversion) -> Self {
        WireFormat {
            device,
            host_bytes,
            conversion,
        }
    }
}

/// The wire format of a numeric scalar — the single table every GPU stage
/// reads. `None` for every non-numeric kind and for the 128-bit integers,
/// which have no device representation.
fn numeric_wire(kind: &TypeKind) -> Option<WireFormat> {
    use DeviceScalar as D;
    use WireConversion as C;
    let format = match kind {
        TypeKind::Int | TypeKind::I64 => WireFormat::new(D::I32, 8, C::NarrowI64),
        TypeKind::I32 => WireFormat::new(D::I32, 4, C::Identity),
        TypeKind::I16 => WireFormat::new(D::I32, 2, C::WidenI16),
        TypeKind::I8 => WireFormat::new(D::I32, 1, C::WidenI8),
        TypeKind::U64 => WireFormat::new(D::U32, 8, C::NarrowU64),
        TypeKind::U32 => WireFormat::new(D::U32, 4, C::Identity),
        TypeKind::U16 => WireFormat::new(D::U32, 2, C::WidenU16),
        TypeKind::U8 => WireFormat::new(D::U32, 1, C::WidenU8),
        TypeKind::Float => WireFormat::new(D::F32, 8, C::DemoteF64),
        TypeKind::F32 => WireFormat::new(D::F32, 4, C::Identity),
        TypeKind::F16 => WireFormat::new(D::F16, 2, C::Identity),
        TypeKind::F64 => WireFormat::new(D::F64, 8, C::Identity),
        TypeKind::I128
        | TypeKind::U128
        | TypeKind::Boolean
        | TypeKind::String
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Tuple(_)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_) => return None,
    };
    Some(format)
}

/// The scalar a numeric value of `kind` occupies anywhere on the device — a
/// kernel local, a buffer element, or a captured scalar. `None` for a
/// non-numeric kind.
pub fn device_scalar(kind: &TypeKind) -> Option<DeviceScalar> {
    numeric_wire(kind).map(|format| format.device)
}

/// One value a device variable holds by itself: a number in its scalar, or a
/// `bool`, which has no buffer layout but is a value like any other in code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceComponent {
    Bool,
    Number(DeviceScalar),
}

/// The single value device code holds a `kind` as; an `Atomic<T>` is held as
/// its `T`. `None` for every type that is no number or `bool`, and for the
/// 128-bit integers.
pub fn device_component(kind: &TypeKind) -> Option<DeviceComponent> {
    let held = atomic_inner_kind(kind).unwrap_or(kind);
    if matches!(held, TypeKind::Boolean) {
        return Some(DeviceComponent::Bool);
    }
    device_scalar(held).map(DeviceComponent::Number)
}

/// The dimension and the component of a `Vec2`, `Vec3` or `Vec4`; `None` for
/// every other type.
pub fn device_vector(kind: &TypeKind) -> Option<(u8, DeviceComponent)> {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return None;
    };
    let dim = vec_dim(name)?;
    let component = device_component(&argument_type_at(args, 0)?.kind)?;
    Some((dim, component))
}

/// Whether `kind` is a vector device code holds, passes to a function and
/// returns from one: a `Vec2`, `Vec3` or `Vec4` of `f32`, `i32` or `u32`, or
/// of the inferred `int` and `float` the device holds in those lanes. A vector
/// of any other component stays on the host.
pub fn is_device_lane_vector(kind: &TypeKind) -> bool {
    let TypeKind::Custom(name, Some(args)) = kind else {
        return false;
    };
    vec_dim(name).is_some()
        && argument_type_at(args, 0).is_some_and(|component| {
            matches!(
                component.kind,
                TypeKind::Int | TypeKind::Float | TypeKind::F32 | TypeKind::I32 | TypeKind::U32
            )
        })
}

/// Whether `kind` is an `Array<T, N>`, as the parser builds it or as the type
/// checker resolves it, which device code declares at its fixed size.
pub fn is_fixed_array(kind: &TypeKind) -> bool {
    if let TypeKind::Custom(name, Some(args)) = kind {
        return args.len() == 2
            && BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array);
    }
    matches!(kind, TypeKind::Array(_, _))
}

/// Whether device code can hold a value of type `kind` in a variable: a number
/// or `bool`, a vector of a device lane type ([`is_device_lane_vector`]), or a
/// fixed-size array of either. A tuple, a string, a struct, an array of arrays
/// or a vector of a component with no 32-bit lane has no device form.
pub fn is_device_value(kind: &TypeKind) -> bool {
    let is_element =
        |kind: &TypeKind| device_component(kind).is_some() || is_device_lane_vector(kind);
    is_element(kind)
        || (is_fixed_array(kind) && kind.sequence_element_kind().is_some_and(is_element))
}

/// What a program's own type is made of, as device code reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredShape<'d> {
    /// A struct declared without type parameters: each field's name and type,
    /// in the order the struct declares them.
    Struct(Vec<(&'d str, &'d TypeKind)>),
    /// An enum declared without type parameters, none of whose variants
    /// carries a payload.
    FieldlessEnum,
    /// Any other declaration, or a name nothing declares.
    Other,
}

/// The declarations a program's own types are read from: the type checker's
/// table, which every compiled body carries too.
pub trait DeclaredTypes {
    /// What the type declared as `name` is made of.
    fn declared_shape(&self, name: &str) -> DeclaredShape<'_>;
}

/// A table declaring no type, which a value spelled with built-in types alone
/// is judged against: a constant tuple's members, written as literals.
pub struct NoDeclaredTypes;

impl DeclaredTypes for NoDeclaredTypes {
    fn declared_shape(&self, _name: &str) -> DeclaredShape<'_> {
        DeclaredShape::Other
    }
}

/// A value of a program's own type that device code holds and passes by
/// value, with the members it is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAggregate<'d> {
    /// A struct: each field's name and type, in declaration order.
    Struct(Vec<(&'d str, &'d TypeKind)>),
    /// A tuple: each element's type, in order.
    Tuple(Vec<&'d TypeKind>),
    /// An enum without payloads, held as its discriminant.
    Enum,
}

/// The members of `kind` when device code holds it as a value of a program's
/// own type: a struct whose every field is a device member
/// ([`is_member_on_path`]), a tuple whose every element is one, or an enum none
/// of whose variants carries a payload. `None` for every other type, a generic
/// one included, for a launch context, which device code reads field by field,
/// and for a struct or tuple with no member, which WGSL has no struct for.
pub fn device_aggregate<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
) -> Option<DeviceAggregate<'d>> {
    aggregate_on_path(kind, declared, &mut Vec::new())
}

/// Whether device code holds a value of type `kind` in a variable: a value
/// [`is_device_value`] admits, or one of a program's own types
/// [`device_aggregate`] admits.
pub fn is_device_value_in<D: DeclaredTypes + ?Sized>(kind: &TypeKind, declared: &D) -> bool {
    is_device_value(kind) || device_aggregate(kind, declared).is_some()
}

/// Whether a device call passes or returns a value of type `kind`: a number,
/// a `bool`, a vector of a device lane type, or one of a program's own types
/// [`device_aggregate`] admits.
pub fn crosses_device_call<D: DeclaredTypes + ?Sized>(kind: &TypeKind, declared: &D) -> bool {
    device_component(kind).is_some()
        || is_device_lane_vector(kind)
        || device_aggregate(kind, declared).is_some()
}

/// [`device_aggregate`], refusing a struct already on `path`, the structs
/// being read around it, so a struct holding itself is no device value.
fn aggregate_on_path<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
    path: &mut Vec<&'d str>,
) -> Option<DeviceAggregate<'d>> {
    if let TypeKind::Tuple(elements) = kind {
        let elements = (elements.iter())
            .map(|element| argument_type(element).map(|ty| &ty.kind))
            .collect::<Option<Vec<_>>>()?;
        let is_held = !elements.is_empty()
            && (elements.iter()).all(|element| is_member_on_path(element, declared, path));
        return is_held.then_some(DeviceAggregate::Tuple(elements));
    }
    let TypeKind::Custom(name, args) = kind else {
        return None;
    };
    if is_gpu_context_type(kind) || args.as_ref().is_some_and(|args| !args.is_empty()) {
        return None;
    }
    match declared.declared_shape(name) {
        DeclaredShape::Struct(fields) => {
            if fields.is_empty() || path.contains(&name.as_str()) {
                return None;
            }
            path.push(name);
            let is_held =
                (fields.iter()).all(|(_, field)| is_member_on_path(field, declared, path));
            path.pop();
            is_held.then_some(DeviceAggregate::Struct(fields))
        }
        DeclaredShape::FieldlessEnum => Some(DeviceAggregate::Enum),
        DeclaredShape::Other => None,
    }
}

/// Whether a field of a struct or an element of a tuple device code holds can
/// be of type `kind`: a number held in a 32-bit lane, a `bool`, a vector of a
/// device lane type, a fixed-size array of those, or a program's own type
/// [`device_aggregate`] admits. A 16- or 64-bit float keeps its width on the
/// device, which no member does, and an atomic lives only in a buffer.
/// The structs being read around `kind` are on `path`.
fn is_member_on_path<'d, D: DeclaredTypes + ?Sized>(
    kind: &'d TypeKind,
    declared: &'d D,
    path: &mut Vec<&'d str>,
) -> bool {
    is_member_leaf(kind)
        || (is_fixed_array(kind) && kind.sequence_element_kind().is_some_and(is_member_leaf))
        || aggregate_on_path(kind, declared, path).is_some()
}

/// Whether `kind` is a number held in a 32-bit lane, a `bool` or a vector of
/// a device lane type, and no atomic.
fn is_member_leaf(kind: &TypeKind) -> bool {
    if atomic_inner_kind(kind).is_some() {
        return false;
    }
    match device_component(kind) {
        Some(DeviceComponent::Bool) => true,
        Some(DeviceComponent::Number(scalar)) => scalar.byte_width() == 4,
        None => is_device_lane_vector(kind),
    }
}

/// The wire format of a storage-buffer element of type `kind`, or `None` when
/// such an element cannot live in a device buffer. `bool` is refused because
/// WGSL forbids it in `var<storage>`.
pub fn buffer_element_wire(kind: &TypeKind) -> Option<WireFormat> {
    numeric_wire(kind)
}

/// An element of a constant table that its device lane cannot hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneOverflow {
    /// The element's position in the table.
    pub index: usize,
    /// The element's value.
    pub value: i128,
    /// The scalar the element is held in on the device.
    pub lane: DeviceScalar,
    /// The inclusive range of values that lane holds.
    pub range: (i128, i128),
}

/// The first of `elements`, the integer literals of a constant table of
/// `element` values, that the device lane `element` is held in cannot hold:
/// a 64-bit integer the device holds in a 32-bit lane. A kernel spells such a
/// table as the literal it holds, so an element outside the lane is a shader
/// the device refuses rather than a value narrowed on upload.
pub fn first_element_outside_lane<'l>(
    element: &TypeKind,
    elements: impl IntoIterator<Item = &'l Literal>,
) -> Option<LaneOverflow> {
    let wire = buffer_element_wire(element)?;
    let range @ (min, max) = wire.conversion.checked_range()?;
    (elements.into_iter().enumerate())
        .filter_map(|(index, literal)| match literal {
            Literal::Integer(integer) => Some((index, integer.as_i128()?)),
            Literal::Float(_)
            | Literal::String(_)
            | Literal::Boolean(_)
            | Literal::Identifier(_)
            | Literal::Regex(_)
            | Literal::None => None,
        })
        .find(|&(_, value)| value < min || value > max)
        .map(|(index, value)| LaneOverflow {
            index,
            value,
            lane: wire.device,
            range,
        })
}

/// The integer the host makes of the float `value` cast to `target`, when the
/// device lane `target` is held in cannot hold it: the host saturates at the
/// bounds of a 64-bit integer, which the device holds in a 32-bit lane.
pub fn float_cast_outside_lane(target: &TypeKind, value: f64) -> Option<LaneOverflow> {
    let wire = buffer_element_wire(target)?;
    let range @ (min, max) = wire.conversion.checked_range()?;
    let saturated = wire.conversion.saturated_float(value)?;
    (saturated < min || saturated > max).then_some(LaneOverflow {
        index: 0,
        value: saturated,
        lane: wire.device,
        range,
    })
}

/// The wire format of a host scalar captured into a kernel, or `None` when it
/// cannot be captured. Captures are pooled into one uniform block of 32-bit
/// fields, so a capture must travel in a 32-bit lane: `f16` and `f64` keep
/// their named widths on the device and are refused, and `bool` travels as a
/// `u32` the kernel reads back as a `bool`.
pub fn scalar_capture_wire(kind: &TypeKind) -> Option<WireFormat> {
    if matches!(kind, TypeKind::Boolean) {
        return Some(WireFormat::new(
            DeviceScalar::U32,
            1,
            WireConversion::WidenU8,
        ));
    }
    numeric_wire(kind).filter(|format| format.device.byte_width() == 4)
}

/// The conversion every element of a buffer-backed collection of type
/// `collection` (`Array<T, N>`, `List<T>`, or their resolved envelopes) needs
/// between host and device. `Identity` for an element with no scalar wire
/// format of its own — a `VecN` or `Atomic` element, which is admitted only at
/// a 32-bit component width the host already stores.
pub fn buffer_conversion(collection: &TypeKind) -> WireConversion {
    collection_element_kind(collection)
        .and_then(|element| buffer_element_wire(&element))
        .map_or(WireConversion::Identity, |format| format.conversion)
}

/// How many low bits of its 32-bit lane a device integer of `kind` holds, for
/// an integer narrower than the lane (`i8`/`u8`: 8, `i16`/`u16`: 16); `None`
/// for every kind that fills its lane or is not an integer. The device
/// computes such a value at the full lane width, so every result has to be
/// brought back to these bits — sign-extended for a signed kind,
/// zero-extended for an unsigned one — before it is read.
pub fn sub_lane_bits(kind: &TypeKind) -> Option<u32> {
    match numeric_wire(kind)?.conversion {
        WireConversion::WidenI8 | WireConversion::WidenU8 => Some(8),
        WireConversion::WidenI16 | WireConversion::WidenU16 => Some(16),
        WireConversion::Identity
        | WireConversion::NarrowI64
        | WireConversion::NarrowU64
        | WireConversion::DemoteF64 => None,
    }
}

/// The element kind of a buffer-backed collection type, or `None` for any
/// other type.
pub fn collection_element_kind(collection: &TypeKind) -> Option<TypeKind> {
    if let TypeKind::Array(element, _) | TypeKind::List(element) = collection {
        return resolve_element_type_kind(element);
    }
    if let TypeKind::Custom(name, Some(args)) = collection {
        if matches!(
            BuiltinCollectionKind::from_name(name),
            Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List)
        ) {
            return args.first().and_then(resolve_element_type_kind);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEGER_KINDS: [TypeKind; 9] = [
        TypeKind::Int,
        TypeKind::I8,
        TypeKind::I16,
        TypeKind::I32,
        TypeKind::I64,
        TypeKind::U8,
        TypeKind::U16,
        TypeKind::U32,
        TypeKind::U64,
    ];

    fn buffer(kind: &TypeKind) -> WireFormat {
        buffer_element_wire(kind).unwrap_or_else(|| panic!("{kind:?} should be a buffer element"))
    }

    #[test]
    fn test_every_integer_width_travels_in_a_32_bit_lane() {
        for kind in INTEGER_KINDS {
            assert_eq!(buffer(&kind).device.byte_width(), 4, "{kind:?}");
        }
    }

    #[test]
    fn test_integer_lane_signedness_follows_the_source_type() {
        for kind in [
            TypeKind::Int,
            TypeKind::I8,
            TypeKind::I16,
            TypeKind::I32,
            TypeKind::I64,
        ] {
            assert_eq!(buffer(&kind).device, DeviceScalar::I32, "{kind:?}");
        }
        for kind in [TypeKind::U8, TypeKind::U16, TypeKind::U32, TypeKind::U64] {
            assert_eq!(buffer(&kind).device, DeviceScalar::U32, "{kind:?}");
        }
    }

    #[test]
    fn test_host_width_is_the_width_the_source_named() {
        let expected = [
            (TypeKind::Int, 8),
            (TypeKind::I8, 1),
            (TypeKind::I16, 2),
            (TypeKind::I32, 4),
            (TypeKind::I64, 8),
            (TypeKind::U8, 1),
            (TypeKind::U16, 2),
            (TypeKind::U32, 4),
            (TypeKind::U64, 8),
            (TypeKind::Float, 8),
            (TypeKind::F16, 2),
            (TypeKind::F32, 4),
            (TypeKind::F64, 8),
        ];
        for (kind, bytes) in expected {
            assert_eq!(buffer(&kind).host_bytes, bytes, "{kind:?}");
        }
    }

    /// The conversion is the identity exactly when host and device widths
    /// agree, so no element is ever copied at the wrong stride.
    #[test]
    fn test_conversion_is_identity_exactly_when_the_widths_agree() {
        for kind in INTEGER_KINDS.into_iter().chain([
            TypeKind::Float,
            TypeKind::F16,
            TypeKind::F32,
            TypeKind::F64,
        ]) {
            let format = buffer(&kind);
            assert_eq!(
                format.conversion.is_identity(),
                format.host_bytes == format.device.byte_width(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn test_only_64_bit_integers_are_range_checked() {
        assert_eq!(
            buffer(&TypeKind::I64).conversion.checked_range(),
            Some((i128::from(i32::MIN), i128::from(i32::MAX)))
        );
        assert_eq!(
            buffer(&TypeKind::U64).conversion.checked_range(),
            Some((0, i128::from(u32::MAX)))
        );
        for kind in [TypeKind::I8, TypeKind::U16, TypeKind::I32, TypeKind::Float] {
            assert_eq!(buffer(&kind).conversion.checked_range(), None, "{kind:?}");
        }
    }

    #[test]
    fn test_an_integer_scalar_takes_its_own_range_and_a_wide_float_any_integer() {
        let (low, high) = (i128::from(i32::MIN), i128::from(u32::MAX));
        assert!(DeviceScalar::I32.takes_integer(low));
        assert!(!DeviceScalar::I32.takes_integer(low - 1));
        assert!(!DeviceScalar::I32.takes_integer(high));
        assert!(DeviceScalar::U32.takes_integer(high));
        assert!(!DeviceScalar::U32.takes_integer(high + 1));
        assert!(!DeviceScalar::U32.takes_integer(-1));
        assert!(DeviceScalar::F32.takes_integer(high + 1));
        assert!(DeviceScalar::F64.takes_integer(low - 1));
        assert!(!DeviceScalar::F16.takes_integer(high + 1));
    }

    #[test]
    fn test_named_float_widths_keep_their_width_and_float_travels_as_f32() {
        assert_eq!(buffer(&TypeKind::Float).device, DeviceScalar::F32);
        assert_eq!(buffer(&TypeKind::F16).device, DeviceScalar::F16);
        assert_eq!(buffer(&TypeKind::F64).device, DeviceScalar::F64);
    }

    #[test]
    fn test_bool_is_a_capture_but_not_a_buffer_element() {
        assert_eq!(buffer_element_wire(&TypeKind::Boolean), None);
        let capture = scalar_capture_wire(&TypeKind::Boolean)
            .unwrap_or_else(|| panic!("bool should be capturable"));
        assert_eq!(capture.device, DeviceScalar::U32);
        assert_eq!(capture.conversion, WireConversion::WidenU8);
    }

    #[test]
    fn test_captures_refuse_widths_that_are_not_a_32_bit_lane() {
        for kind in [TypeKind::F16, TypeKind::F64, TypeKind::I128, TypeKind::U128] {
            assert_eq!(scalar_capture_wire(&kind), None, "{kind:?}");
        }
        for kind in INTEGER_KINDS
            .into_iter()
            .chain([TypeKind::Float, TypeKind::F32])
        {
            assert_eq!(
                scalar_capture_wire(&kind),
                buffer_element_wire(&kind),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn test_non_numeric_kinds_have_no_wire_format() {
        for kind in [
            TypeKind::String,
            TypeKind::Void,
            TypeKind::I128,
            TypeKind::U128,
        ] {
            assert_eq!(buffer_element_wire(&kind), None, "{kind:?}");
            assert_eq!(device_scalar(&kind), None, "{kind:?}");
        }
    }

    #[test]
    fn test_buffer_conversion_reads_the_collection_element() {
        use crate::ast::types::Type;
        use crate::error::syntax::Span;
        let element = |kind: TypeKind| {
            let ty = Type::new(kind, Span::new(0, 0));
            Box::new(crate::ast::type_arguments::type_argument(ty))
        };
        assert_eq!(
            buffer_conversion(&TypeKind::List(element(TypeKind::I16))),
            WireConversion::WidenI16
        );
        let list_envelope = TypeKind::Custom(
            BuiltinCollectionKind::List.name().to_string(),
            Some(vec![*element(TypeKind::I64)]),
        );
        assert_eq!(buffer_conversion(&list_envelope), WireConversion::NarrowI64);
        assert_eq!(
            buffer_conversion(&TypeKind::List(element(TypeKind::F32))),
            WireConversion::Identity
        );
        assert_eq!(buffer_conversion(&TypeKind::I64), WireConversion::Identity);
    }

    #[test]
    fn test_only_sub_word_integers_occupy_part_of_their_lane() {
        assert_eq!(sub_lane_bits(&TypeKind::I8), Some(8));
        assert_eq!(sub_lane_bits(&TypeKind::U8), Some(8));
        assert_eq!(sub_lane_bits(&TypeKind::I16), Some(16));
        assert_eq!(sub_lane_bits(&TypeKind::U16), Some(16));
        for kind in [
            TypeKind::Int,
            TypeKind::I32,
            TypeKind::I64,
            TypeKind::U32,
            TypeKind::U64,
            TypeKind::Float,
            TypeKind::F16,
            TypeKind::Boolean,
        ] {
            assert_eq!(sub_lane_bits(&kind), None, "{kind:?}");
        }
    }

    fn vector_of(name: &str, component: TypeKind) -> TypeKind {
        let component =
            crate::ast::types::Type::new(component, crate::error::syntax::Span::new(0, 0));
        TypeKind::Custom(
            name.to_string(),
            Some(vec![crate::ast::type_arguments::type_argument(component)]),
        )
    }

    /// A call passes a vector of a 32-bit lane, and of the inferred `int` and
    /// `float` held in one, and no other.
    #[test]
    fn test_a_lane_vector_has_a_32_bit_or_inferred_component() {
        use crate::ast::types::{VEC2_TYPE_NAME, VEC3_TYPE_NAME, VEC4_TYPE_NAME};
        for name in [VEC2_TYPE_NAME, VEC3_TYPE_NAME, VEC4_TYPE_NAME] {
            for lane in [
                TypeKind::F32,
                TypeKind::I32,
                TypeKind::U32,
                TypeKind::Int,
                TypeKind::Float,
            ] {
                assert!(
                    is_device_lane_vector(&vector_of(name, lane.clone())),
                    "{name}<{lane:?}>"
                );
            }
            for laneless in [
                TypeKind::F64,
                TypeKind::I64,
                TypeKind::U64,
                TypeKind::F16,
                TypeKind::I16,
                TypeKind::U8,
                TypeKind::Boolean,
            ] {
                assert!(
                    !is_device_lane_vector(&vector_of(name, laneless.clone())),
                    "{name}<{laneless:?}>"
                );
            }
        }
        assert!(!is_device_lane_vector(&TypeKind::F32));
        assert!(!is_device_lane_vector(&vector_of("Widget", TypeKind::F32)));
    }

    /// Device code holds a vector, and a fixed-size array of vectors, only
    /// when the vector's component has a device lane.
    #[test]
    fn test_device_code_holds_only_lane_vectors() {
        use crate::ast::type_arguments::{type_argument, value_argument};
        use crate::ast::types::{Type, VEC2_TYPE_NAME};
        let array_of = |element: TypeKind| {
            let element = type_argument(Type::new(element, crate::error::syntax::Span::new(0, 0)));
            TypeKind::Array(Box::new(element), Box::new(value_argument(2)))
        };
        for lane in [
            TypeKind::F32,
            TypeKind::I32,
            TypeKind::U32,
            TypeKind::Int,
            TypeKind::Float,
        ] {
            let vector = vector_of(VEC2_TYPE_NAME, lane);
            assert!(is_device_value(&vector), "{vector:?}");
            assert!(
                is_device_value(&array_of(vector.clone())),
                "[{vector:?}; 2]"
            );
        }
        for laneless in [TypeKind::F64, TypeKind::I64, TypeKind::U64] {
            let vector = vector_of(VEC2_TYPE_NAME, laneless);
            assert!(!is_device_value(&vector), "{vector:?}");
            assert!(
                !is_device_value(&array_of(vector.clone())),
                "[{vector:?}; 2]"
            );
        }
    }

    /// A type table of `structs`, each a name and its fields, and `enums`,
    /// the names of enums without payloads.
    struct Declared {
        structs: Vec<(&'static str, Vec<(&'static str, TypeKind)>)>,
        enums: Vec<&'static str>,
    }

    impl DeclaredTypes for Declared {
        fn declared_shape(&self, name: &str) -> DeclaredShape<'_> {
            if self.enums.contains(&name) {
                return DeclaredShape::FieldlessEnum;
            }
            match self.structs.iter().find(|(declared, _)| *declared == name) {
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

    fn tuple_of(elements: Vec<TypeKind>) -> TypeKind {
        use crate::ast::type_arguments::type_argument;
        let span = crate::error::syntax::Span::new(0, 0);
        TypeKind::Tuple(
            (elements.into_iter())
                .map(|kind| type_argument(crate::ast::types::Type::new(kind, span)))
                .collect(),
        )
    }

    fn declared() -> Declared {
        Declared {
            structs: vec![
                (
                    "Light",
                    vec![("red", TypeKind::F32), ("on", TypeKind::Boolean)],
                ),
                (
                    "Beam",
                    vec![("light", named("Light")), ("count", TypeKind::Int)],
                ),
                ("Wide", vec![("x", TypeKind::F64)]),
                ("Half", vec![("x", TypeKind::F16)]),
                ("Holder", vec![("wide", named("Wide"))]),
                ("Loop", vec![("next", named("Loop"))]),
                ("Empty", vec![]),
            ],
            enums: vec!["Phase"],
        }
    }

    /// A struct of 32-bit numbers and bools is a device value, and so is one
    /// holding such a struct, with its fields in declaration order.
    #[test]
    fn test_a_struct_of_device_members_is_a_device_aggregate() {
        let declared = declared();
        let light = named("Light");
        assert_eq!(
            device_aggregate(&light, &declared),
            Some(DeviceAggregate::Struct(vec![
                ("red", &TypeKind::F32),
                ("on", &TypeKind::Boolean)
            ]))
        );
        assert!(is_device_value_in(&named("Beam"), &declared));
        assert!(crosses_device_call(&named("Beam"), &declared));
    }

    /// A member the device holds at no 32-bit width, nested or not, keeps
    /// the struct on the host, as does a struct holding itself or nothing.
    #[test]
    fn test_a_struct_with_a_member_the_device_cannot_hold_is_none() {
        let declared = declared();
        for name in ["Wide", "Half", "Holder", "Loop", "Empty", "Undeclared"] {
            assert_eq!(device_aggregate(&named(name), &declared), None, "{name}");
            assert!(!is_device_value_in(&named(name), &declared), "{name}");
        }
    }

    #[test]
    fn test_a_tuple_of_device_members_is_a_device_aggregate() {
        let declared = declared();
        let pair = tuple_of(vec![TypeKind::F32, named("Phase")]);
        assert_eq!(
            device_aggregate(&pair, &declared),
            Some(DeviceAggregate::Tuple(vec![
                &TypeKind::F32,
                &named("Phase")
            ]))
        );
        assert_eq!(device_aggregate(&tuple_of(vec![]), &declared), None);
        let wide = tuple_of(vec![TypeKind::F64, TypeKind::F32]);
        assert_eq!(device_aggregate(&wide, &declared), None);
    }

    #[test]
    fn test_an_enum_without_payloads_is_held_as_its_discriminant() {
        assert_eq!(
            device_aggregate(&named("Phase"), &declared()),
            Some(DeviceAggregate::Enum)
        );
    }

    /// The launch context is read field by field, never held whole, even when
    /// a table declares a struct of its name.
    #[test]
    fn test_a_launch_context_is_no_device_aggregate() {
        use crate::ast::types::DIM3_TYPE_NAME;
        let declared = Declared {
            structs: vec![(DIM3_TYPE_NAME, vec![("x", TypeKind::U32)])],
            enums: vec![],
        };
        assert_eq!(device_aggregate(&named(DIM3_TYPE_NAME), &declared), None);
    }

    /// The runtime decodes these codes; renumbering one would silently apply
    /// the wrong conversion to every buffer that uses it.
    #[test]
    fn test_conversion_codes_are_the_runtime_abi() {
        assert_eq!(WireConversion::Identity.code(), 0);
        assert_eq!(WireConversion::NarrowI64.code(), 1);
        assert_eq!(WireConversion::NarrowU64.code(), 2);
        assert_eq!(WireConversion::WidenI8.code(), 3);
        assert_eq!(WireConversion::WidenU8.code(), 4);
        assert_eq!(WireConversion::WidenI16.code(), 5);
        assert_eq!(WireConversion::WidenU16.code(), 6);
        assert_eq!(WireConversion::DemoteF64.code(), 7);
    }
}
