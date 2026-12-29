// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Utility functions for the type checker.
//!
//! This module provides helper functions for:
//! - Type predicates (is_numeric, is_integer)
//! - Visibility checking
//! - Type expression manipulation
//! - Error reporting

use super::context::{
    class_is_extended, resolve_method_source, ClassDefinition, Context, GenericDefinition,
    MethodInfo, TypeDefinition,
};
use super::diagnostics::{spelled, ReportKey};
use super::substitution::{ancestry_from_clause, ancestry_pins, apply_generic_sub};
use super::TypeChecker;
use crate::ast::factory::make_type;
use crate::ast::gpu_wire::{
    buffer_element_wire, device_aggregate, is_device_lane_vector, DeclaredShape, DeclaredTypes,
};
use crate::ast::type_arguments::{rewritten, value_argument, TypeArgKind, TypeArgument, ValueArg};
use crate::ast::types::{
    is_range_type_name, is_vector_component, scalar_width, vec_dim, vec_type_dim,
    BuiltinCollectionKind, Type, TypeKind, ACCELERABLE_TRAIT_NAME, ATOMIC_TYPE_NAME,
    DIM3_TYPE_NAME, FRAME_INPUT_TYPE_NAME, GPU_CONTEXT_TYPE_NAME, ITERABLE_TRAIT_NAME,
    KERNEL_TYPE_NAME, LINEAR_TYPE_NAME, LIST_LOWERCASE_ALIAS, SET_LOWERCASE_ALIAS, TUPLE_TYPE_NAME,
    VECTOR_COMPONENT_TYPE_NAMES, WARP_CONTEXT_TYPE_NAME,
};
use crate::ast::ExpressionKind;
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::diagnostics::RepairRequest;
use crate::error::format::find_best_match;
use crate::error::syntax::Span;
use crate::error::type_error::TypeError;
use crate::type_checker::type_mismatch::{MismatchExtras, TypeSides};
use crate::type_checker::value_class::{
    held_value_layout, value_class, LayoutScope, ValueClass, WordRole,
};

/// The element type a definition that names `Iterable` without an argument
/// yields.
///
/// A class writes `implements Iterable` bare only inside a declaration that is
/// still being checked, or in one the parser already reported on. Standing in
/// the trait's own parameter keeps the loop variable typed as something rather
/// than collapsing it to the iterable's own type.
/// The one type every element of a tuple has, or `None` when two differ.
///
/// Elements of one type sit at one stride, which is how indexing by a value, a
/// `for` loop and the tuple class's methods reach them. Types count as one only
/// when they are the same type, not merely compatible: an `i32` and an `int`
/// are laid out at different widths. A type an earlier error left unknown
/// matches any, so the earlier error is not reported twice.
pub(crate) fn uniform_element_type(element_types: &[Type]) -> Option<&Type> {
    let (first, rest) = element_types.split_first()?;
    let is_unknown = |ty: &Type| matches!(ty.kind, TypeKind::Error);
    rest.iter()
        .all(|ty| ty.kind == first.kind || is_unknown(ty) || is_unknown(first))
        .then_some(first)
}

/// The arguments the tuple class is reached at for a tuple of `length`
/// elements of the type `element` spells: the element type, then the length
/// as the class's value parameter. Each shape of tuple is its own instance,
/// so a method's `self` is that tuple as it is held.
pub(crate) fn tuple_class_arguments(element: TypeArgument, length: usize) -> [TypeArgument; 2] {
    [element, value_argument(length as i128)]
}

fn unspecified_element_type() -> Type {
    make_type(TypeKind::Generic(
        "T".to_string(),
        crate::ast::bounds::Bounds::none(),
    ))
}

/// `generics` paired with `args` by position, empty when the definition
/// declares none or is reached at a different number than it declares —
/// neither pairing would be anything but a guess, and a type left spelled as
/// its parameter is what every caller already handles.
fn generic_substitution(
    generics: Option<&[GenericDefinition]>,
    args: &[Type],
) -> std::collections::HashMap<String, Type> {
    let Some(generics) = generics else {
        return std::collections::HashMap::new();
    };
    if generics.len() != args.len() {
        return std::collections::HashMap::new();
    }
    generics
        .iter()
        .zip(args)
        .map(|(generic, arg)| (generic.name.clone(), arg.clone()))
        .collect()
}

/// Whether releasing the last reference to a `type_name` value runs a drop hook.
///
/// A struct holds data only and runs none. An enum runs the hook it declares.
/// A class runs the `drop`
/// [`resolve_method_source`] resolves for it, the order every inherited method
/// follows: the nearest class in its chain declaring `drop` with a body, else
/// a default a trait in its chain supplies. So a subclass inherits its base's
/// hook over a default its own traits supply, an override replaces both, and
/// a trait default `fn drop(self)` is a hook for every class whose chain gives
/// `drop` no body. The chain is walked through the definitions rather than
/// read off a flag stored at declaration, because a subclass may be declared
/// before its base.
pub fn has_drop_hook(
    type_name: &str,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    match type_definitions.get(type_name) {
        Some(TypeDefinition::Class(_)) => {
            resolve_method_source(type_definitions, type_name, DROP_HOOK_NAME)
                .is_some_and(|source| is_drop_hook_signature(source.info()))
        }
        Some(TypeDefinition::Enum(def)) => def
            .methods
            .get(DROP_HOOK_NAME)
            .is_some_and(is_drop_hook_signature),
        None
        | Some(TypeDefinition::Struct(_))
        | Some(TypeDefinition::Generic(_))
        | Some(TypeDefinition::Alias(_))
        | Some(TypeDefinition::Trait(_)) => false,
    }
}

/// Whether a registered `drop` method has the hook's shape: an instance method
/// a caller passes nothing. The registered signature leaves the receiver out.
fn is_drop_hook_signature(method: &MethodInfo) -> bool {
    method.params.is_empty() && !method.is_static
}

/// Whether the trait `trait_name`, or a trait it extends, declares the drop
/// hook. A value held at such a trait runs its own class's hook when it is
/// released, through the vtable's drop slot.
pub fn trait_declares_drop_hook(
    trait_name: &str,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    let mut pending = vec![trait_name];
    let mut seen = std::collections::HashSet::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name) {
            continue;
        }
        let Some(TypeDefinition::Trait(def)) = type_definitions.get(name) else {
            continue;
        };
        if def
            .methods
            .get(DROP_HOOK_NAME)
            .is_some_and(is_drop_hook_signature)
        {
            return true;
        }
        pending.extend(def.parent_traits.iter().map(String::as_str));
    }
    false
}

/// Whether a value of this type runs a drop hook, so that `value.drop()` calls
/// that hook rather than an ordinary method. A generic parameter runs the hook
/// its bound runs, and a value held at a trait declaring the hook runs its own
/// class's.
pub fn runs_drop_hook(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    if let TypeKind::Custom(name, _) = kind {
        return has_drop_hook(name, type_definitions)
            || trait_declares_drop_hook(name, type_definitions);
    }
    if let TypeKind::Generic(_, bounds) = kind {
        return bounds.entail(|bound| runs_drop_hook(&bound.ty.kind, type_definitions));
    }
    false
}

/// Whether consuming a value of `kind` hands its reference on: an optional
/// one when its payload does, else its type runs a drop hook of its own, or
/// it is a resource ([`ResourceTypes`]) held as a counted block its holder
/// gives up whole: at a trait, at a class another class extends, or a list,
/// set or map holding a resource. The one predicate both the consumption check and
/// the owned parameters ([`super::kept_parameters`]) read. `resources`
/// are the resources decided over `type_definitions`.
pub(crate) fn hands_on_a_reference(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    resources: &ResourceTypes,
) -> bool {
    if let TypeKind::Option(payload) = kind {
        return hands_on_a_reference(&payload.kind, type_definitions, resources);
    }
    let is_held_at_a_supertype = || {
        matches!(kind, TypeKind::Custom(name, _)
            if matches!(type_definitions.get(name), Some(TypeDefinition::Trait(_)))
                || class_is_extended(name, type_definitions))
    };
    let is_growable_collection = matches!(
        kind.as_builtin_collection(),
        Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Set | BuiltinCollectionKind::Map)
    );
    if resources.holds(kind) && (is_held_at_a_supertype() || is_growable_collection) {
        return true;
    }
    runs_drop_hook(kind, type_definitions)
}

pub use super::resource_types::{add_instantiation, Instantiations, ResourceTypes};

/// Whether `Array<T, N>()` can hand back storage for an element of type `kind`.
///
/// The constructor allocates its elements zeroed, so an element is admissible
/// only when a run of zero bytes is already a valid value of its type. That
/// holds for a scalar, for a type parameter — which is instantiated at one — and
/// for the two wrappers a collection stores inside its own bytes: a vector of
/// a scalar component, held as those components, and an `Atomic`, which is a
/// scalar in a struct's clothing. It holds for a struct held as its bytes
/// when it holds for every field. It does not hold for a value reached through
/// a reference, whose zero word is a null pointer, so a string, a collection,
/// a closure, a class and a struct holding any of them are refused, nor for an
/// enum, whose zero is whichever variant sorts first rather than one the
/// program wrote.
///
/// The answer is read off the type's value class: a scalar, an open type
/// parameter, an untracked word and a value held as its bytes with no
/// managed interior are valid at zero; a counted reference or a nullable
/// pointer to one is not. A bare name the program does not define is a type
/// parameter (`Self` among them), instantiated at a type answering here.
pub fn is_zero_fillable_element(kind: &TypeKind, scope: LayoutScope<'_>) -> bool {
    if vec_type_dim(kind).is_some() && held_value_layout(kind, scope).is_some() {
        return true;
    }
    if let TypeKind::Custom(name, args) = kind {
        if name == ATOMIC_TYPE_NAME {
            return true;
        }
        match scope.definitions.get(name) {
            Some(TypeDefinition::Struct(definition)) => {
                return is_zero_fillable_struct(kind, definition, args.as_deref(), scope);
            }
            Some(TypeDefinition::Enum(_)) => return false,
            None if args.is_none() => return true,
            Some(_) | None => {}
        }
    }
    match value_class(kind, scope) {
        ValueClass::Scalar(_)
        | ValueClass::Word(WordRole::Parameter | WordRole::Untracked)
        | ValueClass::Bitwise(_) => true,
        ValueClass::Word(WordRole::NullablePointer) | ValueClass::Managed => false,
    }
}

/// Whether a run of zero bytes is a valid value of the struct `kind`, which
/// `definition` declares and `args` instantiates: it is held as its bytes, and
/// zero is a valid value of every field at those arguments.
fn is_zero_fillable_struct(
    kind: &TypeKind,
    definition: &super::context::StructDefinition,
    args: Option<&[TypeArgument]>,
    scope: LayoutScope<'_>,
) -> bool {
    held_value_layout(kind, scope).is_some()
        && definition.fields.iter().all(|(_, field, _)| {
            let field = crate::type_checker::generics::substitute_generic_field_kind(
                &field.kind,
                args,
                definition.generics.as_ref(),
            );
            is_zero_fillable_element(&field, scope)
        })
}

/// Device representability of a *scalar* leaf type — the single source of truth
/// the three GPU type predicates ([`is_gpu_compatible`], [`is_gpu_buffer_element`],
/// and the accelerable element bound) all derive from, so they can never
/// disagree on a scalar.
///
/// The classes form a strict capability ladder (`Storage` ⊂ kernel-usable):
/// a `Storage` scalar is usable everywhere a `KernelOnly` scalar is, plus as a
/// WGSL `var<storage>` element and a gpu-resident binding leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuScalarClass {
    /// Representable as a WGSL storage-buffer element — and therefore also as a
    /// kernel-body value and a gpu-resident binding leaf. The numeric scalars
    /// with a fixed device layout.
    Storage,
    /// Usable as a value inside a `gpu fn` body, but NOT as a storage-buffer
    /// element or a gpu-resident binding leaf. `Boolean` (WGSL `bool` is barred
    /// from `var<storage>`), the soft-fail propagation types `Void`/`Error`,
    /// and the 128-bit integers (no portable device representation, but valid as
    /// in-kernel locals).
    KernelOnly,
    /// Not a device-representable scalar in any position — or not a scalar at
    /// all (containers, context types, and generics are classified by the
    /// predicate that owns them, not here).
    Forbidden,
}

/// Classifies a scalar `TypeKind` for GPU use. Container, context, and generic
/// types are `Forbidden` here: each predicate decides those for itself and only
/// consults this classifier for the scalar leaves, keeping the scalar verdict in
/// exactly one place.
///
/// A scalar is `Storage` exactly when the GPU wire format gives it a buffer
/// element layout ([`buffer_element_wire`]), so admissibility cannot drift from
/// the marshalling the launch performs.
pub fn gpu_scalar_class(kind: &TypeKind) -> GpuScalarClass {
    if buffer_element_wire(kind).is_some() {
        return GpuScalarClass::Storage;
    }
    match kind {
        TypeKind::Boolean | TypeKind::Void | TypeKind::Error | TypeKind::I128 | TypeKind::U128 => {
            GpuScalarClass::KernelOnly
        }

        // The numeric kinds all have a buffer wire format and are classified
        // `Storage` above; they are listed so a new `TypeKind` variant must be
        // classified here.
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_)
        | TypeKind::Meta(_)
        | TypeKind::RawPtr
        | TypeKind::Identifier
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(_, _) => GpuScalarClass::Forbidden,
    }
}

/// Determines whether a type is permitted inside a `gpu fn` body.
///
/// GPU kernels execute on the device with no heap allocator, no I/O, and no
/// string runtime — so only a strict subset of types may cross the call /
/// variable boundary in kernel code:
///
/// - Numeric primitives (all signed/unsigned integer widths, `Float`, `F32`,
///   `F64`) and `Boolean`.
/// - `Void` and `Error` (for soft-fail propagation of upstream errors).
/// - The compiler-builtin GPU types (`Dim3`, `GpuContext`, `Kernel`), the
///   builtin `Array<T>`, and the fixed-size `[T; N]` form, where the element
///   type `T` is itself GPU-compatible.
/// - `Generic` parameters — actual compatibility is enforced at the
///   instantiation site.
///
/// Everything else — `String`, heap collections (`List`, `Map`, `Set`),
/// `Tuple`, `Option`, `Result`, `Future`, function values, raw pointers,
/// user classes — is rejected. The check is structural and never
/// dispatches on stdlib names by string match: GPU builtins are looked up
/// via the canonical constants in [`crate::ast::types`].
pub fn is_gpu_compatible(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Generic(_, _) => true,

        TypeKind::Custom(name, type_args) => {
            if name == DIM3_TYPE_NAME
                || name == GPU_CONTEXT_TYPE_NAME
                || name == WARP_CONTEXT_TYPE_NAME
                || name == KERNEL_TYPE_NAME
                || name == FRAME_INPUT_TYPE_NAME
            {
                return true;
            }
            if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array) {
                return first_type_arg_is_gpu_compatible(type_args.as_deref());
            }
            if vec_dim(name).is_some() {
                return is_device_lane_vector(kind);
            }
            // Atomic types are GPU-compatible if their element type is u32 or i32
            if name == crate::ast::types::ATOMIC_TYPE_NAME {
                return type_args
                    .as_ref()
                    .and_then(|args| args.first())
                    .is_some_and(|first_arg| {
                        if let TypeArgKind::Type(elem_ty, _) = &first_arg.node {
                            matches!(elem_ty.kind, TypeKind::U32 | TypeKind::I32)
                        } else {
                            false
                        }
                    });
            }
            false
        }

        TypeKind::Array(elem_expr, _size) => first_expr_type_is_gpu_compatible(elem_expr),

        // Every remaining variant is either a scalar leaf (Storage/KernelOnly →
        // kernel-body usable) or a non-device container (Forbidden → rejected).
        // `gpu_scalar_class` is the single, exhaustive authority for that split,
        // so a future `TypeKind` variant is force-classified there.
        scalar_or_container => gpu_scalar_class(scalar_or_container) != GpuScalarClass::Forbidden,
    }
}

impl TypeChecker {
    /// Whether device code holds a value of type `kind` in a variable, a
    /// discarded value or a receiver: a value [`is_gpu_compatible`] admits, or
    /// one of the program's own types device code holds by value
    /// ([`device_aggregate`]).
    pub(crate) fn holds_on_device(&self, kind: &TypeKind) -> bool {
        is_gpu_compatible(kind) || device_aggregate(kind, self.type_definitions()).is_some()
    }
}

/// Determines whether a type may appear in a `gpu fn` parameter list.
///
/// A `gpu fn` parameter crosses the host→device boundary, so it routes through
/// the same unified GPU predicate set every other device gate uses — never a
/// standalone rule that could disagree with them:
///
/// - An `Array<T, N>` parameter lowers to a WGSL `var<storage>` binding, so its
///   element `T` must be a storage-buffer element ([`is_gpu_buffer_element`]).
///   This rejects a buffer of a kernel-only scalar such as `bool` (valid as an
///   in-kernel local, barred from `var<storage>`) or a 128-bit integer at the
///   signature, coherent with the `gpu let` binding gate — instead of admitting
///   it here and failing late at WGSL emission.
/// - Every other parameter (a kernel-body scalar passed by value, or a GPU
///   builtin / `VecN` / `Atomic`) is gated by [`is_gpu_compatible`], the
///   kernel-body lowering-eligibility predicate that rejects host-only
///   collections (`List`, `Map`, …) the backend cannot lower.
pub fn is_gpu_signature_type(kind: &TypeKind) -> bool {
    match gpu_array_element_kind(kind) {
        Some(element) => is_gpu_buffer_element(element),
        None => is_gpu_compatible(kind),
    }
}

/// Whether `kind` is the type of a buffer a kernel binds: an `Array<T, N>`
/// of storage-buffer elements, as a `gpu fn` parameter of that type is. A
/// function a kernel calls takes one as the buffer itself, read in place.
pub(crate) fn is_gpu_buffer_type(kind: &TypeKind) -> bool {
    gpu_array_element_kind(kind).is_some_and(is_gpu_buffer_element)
}

/// Borrows the element `TypeKind` of an `Array<T, N>` parameter, in either the
/// `[T; N]` sugar form (`TypeKind::Array`) or the post-resolution
/// `TypeKind::Custom("Array", [T, N])` envelope. Returns `None` for any
/// non-`Array` type (including `List`, which is not a valid `gpu fn` parameter
/// and stays rejected by [`is_gpu_compatible`]) or an unresolved element.
fn gpu_array_element_kind(kind: &TypeKind) -> Option<&TypeKind> {
    let element_expr = match kind {
        TypeKind::Array(element_expr, _) => element_expr.as_ref(),
        TypeKind::Custom(name, Some(args))
            if BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array) =>
        {
            args.first()?
        }
        _ => return None,
    };
    match &element_expr.node {
        TypeArgKind::Type(ty, _) => Some(&ty.kind),
        _ => None,
    }
}

/// Determines whether a type may back a gpu-resident binding (`gpu let` /
/// `gpu var`).
///
/// A type is *accelerable* when its bytes can be marshalled to device memory:
/// - a `Storage`-class scalar — the device-storable numerics `int`, the signed
///   widths `i8`..`i64`, the unsigned widths `u8`..`u64`, and `float`/`f32`/`f64`
///   (see [`gpu_scalar_class`]). `bool` and the 128-bit widths are *not*
///   storable and are rejected, so the binding gate agrees with
///   [`is_gpu_buffer_element`] on the element set;
/// - a class whose definition implements the stdlib `Accelerable` trait,
///   provided every type argument is itself accelerable (this enforces the
///   `T : AccelerableScalar` element bound on the stdlib `Array` / `List` impls
///   without naming those types);
/// - a struct whose every field is accelerable at the struct's arguments;
/// - a tuple whose every element type is accelerable.
///
/// Dispatch is by the `Accelerable` trait, never by stdlib type name. This
/// means new GPU-eligible containers (e.g. `Tensor<T, Rank>`) can be added
/// without modifying the compiler — only their `.mi` implementation is needed.
pub fn is_accelerable(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    accelerable_inner(kind, type_definitions, false)
}

/// True when a type does not *preclude* accelerability: it is accelerable, or a
/// generic parameter whose concrete accelerability is enforced where the generic
/// is instantiated.
///
/// Used to validate an `implements Accelerable` declaration, where field types
/// may legitimately be generic parameters (`class Box<T> implements Accelerable`
/// with a `T` field is sound — `Box<String>` is rejected at the use site, not
/// here). The residency gate uses [`is_accelerable`] instead, which requires a
/// concrete accelerable type.
pub fn permits_accelerable(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    accelerable_inner(kind, type_definitions, true)
}

/// Shared core of [`is_accelerable`] and [`permits_accelerable`]. `allow_generic`
/// decides whether an unresolved generic parameter counts as accelerable: `false`
/// at a residency binding (the type must be concrete), `true` when validating an
/// impl declaration (the generic is resolved at the instantiation site).
fn accelerable_inner(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    allow_generic: bool,
) -> bool {
    match kind {
        TypeKind::Generic(_, _) => allow_generic,

        TypeKind::Tuple(elements) => elements
            .iter()
            .all(|elem| expr_type_is_accelerable(elem, type_definitions, allow_generic)),

        TypeKind::Custom(name, args) => {
            // Vector types (Vec2, Vec3, Vec4) are accelerable if their element type
            // is an accelerable scalar: f32, i32, u32, or the default Int/Float types.
            if vec_dim(name).is_some() {
                return args
                    .as_ref()
                    .and_then(|args| args.first())
                    .is_some_and(|first_arg| {
                        if let TypeArgKind::Type(elem_ty, _) = &first_arg.node {
                            matches!(
                                elem_ty.kind,
                                TypeKind::Int
                                    | TypeKind::Float
                                    | TypeKind::F32
                                    | TypeKind::I32
                                    | TypeKind::U32
                            )
                        } else {
                            false
                        }
                    });
            }
            // Atomic types are accelerable if their element type is u32 or i32
            if name == crate::ast::types::ATOMIC_TYPE_NAME {
                return args
                    .as_ref()
                    .and_then(|args| args.first())
                    .is_some_and(|first_arg| {
                        if let TypeArgKind::Type(elem_ty, _) = &first_arg.node {
                            matches!(elem_ty.kind, TypeKind::U32 | TypeKind::I32)
                        } else {
                            false
                        }
                    });
            }
            // A struct is data, so whether its bytes can be marshalled is a
            // question about its fields alone, asked at the type it is used at.
            // A field left with the error type was reported at its declaration.
            if let Some(TypeDefinition::Struct(def)) = type_definitions.get(name) {
                return def.fields.iter().all(|(_, field_ty, _)| {
                    if field_ty.kind == TypeKind::Error {
                        return true;
                    }
                    let field = crate::type_checker::generics::substitute_generic_field_kind(
                        &field_ty.kind,
                        args.as_deref(),
                        def.generics.as_ref(),
                    );
                    accelerable_inner(&field, type_definitions, allow_generic)
                });
            }
            type_implements_accelerable(name, type_definitions)
                && type_args_are_accelerable(args.as_deref(), type_definitions, allow_generic)
        }

        // A scalar leaf is accelerable exactly when it is device-storable
        // (`Storage`): the binding gate marshals it into a device buffer, so it
        // must agree with [`is_gpu_buffer_element`]. `KernelOnly` scalars (bool,
        // void, error, 128-bit) and every non-scalar container (`Forbidden`)
        // cannot back a gpu-resident binding leaf and are rejected here.
        scalar => gpu_scalar_class(scalar) == GpuScalarClass::Storage,
    }
}

/// The first field keeping the struct `kind` from being accelerable, with its
/// type at the struct's arguments; `None` when `kind` is not such a struct.
pub fn unaccelerable_struct_field(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> Option<(String, Type)> {
    let TypeKind::Custom(name, args) = kind else {
        return None;
    };
    let Some(TypeDefinition::Struct(def)) = type_definitions.get(name) else {
        return None;
    };
    def.fields.iter().find_map(|(field, field_ty, _)| {
        let at_args = crate::type_checker::generics::substitute_generic_field_kind(
            &field_ty.kind,
            args.as_deref(),
            def.generics.as_ref(),
        );
        (!is_accelerable(&at_args, type_definitions))
            .then(|| (field.clone(), Type::new(at_args, field_ty.span)))
    })
}

/// Trait-dispatch core of [`is_accelerable`]: does the named class list the
/// `Accelerable` trait? A user `class` opts in via `implements ... Accelerable`.
fn type_implements_accelerable(
    name: &str,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    let Some(TypeDefinition::Class(def)) = type_definitions.get(name) else {
        return false;
    };
    def.traits
        .iter()
        .any(|trait_name| trait_name == ACCELERABLE_TRAIT_NAME)
}

/// Every type-valued generic argument must itself be accelerable. Value generics
/// (e.g. the `Size` of `Array<T, Size>`) are not types and impose no constraint.
fn type_args_are_accelerable(
    args: Option<&[TypeArgument]>,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    allow_generic: bool,
) -> bool {
    let Some(args) = args else { return true };
    args.iter().all(|arg| match &arg.node {
        TypeArgKind::Type(ty, _) => accelerable_inner(&ty.kind, type_definitions, allow_generic),
        _ => true,
    })
}

fn expr_type_is_accelerable(
    expr: &TypeArgument,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    allow_generic: bool,
) -> bool {
    match &expr.node {
        TypeArgKind::Type(ty, _) => accelerable_inner(&ty.kind, type_definitions, allow_generic),
        _ => false,
    }
}

/// The program's type table, as the device reads a program's own types: a
/// struct by its fields and an enum by whether any variant carries a payload,
/// each declared without type parameters.
impl DeclaredTypes for std::collections::HashMap<String, TypeDefinition> {
    fn declared_shape(&self, name: &str) -> DeclaredShape<'_> {
        let is_plain =
            |generics: &Option<Vec<GenericDefinition>>| generics.as_ref().is_none_or(Vec::is_empty);
        match self.get(name) {
            Some(TypeDefinition::Struct(definition)) if is_plain(&definition.generics) => {
                DeclaredShape::Struct(
                    (definition.fields.iter())
                        .map(|(field, ty, _)| (field.as_str(), &ty.kind))
                        .collect(),
                )
            }
            Some(TypeDefinition::Enum(definition))
                if is_plain(&definition.generics)
                    && !definition.variants.is_empty()
                    && definition.variants.values().all(Vec::is_empty) =>
            {
                DeclaredShape::FieldlessEnum
            }
            Some(
                TypeDefinition::Struct(_)
                | TypeDefinition::Enum(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_)
                | TypeDefinition::Class(_)
                | TypeDefinition::Trait(_),
            )
            | None => DeclaredShape::Other,
        }
    }
}

/// How an accelerator-resident value of a given type is bound into a kernel's
/// resource interface — the compiler-side answer to the stdlib
/// `Accelerable::binding_kind`. Until Miri traits carry associated values, the
/// marshalling layer reads this from the type table (see
/// [`accelerable_binding_kind`]) rather than from a user-visible trait body.
///
/// Mirrors `AcceleratorBindingKind` in `system.accelerator`: `Storage` is a
/// read/write device buffer, `Uniform` a small read-only block. `PushConstant`
/// is reserved for a future inline-immediate lowering — no binding site emits
/// push constants today, so the registry never yields it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceleratorBindingKind {
    Storage,
    Uniform,
    PushConstant,
}

/// Classifies how an accelerator-bindable value of this type is bound into a
/// kernel — the compiler-side `Accelerable::binding_kind`.
///
/// A scalar leaf (including the kernel-only scalars `bool` and the 128-bit
/// integers, which cross the boundary as uniforms even though they are not
/// storage-buffer elements) and a fixed-width `VecN` are passed as a small
/// `Uniform` block; a buffer-backed collection (`Array`/`List`) or a composite
/// aggregate (tuple, `struct`/`class`) is bound as a read/write `Storage`
/// buffer. Returns `None` for a type that has no accelerator binding at all
/// (heap collections without a device layout, `String`, function values, an
/// unresolved generic, …), so a caller never marshals a guessed binding.
///
/// Dispatch is structural — never by stdlib type name — so a new gpu-eligible
/// container gets a binding from its `.mi` shape, not a compiler edit.
pub fn accelerable_binding_kind(kind: &TypeKind) -> Option<AcceleratorBindingKind> {
    match kind {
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
        | TypeKind::Boolean => Some(AcceleratorBindingKind::Uniform),

        TypeKind::Array(..) | TypeKind::List(..) | TypeKind::Tuple(..) => {
            Some(AcceleratorBindingKind::Storage)
        }

        // A fixed-width vector rides as a uniform; every other nominal accelerable
        // type (a `struct`/`class`, an `Array`/`List` in resolved envelope form,
        // an `Atomic` cell) backs a storage buffer.
        TypeKind::Custom(..) if crate::ast::types::vec_type_dim(kind).is_some() => {
            Some(AcceleratorBindingKind::Uniform)
        }
        TypeKind::Custom(..) => Some(AcceleratorBindingKind::Storage),

        TypeKind::String
        | TypeKind::Map(..)
        | TypeKind::Set(..)
        | TypeKind::Result(..)
        | TypeKind::Future(..)
        | TypeKind::Option(..)
        | TypeKind::Linear(..)
        | TypeKind::Function(..)
        | TypeKind::Meta(..)
        | TypeKind::RawPtr
        | TypeKind::Identifier
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Generic(..)
        | TypeKind::OneOf(_) => None,
    }
}

/// Marshalled byte width of a single element/unit of an accelerable type — the
/// compiler-side `Accelerable::byte_size`. The runtime multiplies this by a
/// collection's length to size a device buffer; for a scalar, `VecN`, tuple, or
/// `struct`/`class` the unit is the whole value.
///
/// Widths are the host representation: Miri's default `int`/`float` are 64-bit
/// on the host (narrowed to 32-bit for the device at the marshalling boundary),
/// while the fixed-width scalars keep their declared width. A collection reports
/// its element `T`'s width (`Array<T, N>`/`List<T>` → width of `T`); a `VecN<T>`
/// reports `N × width(T)`; a tuple or `struct`/`class` reports the sum of its
/// field widths.
///
/// Returns `None` for a type with no fixed device width — a non-accelerable
/// scalar (`bool`, 128-bit), a heap collection without a device layout, or an
/// unresolved generic — so a caller never marshals a guessed size.
pub fn accelerable_byte_size(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> Option<usize> {
    let mut in_progress = Vec::new();
    accelerable_byte_size_inner(kind, type_definitions, &mut in_progress)
}

/// Host byte width of a device-storable scalar, or `None` for a non-accelerable
/// scalar (`bool`, `void`, `error`, the 128-bit integers) or any non-scalar —
/// the host width the GPU wire format marshals the scalar at.
fn scalar_host_byte_size(kind: &TypeKind) -> Option<usize> {
    buffer_element_wire(kind).map(|format| usize::from(format.host_bytes))
}

/// Follows a bare, non-generic type alias (`type Byte is u8`) to its underlying
/// `TypeKind`, chasing alias chains. Returns `None` — leaving the caller to use
/// the original — when `kind` is not an alias reference, when it carries generic
/// arguments (a generic alias needs substitution, handled during resolution),
/// or when an alias cycle is detected. The syntactic [`resolve_element_type_kind`]
/// cannot dereference aliases because it has no type table; call sites that own
/// the table do so through this helper.
fn dealias_element_kind(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
) -> Option<TypeKind> {
    if !matches!(kind, TypeKind::Custom(_, None)) {
        return None;
    }
    let mut current = kind.clone();
    let mut seen: Vec<String> = Vec::new();
    let mut followed = false;
    while let TypeKind::Custom(name, None) = &current {
        match type_definitions.get(name) {
            Some(TypeDefinition::Alias(alias_def))
                if alias_def.generics.as_ref().is_none_or(|g| g.is_empty()) =>
            {
                // A cycle (`type A is B`, `type B is A`) has no underlying type;
                // return `None` so the caller stops rather than re-following the
                // still-aliased result forever.
                if seen.iter().any(|seen_name| seen_name == name) {
                    return None;
                }
                seen.push(name.clone());
                current = alias_def.template.kind.clone();
                followed = true;
            }
            // A generic alias reference needs argument substitution (handled
            // during type resolution), and no other definition — nor an unknown
            // name — is a bare alias to follow.
            Some(TypeDefinition::Alias(_))
            | Some(TypeDefinition::Struct(_))
            | Some(TypeDefinition::Enum(_))
            | Some(TypeDefinition::Generic(_))
            | Some(TypeDefinition::Class(_))
            | Some(TypeDefinition::Trait(_))
            | None => break,
        }
    }
    followed.then_some(current)
}

/// Recursion core of [`accelerable_byte_size`]. `in_progress` records the
/// nominal types currently being sized so a pathological self-referential
/// definition terminates with `None` instead of overflowing the stack.
fn accelerable_byte_size_inner(
    kind: &TypeKind,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    in_progress: &mut Vec<String>,
) -> Option<usize> {
    // Element type expressions reach the byte-size path through the syntactic
    // [`resolve_element_type_kind`], which sees an alias name literally. Follow a
    // non-generic alias (`type Byte is u8`) to its underlying type before sizing
    // so a scalar or collection alias reports its true device width.
    if let Some(dealiased) = dealias_element_kind(kind, type_definitions) {
        return accelerable_byte_size_inner(&dealiased, type_definitions, in_progress);
    }
    if let Some(width) = scalar_host_byte_size(kind) {
        return Some(width);
    }
    match kind {
        TypeKind::Array(elem_expr, _) | TypeKind::List(elem_expr) => {
            let elem = resolve_element_type_kind(elem_expr)?;
            accelerable_byte_size_inner(&elem, type_definitions, in_progress)
        }
        TypeKind::Tuple(elements) => sum_expr_byte_sizes(elements, type_definitions, in_progress),
        TypeKind::Custom(name, args) => {
            accelerable_custom_byte_size(name, args.as_deref(), type_definitions, in_progress)
        }
        _ => None,
    }
}

/// Byte size of a nominal (`TypeKind::Custom`) accelerable type: a `VecN<T>`
/// (`N × width(T)`), an `Array`/`List` in resolved envelope form (element
/// width), or a user `struct`/`class` (sum of field widths).
fn accelerable_custom_byte_size(
    name: &str,
    args: Option<&[TypeArgument]>,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    in_progress: &mut Vec<String>,
) -> Option<usize> {
    if let Some(dim) = vec_dim(name) {
        let component_expr = args?.first()?;
        let component = resolve_element_type_kind(component_expr)?;
        let component_width =
            accelerable_byte_size_inner(&component, type_definitions, in_progress)?;
        return Some(dim as usize * component_width);
    }
    if matches!(
        BuiltinCollectionKind::from_name(name),
        Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List)
    ) {
        let element = resolve_element_type_kind(args?.first()?)?;
        return accelerable_byte_size_inner(&element, type_definitions, in_progress);
    }
    struct_like_byte_size(name, type_definitions, in_progress)
}

/// Sum of the byte widths of a `struct`/`class`'s fields, read from the type
/// table. Returns `None` if the type is unknown, not a data type, or any field
/// has no marshalled width. `in_progress` guards against a self-referential
/// definition.
fn struct_like_byte_size(
    name: &str,
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    in_progress: &mut Vec<String>,
) -> Option<usize> {
    if in_progress.iter().any(|seen| seen == name) {
        return None;
    }
    in_progress.push(name.to_string());
    let total = match type_definitions.get(name) {
        Some(TypeDefinition::Struct(def)) => def
            .fields
            .iter()
            .map(|(_, ty, _)| accelerable_byte_size_inner(&ty.kind, type_definitions, in_progress))
            .sum::<Option<usize>>(),
        Some(TypeDefinition::Class(def)) => def
            .fields
            .iter()
            .map(|(_, info)| {
                accelerable_byte_size_inner(&info.ty.kind, type_definitions, in_progress)
            })
            .sum::<Option<usize>>(),
        _ => None,
    };
    in_progress.pop();
    total
}

/// Sum of the byte widths of a list of type-argument expressions (tuple
/// elements), or `None` if any element lacks a marshalled width.
fn sum_expr_byte_sizes(
    elements: &[TypeArgument],
    type_definitions: &std::collections::HashMap<String, TypeDefinition>,
    in_progress: &mut Vec<String>,
) -> Option<usize> {
    elements
        .iter()
        .map(|expr| match &expr.node {
            TypeArgKind::Type(ty, _) => {
                accelerable_byte_size_inner(&ty.kind, type_definitions, in_progress)
            }
            _ => None,
        })
        .sum()
}

fn first_type_arg_is_gpu_compatible(args: Option<&[TypeArgument]>) -> bool {
    let Some(args) = args else { return false };
    let Some(first) = args.first() else {
        return false;
    };
    first_expr_type_is_gpu_compatible(first)
}

/// After type resolution, generic args are wrapped as `ExpressionKind::Type`.
/// Any other shape means the arg was never resolved — treat as not GPU-compatible
/// so the bug surfaces loudly instead of silently admitting unknown types.
fn first_expr_type_is_gpu_compatible(expr: &TypeArgument) -> bool {
    if let TypeArgKind::Type(ty, _) = &expr.node {
        is_gpu_compatible(&ty.kind)
    } else {
        false
    }
}

/// Determines whether a scalar type is permitted as the element of a WGSL
/// storage buffer.
///
/// Stricter than [`is_gpu_compatible`]: `Boolean` is a valid scalar for kernel
/// locals (WGSL `bool`) but WGSL forbids `bool` in `var<storage>` bindings, so
/// an `Array<Boolean, N>` captured by a `forall` would round-trip as invalid
/// shader source. The other rejected types are non-scalar or have no fixed
/// runtime representation on the device.
///
/// Returns `false` for `Generic` so an unresolved generic element type cannot
/// silently slip through as a buffer element; the instantiation site is where
/// the concrete element must be checked.
pub fn is_gpu_buffer_element(kind: &TypeKind) -> bool {
    match kind {
        // A vector (Vec2/3/4) is a valid storage-buffer element when its
        // component is a WGSL-vector-capable 4-byte scalar (f32 / i32 / u32 and
        // the browser-portable `Int`). 64-bit components have no portable WGSL
        // vector type and are rejected.
        //
        // A component narrower than four bytes is rejected here as it is
        // wherever one is written. WGSL has no narrow integer scalar at all —
        // `wgsl_scalar_name` maps `i8` and `i16` alike to `i32` — so such a
        // component cannot exist on the device at the width it was written at,
        // and storing four bytes for it on the host would make `Vec2<i16>` a
        // `Vec2<i32>` under another name.
        TypeKind::Custom(name, Some(args)) if crate::ast::types::vec_dim(name).is_some() => {
            matches!(
                vector_component_kind(args),
                Some(TypeKind::F32 | TypeKind::I32 | TypeKind::U32 | TypeKind::Int)
            )
        }
        // An Atomic<T> is a valid storage-buffer element when T is u32 or i32.
        // WGSL atomics only support 32-bit integers; no float or 64-bit atomics.
        TypeKind::Custom(name, Some(args)) if name == crate::ast::types::ATOMIC_TYPE_NAME => {
            matches!(
                atomic_component_kind(args),
                Some(TypeKind::I32 | TypeKind::U32)
            )
        }
        // Every other type is a storage-buffer element exactly when it is a
        // `Storage`-class scalar. Vector/atomic containers are handled above;
        // all remaining containers, context types, and generics classify as
        // `Forbidden` (never `Storage`), so this rejects them.
        scalar => gpu_scalar_class(scalar) == GpuScalarClass::Storage,
    }
}

/// Extracts the component `TypeKind` from a vector type's argument list
/// (`VecN<T>` → `T`), or `None` if the first argument is not a resolved type.
fn vector_component_kind(args: &[TypeArgument]) -> Option<&TypeKind> {
    match &args.first()?.node {
        TypeArgKind::Type(ty, _) => Some(&ty.kind),
        _ => None,
    }
}

/// Extracts the inner `TypeKind` from an `Atomic<T>` type's argument list,
/// or `None` if the argument is not a resolved type.
fn atomic_component_kind(args: &[TypeArgument]) -> Option<&TypeKind> {
    match &args.first()?.node {
        TypeArgKind::Type(ty, _) => Some(&ty.kind),
        _ => None,
    }
}

/// Returns the element type spelling and a human-readable kind label for a
/// captured collection-shaped type that would lower to a WGSL storage buffer.
///
/// Recognizes the canonical `TypeKind::Array(elem, _)` / `TypeKind::List(elem)`
/// shapes and the post-resolution `TypeKind::Custom(name, args)` envelopes for
/// the builtin `Array` and `List` collections (looked up via
/// `BuiltinCollectionKind::from_name`).
///
/// Returns `None` for non-collection types — the caller treats those as
/// non-buffer captures and is responsible for the (scalar-by-scalar) GPU
/// compatibility check that already runs over the body.
pub fn captured_buffer_element(kind: &TypeKind) -> Option<Type> {
    match kind {
        TypeKind::Array(elem_expr, _) | TypeKind::List(elem_expr) => {
            extract_element_type(elem_expr)
        }
        TypeKind::Custom(name, Some(args)) => {
            let is_collection = matches!(
                BuiltinCollectionKind::from_name(name),
                Some(BuiltinCollectionKind::Array) | Some(BuiltinCollectionKind::List)
            );
            if !is_collection {
                return None;
            }
            args.first().and_then(extract_element_type)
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
        | TypeKind::Boolean
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::String
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::OneOf(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_)
        | TypeKind::Meta(_)
        | TypeKind::RawPtr
        | TypeKind::Identifier
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::Custom(_, None) => None,
    }
}

/// Returns `true` for capture types the GPU dispatcher marshals as a plain
/// `var<storage>` binding from a host `MiriArray`-shaped buffer: fixed-size
/// `Array<T, N>` / `[T; N]`.
///
/// `List<T>` is dynamic and has no fixed device storage layout — it can never
/// be a `gpu forall` capture, so annotating it with `gpu let` would not help;
/// the capture check rejects it as a dynamically sized collection instead.
///
/// The residency capture rule therefore governs only the plain `Array`
/// captures a `gpu let` can produce.
pub fn is_residency_gated_buffer(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(_, _) => true,
        TypeKind::Custom(name, _) => {
            BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
        }
        TypeKind::List(_)
        | TypeKind::Int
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
        | TypeKind::Boolean
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::String
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_)
        | TypeKind::Meta(_)
        | TypeKind::RawPtr
        | TypeKind::Identifier
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_) => false,
    }
}

fn extract_element_type(expr: &TypeArgument) -> Option<Type> {
    if let TypeArgKind::Type(ty, _) = &expr.node {
        Some((**ty).clone())
    } else {
        None
    }
}

/// Returns `true` when `f16` appears anywhere in `kind` — as the scalar itself
/// or as a container element (`Array<f16, N>`, `List<f16>`, a tuple field, …).
///
/// `f16` is a GPU-only scalar with no host (Cranelift) representation, so a
/// host-resident binding or a non-`gpu` function carrying it is rejected at the
/// type checker. Recurses through both the canonical collection variants and the
/// post-normalization `Custom` envelopes; `Option`/`Meta`/`Linear` wrap a `Type`
/// directly, every other container holds element `Expression`s.
pub fn type_mentions_f16(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::F16 => true,
        TypeKind::List(e) | TypeKind::Set(e) | TypeKind::Future(e) => expr_mentions_f16(e),
        TypeKind::Array(e, _) => expr_mentions_f16(e),
        TypeKind::Map(k, v) | TypeKind::Result(k, v) => {
            expr_mentions_f16(k) || expr_mentions_f16(v)
        }
        TypeKind::Tuple(elems) | TypeKind::OneOf(elems) => elems.iter().any(expr_mentions_f16),
        TypeKind::Option(inner) | TypeKind::Meta(inner) | TypeKind::Linear(inner) => {
            type_mentions_f16(&inner.kind)
        }
        TypeKind::Custom(_, Some(args)) => args.iter().any(expr_mentions_f16),
        TypeKind::Generic(_, bounds) => {
            bounds.iter().any(|bound| type_mentions_f16(&bound.ty.kind))
        }
        TypeKind::Custom(_, None)
        | TypeKind::Function(_)
        | TypeKind::Int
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
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error => false,
    }
}

fn expr_mentions_f16(expr: &TypeArgument) -> bool {
    matches!(&expr.node, TypeArgKind::Type(ty, _) if type_mentions_f16(&ty.kind))
}

// Re-export the shared element-type resolver from ast::types so it is available
// to type checking code. The function is defined once in src/ast/types.rs to
// prevent duplication with src/mir/lowering/forall_gpu.rs.
pub use crate::ast::types::resolve_element_type_kind;

/// Determines whether a type is auto-copy given available type definitions.
///
/// A type is auto-copy when:
/// - It is a primitive (int, float, bool, i8..i128, u8..u128, f32, f64, void)
/// - It is a struct/enum whose **all** fields are themselves auto-copy, and
///   the total estimated size is ≤ `AUTO_COPY_MAX_SIZE` (128 bytes)
/// - Tuples of auto-copy types
///
/// Managed types (String, List, Array, Map, Set, classes) are never auto-copy.
pub fn is_auto_copy<'a>(
    kind: &'a TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
) -> bool {
    is_auto_copy_inner(
        kind,
        type_definitions,
        &mut std::collections::HashSet::new(),
    )
}

/// Recursive helper with a visited set to prevent infinite recursion on cyclic types.
fn is_auto_copy_inner<'a>(
    kind: &'a TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> bool {
    match kind {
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
        | TypeKind::Boolean
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Identifier
        | TypeKind::Function(_) => true,

        TypeKind::String
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Meta(_)
        | TypeKind::Linear(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_) => false,

        TypeKind::Tuple(elements) => is_auto_copy_tuple(elements, type_definitions, visited),

        TypeKind::Option(inner) => is_auto_copy_inner(&inner.kind, type_definitions, visited),

        TypeKind::Custom(name, _) => is_auto_copy_custom(name, kind, type_definitions, visited),
    }
}

fn is_auto_copy_tuple<'a>(
    elements: &'a [TypeArgument],
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> bool {
    elements.iter().all(|elem_expr| {
        if let crate::ast::type_arguments::TypeArgKind::Type(ty, _) = &elem_expr.node {
            is_auto_copy_inner(&ty.kind, type_definitions, visited)
        } else {
            false
        }
    })
}

fn is_auto_copy_custom<'a>(
    name: &'a str,
    kind: &'a TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> bool {
    if !visited.insert(name) {
        return false;
    }

    match type_definitions.get(name) {
        Some(TypeDefinition::Struct(struct_def)) => {
            is_auto_copy_struct(struct_def, kind, type_definitions, visited)
        }
        Some(TypeDefinition::Enum(enum_def)) => {
            is_auto_copy_enum(enum_def, kind, type_definitions, visited)
        }
        Some(TypeDefinition::Alias(alias_def)) => {
            is_auto_copy_inner(&alias_def.template.kind, type_definitions, visited)
        }
        Some(TypeDefinition::Class(_))
        | Some(TypeDefinition::Trait(_))
        | Some(TypeDefinition::Generic(_))
        | None => false,
    }
}

fn is_auto_copy_struct<'a>(
    struct_def: &'a crate::type_checker::context::StructDefinition,
    kind: &TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> bool {
    let all_fields_copy = struct_def
        .fields
        .iter()
        .all(|(_, field_ty, _)| is_auto_copy_inner(&field_ty.kind, type_definitions, visited));
    if !all_fields_copy {
        return false;
    }
    let mut size_visited = std::collections::HashSet::new();
    estimated_type_size(kind, type_definitions, &mut size_visited)
        <= crate::ast::types::AUTO_COPY_MAX_SIZE
}

fn is_auto_copy_enum<'a>(
    enum_def: &'a crate::type_checker::context::EnumDefinition,
    kind: &TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> bool {
    let all_variants_copy = enum_def.variants.values().all(|payload_types| {
        payload_types
            .iter()
            .all(|ty| is_auto_copy_inner(&ty.kind, type_definitions, visited))
    });
    if !all_variants_copy {
        return false;
    }
    let mut size_visited = std::collections::HashSet::new();
    estimated_type_size(kind, type_definitions, &mut size_visited)
        <= crate::ast::types::AUTO_COPY_MAX_SIZE
}

/// Estimates the byte size of a type for auto-copy threshold checking.
///
/// Returns a conservative (possibly over-) estimate. Uses 8 bytes as a
/// default for pointer-sized/unknown types. Includes a cycle guard to avoid
/// infinite recursion on cyclic custom types.
fn estimated_type_size<'a>(
    kind: &'a TypeKind,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> usize {
    if let Some(width) = crate::ast::types::scalar_width(kind) {
        return usize::try_from(width).unwrap_or(usize::MAX);
    }
    match kind {
        TypeKind::RawPtr => 8,
        TypeKind::Custom(name, _) => {
            // Detect cycles: if we're already visiting this type, return default size
            if !visited.insert(name.as_str()) {
                return 8;
            }
            let size = match type_definitions.get(name) {
                Some(TypeDefinition::Struct(struct_def)) => struct_def
                    .fields
                    .iter()
                    .map(|(_, ty, _)| estimated_type_size(&ty.kind, type_definitions, visited))
                    .sum(),
                Some(TypeDefinition::Enum(enum_def)) => {
                    estimated_enum_size(kind, enum_def, type_definitions, visited)
                }
                _ => 8,
            };
            visited.remove(name.as_str());
            size
        }
        TypeKind::Tuple(elements) => elements
            .iter()
            .map(|elem_expr| {
                if let TypeArgKind::Type(ty, _) = &elem_expr.node {
                    estimated_type_size(&ty.kind, type_definitions, visited)
                } else {
                    8
                }
            })
            .sum(),
        _ => 8,
    }
}

/// The byte size of an enum of `kind` for the auto-copy threshold: the size
/// the value-class authority holds it in when it is held as its bytes, and
/// otherwise its discriminant beside its largest payload.
fn estimated_enum_size<'a>(
    kind: &'a TypeKind,
    enum_def: &'a crate::type_checker::context::EnumDefinition,
    type_definitions: &'a std::collections::HashMap<String, TypeDefinition>,
    visited: &mut std::collections::HashSet<&'a str>,
) -> usize {
    let scope = LayoutScope::program(type_definitions);
    if let Some(layout) = crate::type_checker::value_class::held_value_layout(kind, scope) {
        return usize::try_from(layout.size).unwrap_or(usize::MAX);
    }
    let max_payload: usize = enum_def
        .variants
        .values()
        .map(|fields| {
            fields
                .iter()
                .map(|ty| estimated_type_size(&ty.kind, type_definitions, visited))
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0);
    8 + max_payload
}

impl TypeChecker {
    /// Registers a type definition, marks it as visible to user code, and
    /// records it as declared by the module being checked.
    ///
    /// All type registrations should go through this method so that
    /// `resolve_visible_type` and the per-module scope work correctly.
    pub(crate) fn register_type_definition(&mut self, name: String, def: TypeDefinition) {
        self.modules.record_declared_type(&name);
        self.type_table.visible_type_names.insert(name.clone());
        self.type_table.global_type_definitions.insert(name, def);
        self.invalidate_shared_type_definitions();
    }

    /// Resolves a type definition that is visible from user code.
    ///
    /// Use this for **user-facing** name resolution: `implements`, `extends`,
    /// type annotations, constructor calls, pattern matching, etc.
    ///
    /// Checks scoped generics (from context) first, then global types gated by
    /// `visible_type_names`. For **internal** lookups where the type is already
    /// known to exist (walking inheritance chains, vtable resolution, method
    /// signature checking), use `global_type_definitions` directly.
    pub(crate) fn resolve_visible_type<'a>(
        &'a self,
        name: &str,
        context: &'a Context,
    ) -> Option<&'a TypeDefinition> {
        // Generic type parameters are scoped — they live only in context,
        // never in global_type_definitions.
        if let Some(def @ TypeDefinition::Generic(_)) = context.resolve_type_definition(name) {
            return Some(def);
        }
        let identity = self.written_type_identity_in(name, context);
        if self.type_table.visible_type_names.contains(identity) {
            self.type_table.global_type_definitions.get(identity)
        } else {
            None
        }
    }

    /// Returns true if the named type is visible from user code.
    pub(crate) fn is_type_visible(&self, name: &str) -> bool {
        self.type_table
            .visible_type_names
            .contains(self.written_type_identity(name))
    }

    /// Creates an error type. Use this when type checking fails.
    #[inline]
    pub(crate) fn error_type() -> Type {
        make_type(TypeKind::Error)
    }

    /// Checks if a type is numeric (any integer or float type).
    pub(crate) fn is_numeric(&self, t: &Type) -> bool {
        self.is_numeric_type(&t.kind)
    }

    /// Whether values of `kind` are numbers.
    ///
    /// The one authority on the question, so that every caller gets the same
    /// answer: which types are numbers decides what arithmetic and casts admit,
    /// and two predicates drifting apart makes a type a number or not depending
    /// on which one the compiler happened to ask.
    ///
    /// `f16` is a number here even though only the device can hold one. A host
    /// program naming it is refused for the reason that is true of it — the
    /// type has no host representation — by the check that knows about
    /// execution contexts, rather than by a numeric test that would report the
    /// wrong reason and would also refuse `f16` in the kernels where it is
    /// exactly the right type.
    pub(crate) fn is_numeric_type(&self, kind: &TypeKind) -> bool {
        matches!(
            kind,
            TypeKind::Int
                | TypeKind::Float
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
                | TypeKind::F16
                | TypeKind::F32
                | TypeKind::F64
        )
    }

    /// Checks if a type is an integer type.
    pub(crate) fn is_integer(&self, t: &Type) -> bool {
        matches!(
            t.kind,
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
        )
    }

    /// Checks if a symbol with the given visibility is accessible from the current module.
    pub(crate) fn check_visibility(&self, visibility: &MemberVisibility, module: &str) -> bool {
        match visibility {
            MemberVisibility::Public => true,
            MemberVisibility::Private => module == self.modules.current_module,
            MemberVisibility::Protected => {
                module == self.modules.current_module
                    || self.is_subtype(&self.modules.current_module, module)
            }
        }
    }

    /// Checks if a class member can be accessed from the current context.
    ///
    /// - `public`: always accessible.
    /// - `private`: only accessible from within the declaring class itself.
    /// - `protected`: accessible from the declaring class and its subclasses,
    ///   **but only through a receiver whose declared type is also a subtype of
    ///   the current class**. This prevents sibling-class access: if `Cat` and
    ///   `Dog` both extend `Animal`, a method on `Cat` must not read `dog.field`
    ///   even when `field` is declared `protected` on `Animal`.
    ///
    /// # Parameters
    /// - `member_class`: the class that declares the member.
    /// - `current_class`: the class in whose method body the access occurs.
    /// - `receiver_class`: the declared type of the receiver expression. For
    ///   self-access this equals `current_class`; for external receivers it is
    ///   the type of the object being accessed.
    pub(crate) fn check_member_visibility(
        &self,
        visibility: &MemberVisibility,
        member_class: &str,
        current_class: Option<&str>,
        receiver_class: Option<&str>,
    ) -> bool {
        match visibility {
            MemberVisibility::Public => true,
            MemberVisibility::Private => current_class == Some(member_class),
            MemberVisibility::Protected => {
                if let Some(curr) = current_class {
                    // The current class must be in the member's inheritance subtree.
                    let owns_member = curr == member_class || self.is_subtype(curr, member_class);

                    // For external receiver access the current class must also be a
                    // subtype of the receiver's declared type (Java-style rule).
                    // This blocks sibling access: Cat is not a subtype of Dog.
                    let can_reach_receiver = match receiver_class {
                        Some(recv) if recv != curr => curr == recv || self.is_subtype(curr, recv),
                        _ => true, // self-access or same-class: no extra restriction
                    };

                    owns_member && can_reach_receiver
                } else {
                    false
                }
            }
        }
    }

    /// Resolves a generic class's argument expressions to concrete types for the
    /// instantiation registry.
    ///
    /// A value-generic slot (the `3` in `Wrap<int, 3>`) is a size, not a type,
    /// and is recorded as the marker
    /// [`crate::type_checker::generics::value_generic_slot`] builds, so the
    /// tuple stays one `Vec<Type>` and the size still reaches the symbol
    /// mangler. Returns `None` (recording nothing) if any argument is neither a
    /// type expression nor a folded constant. Resolution is non-reporting: each
    /// argument is confirmed to be a type expression before it is resolved, so
    /// this scan never injects a spurious error for a value-generic argument.
    pub(crate) fn resolve_type_arg_tuple(
        &mut self,
        args: &[TypeArgument],
        context: &Context,
    ) -> Option<Vec<Type>> {
        let mut resolved = Vec::with_capacity(args.len());
        for arg in args {
            if self.extract_type_from_argument(arg).is_err() {
                resolved.push(crate::type_checker::generics::value_generic_slot(arg)?);
                continue;
            }
            resolved.push(self.resolve_type_argument(arg, context));
        }
        Some(resolved)
    }

    /// Records a generic class instantiation under its class name, keeping the
    /// resolved type-argument tuples deduplicated by their kinds (spans ignored).
    /// A tuple containing an unresolved (`Error`) argument is not recorded, so
    /// the registry only ever holds concrete instantiations.
    pub(crate) fn record_generic_class_instantiation(&mut self, name: &str, args: Vec<Type>) {
        if let Some(args) = self.instantiation_arguments(&args) {
            add_instantiation(&mut self.generic_class_instantiations, name, args);
        }
    }

    /// `args` as an instantiation lists them, each component qualified with
    /// the module declaring it; `None` when one is unresolved (`Error`).
    pub(crate) fn instantiation_arguments(&self, args: &[Type]) -> Option<Vec<Type>> {
        if args.iter().any(|ty| ty.kind == TypeKind::Error) {
            return None;
        }
        Some(
            args.iter()
                .map(|ty| self.qualified_components(ty))
                .collect(),
        )
    }

    /// A type argument naming the resolved type `ty`, written nowhere in the
    /// source.
    pub(crate) fn create_type_argument(&self, ty: Type) -> TypeArgument {
        Self::resolved_type_argument(ty, Span::new(0, 0))
    }

    /// The resolved type `ty` of an argument written at `span`. It keeps the
    /// place it was written, so a bound it fails is reported there.
    // TODO: the parser gives the list shorthand `[int]` no span, and the span
    // of `List<int>` covers only `List`, so a bound failure on `Box<[int]>`
    // is still reported at 1:1.
    pub(crate) fn resolved_type_argument(ty: Type, span: Span) -> TypeArgument {
        IdNode::new(0, TypeArgKind::Type(Box::new(ty), false), span)
    }

    /// The type expression a type argument is resolved as: the type it names,
    /// at the argument's own place, so what a name in it resolves to is
    /// recorded against the argument. `None` for a value.
    pub(crate) fn argument_expression(argument: &TypeArgument) -> Option<Expression> {
        match &argument.node {
            TypeArgKind::Type(ty, nullable) => Some(IdNode::new(
                argument.id,
                ExpressionKind::Type(ty.clone(), *nullable),
                argument.span,
            )),
            TypeArgKind::Value(_) => None,
        }
    }

    /// Resolves a type argument written where a type is required; a value
    /// there is reported.
    pub(crate) fn resolve_type_argument(
        &mut self,
        argument: &TypeArgument,
        context: &Context,
    ) -> Type {
        match Self::argument_expression(argument) {
            Some(expr) => self.resolve_type_expression(&expr, context),
            None => {
                self.type_set_allowed = false;
                self.report_error(
                    DiagnosticCode::TypTypeNotFound,
                    "Expected type expression".to_string(),
                    argument.span,
                );
                Self::error_type()
            }
        }
    }

    /// The type a type argument names, with a nullable mark read as an
    /// optional; see [`Self::extract_type_from_expression`].
    pub(crate) fn extract_type_from_argument(
        &self,
        argument: &TypeArgument,
    ) -> Result<Type, String> {
        match Self::argument_expression(argument) {
            Some(expr) => self.extract_type_from_expression(&expr),
            None => Err("Expected type expression".to_string()),
        }
    }

    /// Creates a type expression from a Type.
    pub(crate) fn create_type_expression(&self, ty: Type) -> Expression {
        IdNode::new(
            0,
            ExpressionKind::Type(Box::new(ty), false),
            Span::new(0, 0),
        )
    }

    /// The type a `for` loop over the tuple `tuple` binds its variable at.
    ///
    /// A loop variable has one type, so only a tuple whose elements all have
    /// one type ([`uniform_element_type`]) can be walked; any other is refused
    /// rather than read at its first element's type.
    fn tuple_loop_element_type(
        &mut self,
        tuple: &Type,
        elements: &[TypeArgument],
        span: Span,
    ) -> Type {
        let element_types: Vec<Type> = elements
            .iter()
            .map(|element| {
                self.extract_type_from_argument(element)
                    .unwrap_or_else(|_| Self::error_type())
            })
            .collect();
        if element_types.is_empty() {
            return Self::error_type();
        }
        if let Some(element_type) = uniform_element_type(&element_types) {
            return element_type.clone();
        }
        self.report_error_with_help(
            DiagnosticCode::TypLoopOverMixedTuple,
            format!(
                "a for loop cannot walk the tuple '{}': its elements are not all one type",
                spelled(tuple)
            ),
            span,
            "a loop variable has one type; read each element by position (`t.0`, `t.1`), or \
             convert the elements with `as` so every one has the same type"
                .to_string(),
        );
        Self::error_type()
    }

    /// Extracts the element type from an iterable type.
    ///
    /// Supports: List<T>, Set<T>, Map<K,V>, String, Range<T>, and any custom class
    /// that implements Iterable<T>.
    pub(crate) fn get_iterable_element_type(&mut self, ty: &Type, span: Span) -> Type {
        match &ty.kind {
            TypeKind::String => make_type(TypeKind::String),
            // Collection canonical variants are normalized to Custom before type-checking.
            TypeKind::List(_) | TypeKind::Array(_, _) | TypeKind::Set(_) | TypeKind::Map(_, _) => {
                unreachable!("collection types are normalized to Custom before this point")
            }
            TypeKind::Tuple(element_type_exprs) => {
                self.tuple_loop_element_type(ty, element_type_exprs, span)
            }
            TypeKind::Custom(name, args)
                if BuiltinCollectionKind::from_name(name).is_some() || name == TUPLE_TYPE_NAME =>
            {
                if let Some(args) = args {
                    if !args.is_empty() {
                        return self
                            .extract_type_from_argument(&args[0])
                            .unwrap_or_else(|_| Self::error_type());
                    }
                } else {
                    // Inside the class definition itself, args is None.
                    // We can look up the generic parameter 'T' from the context.
                    // To do this, we need the context, but this method currently doesn't take context.
                    // Wait, this method only takes ty and span. It doesn't take context!
                    // Let's just return a generic 'T'.
                    return make_type(TypeKind::Generic(
                        "T".to_string(),
                        crate::ast::bounds::Bounds::none(),
                    ));
                }
                Self::error_type()
            }
            TypeKind::Custom(name, args) if is_range_type_name(name) => {
                if let Some(args) = args {
                    if let Some(arg) = args.first() {
                        return self
                            .extract_type_from_argument(arg)
                            .unwrap_or_else(|_| Self::error_type());
                    }
                }
                Self::error_type()
            }
            TypeKind::Custom(_, _) => match self.iterable_element_type(ty) {
                Some(element_type) => element_type,
                None => {
                    self.refuse_not_iterable(ty, span);
                    Self::error_type()
                }
            },
            TypeKind::Error => Self::error_type(),
            _ => {
                self.refuse_not_iterable(ty, span);
                Self::error_type()
            }
        }
    }

    /// The element type a class yields as `Iterable<T>`, or `None` when the
    /// type is not a class that reaches the trait at all.
    ///
    /// A class reaches `Iterable` three ways: by naming it, by naming a trait
    /// that extends it, or by extending a class that does either. Whichever
    /// definition in that chain names the trait writes the element type in its
    /// *own* generic parameters, so the type is substituted by the arguments
    /// that definition is reached at — a trait's by the `implements` clause
    /// that lists it, an ancestor's by the `extends` clause that pins it — and
    /// never by the leaf's own arguments, whose parameters may share a name
    /// and mean something else entirely.
    ///
    /// This is the single definition of iterability. [`Self::get_iterable_element_type`],
    /// [`Self::type_is_iterable`] and the loop lowering in
    /// [`crate::mir::lowering::loops`] all ask here, so a `for` loop cannot be
    /// typed by one and refused by another.
    pub(crate) fn iterable_element_type(&self, class_ty: &Type) -> Option<Type> {
        let TypeKind::Custom(class_name, _) = &class_ty.kind else {
            return None;
        };
        self.iterable_element_of_instantiation(class_name, &self.argument_types(class_ty))
    }

    /// Whether a class by this name reaches `Iterable`, at whatever element
    /// type. The name alone is asked, so the answer holds for every
    /// instantiation of a generic class.
    pub(crate) fn class_is_iterable(&self, class_name: &str) -> bool {
        self.iterable_element_of_instantiation(class_name, &[])
            .is_some()
    }

    /// The element type `class_name`, instantiated at `type_args`, yields.
    fn iterable_element_of_instantiation(
        &self,
        class_name: &str,
        type_args: &[Type],
    ) -> Option<Type> {
        self.trait_argument_of_instantiation(class_name, type_args, ITERABLE_TRAIT_NAME)
    }

    /// The first argument `class_name`, instantiated at `type_args`, reaches
    /// the trait `target` at: the element type of `Iterable<T>`, the value
    /// type of `Entries<V>`.
    ///
    /// The walk climbs the `extends` chain, every link read as
    /// [`ancestry_pins`] reads it, and stops at the first class that names a
    /// trait reaching `target`. A class reached at no arguments, or at a count
    /// its parameters do not account for, is read in its own terms: its
    /// clauses as it writes them.
    pub(crate) fn trait_argument_of_instantiation(
        &self,
        class_name: &str,
        type_args: &[Type],
        target: &str,
    ) -> Option<Type> {
        let definitions = &self.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(class_def)) = definitions.get(class_name) else {
            return None;
        };
        let own = generic_substitution(class_def.generics.as_deref(), type_args);
        let chain = if own.is_empty() {
            let written = class_def.base_class_args.as_deref().unwrap_or_default();
            let above = (class_def.base_class.as_deref())
                .map(|base| ancestry_from_clause(definitions, base, written));
            std::iter::once((class_def, own))
                .chain(above.into_iter().flatten())
                .collect()
        } else {
            ancestry_pins(definitions, class_name, own)
        };
        chain.into_iter().find_map(|(class_def, pins)| {
            let argument = self.trait_argument_named_by(class_def, target)?;
            Some(apply_generic_sub(&argument, &pins))
        })
    }

    /// The classes an instance typed `ty` extends, nearest first, each at the
    /// arguments the `extends` clauses on the way up pin, every link read as
    /// [`ancestry_pins`] reads it: `Small extends Holder<int>` gives
    /// `[Holder<int>]`, and `Small<Size> extends Holder<Array<int, Size>>` at
    /// `Small<3>` gives `[Holder<Array<int, 3>>]`. A class named without
    /// arguments, as its own body names it, binds each parameter to itself.
    /// A base a clause on the way up leaves a parameter of unpinned names no
    /// one instance and is passed over. Empty where `ty` is no class.
    pub(crate) fn base_classes_of(&self, ty: &Type) -> Vec<Type> {
        let TypeKind::Custom(name, args) = &ty.kind else {
            return Vec::new();
        };
        let own = match args {
            Some(args) => self.instance_substitution(name, Some(args)),
            None => self.own_parameters_of(name),
        };
        let definitions = &self.type_table.global_type_definitions;
        (ancestry_pins(definitions, name, own).into_iter().skip(1))
            .filter_map(|(base, pins)| self.pinned_class(base, &pins))
            .collect()
    }

    /// The class `class_def` at what `pins` binds each of its parameters to,
    /// or `None` where `pins` leaves one unbound.
    fn pinned_class(
        &self,
        class_def: &ClassDefinition,
        pins: &std::collections::HashMap<String, Type>,
    ) -> Option<Type> {
        let generics = class_def.generics.as_deref().unwrap_or_default();
        let args = (generics.iter())
            .map(|generic| Some(self.argument_of_pin(pins.get(&generic.name)?)))
            .collect::<Option<Vec<_>>>()?;
        let args = (!args.is_empty()).then_some(args);
        Some(make_type(TypeKind::Custom(class_def.name.clone(), args)))
    }

    /// What `class_name`, instantiated at `type_args`, pins the parameters of
    /// `ancestor` to: `class_name`'s own when it is the ancestor, else those the
    /// `extends` clauses on the way up write, each link read as
    /// [`ancestry_pins`] reads it. `None` when `ancestor` is not on the chain.
    pub(crate) fn ancestor_substitution(
        &self,
        class_name: &str,
        type_args: &[Type],
        ancestor: &str,
    ) -> Option<std::collections::HashMap<String, Type>> {
        let type_definitions = &self.type_table.global_type_definitions;
        let Some(TypeDefinition::Class(class_def)) = type_definitions.get(class_name) else {
            return None;
        };
        let own = generic_substitution(class_def.generics.as_deref(), type_args);
        ancestry_pins(type_definitions, class_name, own)
            .into_iter()
            .find_map(|(class_def, pins)| (class_def.name == ancestor).then_some(pins))
    }

    /// The argument one of `class_def`'s own traits reaches `target` at,
    /// written in `class_def`'s generic parameters.
    ///
    /// Traits are visited in declaration order rather than through the
    /// `trait_args` map, so a class listing several of them resolves to the
    /// same argument on every build.
    fn trait_argument_named_by(&self, class_def: &ClassDefinition, target: &str) -> Option<Type> {
        class_def.traits.iter().find_map(|trait_name| {
            let trait_args = class_def
                .trait_args
                .get(trait_name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            self.trait_argument_through_trait(
                trait_name,
                trait_args,
                target,
                &mut std::collections::HashSet::new(),
            )
        })
    }

    /// The first argument `trait_name`, instantiated at `trait_args`, reaches
    /// `target` at — as itself, or through the traits it extends.
    ///
    /// Each parent's arguments are written in the extending trait's parameters,
    /// so they are read through [`apply_generic_sub`] on the way down, as every
    /// clause is. Each trait is visited once, so a circular `extends` cannot
    /// hang the walk.
    fn trait_argument_through_trait(
        &self,
        trait_name: &str,
        trait_args: &[Type],
        target: &str,
        visited: &mut std::collections::HashSet<String>,
    ) -> Option<Type> {
        if trait_name == target {
            return Some(
                trait_args
                    .first()
                    .cloned()
                    .unwrap_or_else(unspecified_element_type),
            );
        }
        if !visited.insert(trait_name.to_string()) {
            return None;
        }
        let Some(TypeDefinition::Trait(trait_def)) =
            self.type_table.global_type_definitions.get(trait_name)
        else {
            return None;
        };
        let subs = generic_substitution(trait_def.generics.as_deref(), trait_args);
        trait_def.parent_traits.iter().find_map(|parent_name| {
            let parent_args: Vec<Type> = trait_def
                .parent_trait_args
                .get(parent_name)
                .into_iter()
                .flatten()
                .map(|arg| apply_generic_sub(arg, &subs))
                .collect();
            self.trait_argument_through_trait(parent_name, &parent_args, target, visited)
        })
    }

    /// Determines whether a type is iterable (can be used in a for loop).
    ///
    /// A type is iterable if it is one of:
    /// - String
    /// - A built-in collection (List, Array, Set, Map)
    /// - Tuple
    /// - Range
    /// - A custom class reaching the Iterable trait
    ///
    /// The class case defers to [`Self::class_is_iterable`], which reads the one
    /// definition of iterability: a hint that offers a `for` loop where `for`
    /// would be rejected, or stays silent where it would be accepted, is worse
    /// than no hint.
    pub(crate) fn type_is_iterable(&self, type_name: &str, context: &Context) -> bool {
        use crate::ast::types::STRING_TYPE_NAME;

        // String is iterable
        if type_name == STRING_TYPE_NAME {
            return true;
        }

        // Built-in collections are iterable
        if BuiltinCollectionKind::from_name(type_name).is_some() {
            return true;
        }

        // Tuple is iterable
        if type_name == TUPLE_TYPE_NAME {
            return true;
        }

        // Range is iterable
        if is_range_type_name(type_name) {
            return true;
        }

        // Check if it's a custom class reaching Iterable
        let def_opt = context
            .resolve_type_definition(type_name)
            .or_else(|| self.type_table.global_type_definitions.get(type_name));

        if let Some(TypeDefinition::Class(_)) = def_opt {
            return self.class_is_iterable(type_name);
        }

        false
    }

    /// Extracts a name from an identifier expression.
    pub(crate) fn extract_name<'a>(&self, expr: &'a Expression) -> Result<&'a str, String> {
        match &expr.node {
            ExpressionKind::Identifier(name, _) => Ok(name.as_str()),
            _ => Err("Expected identifier".to_string()),
        }
    }

    /// Extracts a type name from an expression (identifier or type expression).
    pub(crate) fn extract_type_name<'a>(&self, expr: &'a Expression) -> Result<&'a str, String> {
        match &expr.node {
            ExpressionKind::Identifier(name, _) => Ok(name.as_str()),
            ExpressionKind::Type(ty, _) => match &ty.kind {
                TypeKind::Custom(name, _) => Ok(name.as_str()),
                _ => Err("Expected custom type".to_string()),
            },
            // `inheritance_identifier` emits TypeDeclaration for `ClassName<T>` in
            // `extends` / `implements` clauses.  Extract the base name from the inner
            // identifier expression.
            ExpressionKind::TypeDeclaration(inner, _, _, _) => {
                if let ExpressionKind::Identifier(name, _) = &inner.node {
                    Ok(name.as_str())
                } else {
                    Err("Expected identifier in type declaration".to_string())
                }
            }
            _ => Err("Expected type identifier".to_string()),
        }
    }

    /// Extracts a Type from a type expression.
    ///
    /// A written type naming a type its module keeps private reads as that
    /// type's identity, wherever it is read from.
    pub(crate) fn extract_type_from_expression(&self, expr: &Expression) -> Result<Type, String> {
        match &expr.node {
            ExpressionKind::Type(t, is_nullable) => {
                let written = self.written_type_spelling(expr).unwrap_or(t);
                if *is_nullable {
                    Ok(make_type(TypeKind::Option(Box::new(written.clone()))))
                } else {
                    Ok(written.clone())
                }
            }
            _ => Err("Expected type expression".to_string()),
        }
    }

    /// Resolves a type expression to a concrete Type.
    ///
    /// Handles:
    /// - Built-in collection types (List, Set, Map, Range)
    /// - Option types
    /// - Custom types with generic arguments
    /// - Type aliases
    /// - Generic type parameters
    pub(crate) fn resolve_type_expression(&mut self, expr: &Expression, context: &Context) -> Type {
        let set_allowed = std::mem::take(&mut self.type_set_allowed);
        let resolved = self.resolving_written_type(expr, |checker| {
            match checker.extract_type_from_expression(expr) {
                Ok(t) => checker.resolve_type_kind(t, expr, context),
                Err(msg) => {
                    checker.report_error(DiagnosticCode::TypTypeNotFound, msg, expr.span);
                    Self::error_type()
                }
            }
        });
        if !set_allowed && matches!(resolved.kind, TypeKind::OneOf(_)) {
            self.report_type_set_as_value(expr, &resolved);
            return Self::error_type();
        }
        resolved
    }

    /// Resolves a type expression written where a type set is allowed: a type
    /// parameter's bound or a `type` declaration's target.
    pub(crate) fn resolve_bound_type(&mut self, expr: &Expression, context: &Context) -> Type {
        self.type_set_allowed = true;
        self.resolve_type_expression(expr, context)
    }

    /// Refuses a type set written as the type of a value.
    fn report_type_set_as_value(&mut self, expr: &Expression, set: &Type) {
        let members = spelled(set);
        let written = match &expr.node {
            ExpressionKind::Type(written, _) => spelled(written),
            _ => members.clone(),
        };
        let message = if written == members {
            format!("'{members}' is a type set, which bounds a type parameter and cannot be the type of a value")
        } else {
            format!("'{written}' is a type set ({members}), which bounds a type parameter and cannot be the type of a value")
        };
        self.report_error_with_help(
            DiagnosticCode::TypTypeSetAsValue,
            message,
            expr.span,
            format!("use one of its members, or take the value as a type parameter: `fn f<T is {written}>(x T)`"),
        );
    }

    /// Resolves a type set's members, folding a member that is itself a set
    /// into this one, so `type Number is Real or int` holds every `Real`.
    fn resolve_type_set(&mut self, members: Vec<TypeArgument>, context: &Context) -> Type {
        let mut resolved: Vec<Type> = Vec::with_capacity(members.len());
        for member in &members {
            self.type_set_allowed = true;
            let member_type = self.resolve_type_argument(member, context);
            let parts = match member_type.kind {
                TypeKind::OneOf(nested) => nested
                    .iter()
                    .filter_map(|part| self.extract_type_from_argument(part).ok())
                    .collect(),
                _ => vec![member_type],
            };
            for part in parts {
                if !resolved.iter().any(|seen| seen.kind == part.kind) {
                    resolved.push(part);
                }
            }
        }
        let members = resolved
            .into_iter()
            .map(|member| self.create_type_argument(member))
            .collect();
        make_type(TypeKind::OneOf(members))
    }

    /// Resolves a type argument the compiler built from another module's
    /// declaration, reporting whatever it cannot resolve at `use_site`.
    ///
    /// Such an argument carries no source range of its own, so every report
    /// about one would otherwise render at the file's first byte. `use_site`
    /// is the expression the reader actually wrote — the one that needed the
    /// declared type read here.
    pub(crate) fn resolve_type_argument_at(
        &mut self,
        argument: &TypeArgument,
        use_site: Span,
        context: &Context,
    ) -> Type {
        let previous = self.synthesized_type_use_site.replace(use_site);
        let resolved = self.resolve_type_argument(argument, context);
        self.synthesized_type_use_site = previous;
        resolved
    }

    /// Resolves a Type based on its kind.
    fn resolve_type_kind(&mut self, t: Type, expr: &Expression, context: &Context) -> Type {
        match t.kind {
            TypeKind::List(inner) => self.resolve_list_type(inner, context),
            TypeKind::Set(inner) => self.resolve_set_type(inner, context),
            TypeKind::Map(k, v) => self.resolve_map_type(k, v, context),
            TypeKind::Option(inner) => self.resolve_option_type(*inner, expr, context),
            TypeKind::Array(inner, size) => self.resolve_array_type(inner, size, context),
            TypeKind::Result(ok, err) => self.resolve_result_type(ok, err, context),
            TypeKind::Custom(name, args) => self.resolve_custom_type(&name, args, expr, context),
            TypeKind::Tuple(elements) => self.resolve_tuple_type(elements, context),
            TypeKind::OneOf(members) => self.resolve_type_set(members, context),
            TypeKind::Function(function) if function.generics.is_none() => {
                self.resolve_function_type(&function, context)
            }
            _ => make_type(t.kind),
        }
    }

    fn resolve_list_type(&mut self, inner: Box<TypeArgument>, context: &Context) -> Type {
        let resolved_inner = self.resolve_type_argument(&inner, context);
        make_type(TypeKind::Custom(
            BuiltinCollectionKind::List.name().to_string(),
            Some(vec![self.create_type_argument(resolved_inner)]),
        ))
    }

    fn resolve_set_type(&mut self, inner: Box<TypeArgument>, context: &Context) -> Type {
        let resolved_inner = self.resolve_type_argument(&inner, context);
        self.refuse_optional_member(MatchedBy::SetElement, &resolved_inner, inner.span);
        make_type(TypeKind::Custom(
            BuiltinCollectionKind::Set.name().to_string(),
            Some(vec![self.create_type_argument(resolved_inner)]),
        ))
    }

    fn resolve_map_type(
        &mut self,
        k: Box<TypeArgument>,
        v: Box<TypeArgument>,
        context: &Context,
    ) -> Type {
        let rk = self.resolve_type_argument(&k, context);
        self.refuse_optional_member(MatchedBy::MapKey, &rk, k.span);
        let rv = self.resolve_type_argument(&v, context);
        make_type(TypeKind::Custom(
            BuiltinCollectionKind::Map.name().to_string(),
            Some(vec![
                self.create_type_argument(rk),
                self.create_type_argument(rv),
            ]),
        ))
    }

    /// Resolves a closure type: each parameter type and the return are
    /// resolved where they are written, so what their names resolve to is
    /// recorded against them, and the type keeps its written form with those
    /// names spelled as identities. A closure type declaring type parameters
    /// of its own is kept as written. A `Self` it spells is read here, as the
    /// type the enclosing class or trait gives it: the written form is read
    /// again wherever the type is used, outside that class or trait.
    fn resolve_function_type(&mut self, function: &FunctionTypeData, context: &Context) -> Type {
        for param in &function.params {
            self.resolve_type_expression(&param.typ, context);
        }
        if let Some(ret) = &function.return_type {
            self.resolve_type_expression(ret, context);
        }
        let qualified = make_type(TypeKind::Function(Box::new(
            self.qualified_function(function),
        )));
        match &context.current_self_type {
            Some(self_type) if crate::type_checker::trait_self::spells_written_self(&qualified) => {
                let mut substitution = std::collections::HashMap::with_capacity(1);
                crate::type_checker::trait_self::pin_self(&mut substitution, self_type.clone());
                self.substitute_type(&qualified, &substitution)
            }
            Some(_) | None => qualified,
        }
    }

    /// Resolves the optional `T?` or `Option<T>` written as `written`.
    ///
    /// The payload is resolved as the expression the optional is written in,
    /// so what its name resolved to is recorded against that expression, as it
    /// is for the payload of any other written type. An optional read back
    /// from the spelling recorded for `written` has its names recorded
    /// already, and resolving its payload under the same id would read that
    /// spelling, the optional itself, again.
    fn resolve_option_type(
        &mut self,
        inner: Type,
        written: &Expression,
        context: &Context,
    ) -> Type {
        let mut inner_expr = self.create_type_expression(inner);
        if self.written_type_spelling(written).is_none() {
            inner_expr.id = written.id;
        }
        let resolved_inner = self.resolve_type_expression(&inner_expr, context);
        make_type(TypeKind::Option(Box::new(resolved_inner)))
    }

    fn resolve_array_type(
        &mut self,
        inner: Box<TypeArgument>,
        size: Box<TypeArgument>,
        context: &Context,
    ) -> Type {
        let resolved_inner = self.resolve_type_argument(&inner, context);
        let folded_size = self.folded_array_size(&size, context);
        make_type(TypeKind::Custom(
            BuiltinCollectionKind::Array.name().to_string(),
            Some(vec![self.create_type_argument(resolved_inner), folded_size]),
        ))
    }

    fn resolve_result_type(
        &mut self,
        ok: Box<TypeArgument>,
        err: Box<TypeArgument>,
        context: &Context,
    ) -> Type {
        let ok_type = self.resolve_type_argument(&ok, context);
        let err_type = self.resolve_type_argument(&err, context);
        make_type(TypeKind::Custom(
            "Result".to_string(),
            Some(vec![
                self.create_type_argument(ok_type),
                self.create_type_argument(err_type),
            ]),
        ))
    }

    fn resolve_tuple_type(&mut self, elements: Vec<TypeArgument>, context: &Context) -> Type {
        let resolved_elements: Vec<TypeArgument> = elements
            .iter()
            .map(|element| {
                let resolved = self.resolve_type_argument(element, context);
                self.create_type_argument(resolved)
            })
            .collect();
        make_type(TypeKind::Tuple(resolved_elements))
    }

    /// Resolves a custom type (user-defined or built-in generic type).
    fn resolve_custom_type(
        &mut self,
        name: &str,
        args: Option<Vec<TypeArgument>>,
        expr: &Expression,
        context: &Context,
    ) -> Type {
        if name == crate::ast::types::SELF_TYPE_NAME {
            if let Some(self_type) = &context.current_self_type {
                return self_type.clone();
            }
            self.report_error(
                DiagnosticCode::TypTraitDefinition,
                "'Self' can only be used inside a class or trait".to_string(),
                expr.span,
            );
            return Self::error_type();
        }

        // A value generic is carried through substitution as a marker wrapping
        // the expression it stands for, and that marker is already resolved: it
        // denotes a value, not a type. Looking its name up would fail, and the
        // failure would put the marker in front of the reader.
        if name == crate::type_checker::generics::VALUE_GENERIC_MARKER {
            return make_type(TypeKind::Custom(name.to_string(), args));
        }

        // Handle built-in generic type aliases
        if let Some(resolved) = self.resolve_builtin_type_alias(name, &args, context) {
            if matches!(resolved.kind, TypeKind::Option(_)) {
                self.record_generic_optional(expr.id);
            }
            return resolved;
        }

        // Resolve generic arguments recursively
        let resolved_args = args.map(|args_vec| {
            args_vec
                .iter()
                .map(|arg| match &arg.node {
                    // A bare name parses as a type; one naming an integer
                    // constant is the value it names. The value an argument
                    // resolves to is recorded, so the stages after checking
                    // read the written type at the instantiation it names.
                    TypeArgKind::Value(_) => self.recorded_value_argument(name, arg, context),
                    TypeArgKind::Type(..)
                        if Self::try_eval_const_argument(arg, Some(context)).is_some() =>
                    {
                        self.recorded_value_argument(name, arg, context)
                    }
                    TypeArgKind::Type(..) => {
                        let resolved_type = self.resolve_type_argument(arg, context);
                        Self::resolved_type_argument(resolved_type, arg.span)
                    }
                })
                .collect()
        });

        self.resolve_written_type_name(name, resolved_args, expr, context)
    }

    /// The value argument `arg` of the written type `class`, resolved as
    /// [`Self::value_argument`] resolves it and recorded for the written
    /// type's spelling.
    fn recorded_value_argument(
        &mut self,
        class: &str,
        arg: &TypeArgument,
        context: &Context,
    ) -> TypeArgument {
        let resolved = self.value_argument(class, arg, context);
        if !matches!(&resolved.node, TypeArgKind::Type(..)) {
            self.record_folded_value_argument(arg, &resolved);
        }
        resolved
    }

    /// Resolves the type written as `name`, at `resolved_args`, to its
    /// definition.
    ///
    /// User-written type expressions must name a type visible in scope; a
    /// callee's declared signature is read on behalf of the module that wrote
    /// it, so it resolves from the definitions the import kept rather than from
    /// what this scope may name.
    fn resolve_written_type_name(
        &mut self,
        name: &str,
        resolved_args: Option<Vec<TypeArgument>>,
        expr: &Expression,
        context: &Context,
    ) -> Type {
        let Some(identity) = self.written_name_identity(name, expr, context) else {
            let span = self.declared_signature_site.unwrap_or(expr.span);
            self.report_type_not_visible(name, span);
            return Self::error_type();
        };
        self.record_qualified_name(expr, &identity);
        let Some(def) = self.definition_named(name, &identity, context) else {
            if self.is_hidden_type_name(name) {
                self.report_type_not_visible(name, expr.span);
            } else {
                self.report_unknown_type(name, expr, context);
            }
            return Self::error_type();
        };
        // Types used purely as annotations (e.g. `private trait Foo` in a
        // parameter position) never go through the identifier-lookup path
        // that enforces `check_visibility`. We close that gap here: if the
        // type also has a symbol-table entry (all user-defined types do) we
        // check its top-level visibility now.
        if !self.is_type_symbol_visible(&identity) {
            self.report_type_not_visible(name, expr.span);
            return Self::error_type();
        }
        self.validate_and_resolve_type_definition(&identity, def, resolved_args, expr, context)
    }

    /// The identity the name `name`, written as `expr`, resolves to; `None`
    /// when it names a type the module being checked may not see.
    ///
    /// A callee's declared signature is resolved in the module that declares
    /// it, so a name that module resolved to a type it keeps private stays
    /// that type, and is refused anywhere else.
    fn written_name_identity<'n>(
        &self,
        name: &'n str,
        expr: &Expression,
        context: &Context,
    ) -> Option<std::borrow::Cow<'n, str>> {
        use std::borrow::Cow;
        if crate::ast::type_identity::is_qualified(name) {
            return self.may_name_type(name).then_some(Cow::Borrowed(name));
        }
        let declared = self
            .resolving_declared_signature
            .then(|| self.declared_signature_identity(expr))
            .flatten();
        match declared {
            Some(identity) if self.may_name_type(identity) => Some(Cow::Owned(identity.to_owned())),
            Some(_) => None,
            None => Some(match self.private_identity_in(name, context) {
                Some(identity) => Cow::Owned(identity.to_owned()),
                None => Cow::Borrowed(name),
            }),
        }
    }

    /// The definition of the type `identity`, written as `name`: a type
    /// parameter in scope, a type visible here, or — for a callee's declared
    /// signature, read on behalf of the module that wrote it — any registered
    /// type.
    fn definition_named(
        &self,
        name: &str,
        identity: &str,
        context: &Context,
    ) -> Option<TypeDefinition> {
        if identity == name {
            if let Some(def @ TypeDefinition::Generic(_)) = context.resolve_type_definition(name) {
                return Some(def.clone());
            }
        }
        let reachable = self.resolving_declared_signature
            || self.type_table.visible_type_names.contains(identity);
        reachable
            .then(|| self.type_table.global_type_definitions.get(identity))
            .flatten()
            .cloned()
    }

    /// Whether the symbol-table entry of the type `identity`, if there is
    /// one, is visible from the module being checked.
    fn is_type_symbol_visible(&self, identity: &str) -> bool {
        self.type_table
            .global_scope
            .get(identity)
            .is_none_or(|sym| self.check_visibility(&sym.visibility, &sym.module))
    }

    /// Whether `name` names a type the module being checked may not see: one
    /// another module keeps private, or one whose symbol-table entry is
    /// private to another module.
    fn is_hidden_type_name(&self, name: &str) -> bool {
        self.modules.is_kept_private_elsewhere(name)
            || self.type_table.global_scope.get(name).is_some_and(|sym| {
                matches!(sym.ty.kind, TypeKind::Meta(_))
                    && !self.check_visibility(&sym.visibility, &sym.module)
            })
    }

    fn report_type_not_visible(&mut self, name: &str, span: Span) {
        self.report_error(
            DiagnosticCode::TypNameNotVisible,
            format!(
                "Type '{}' is not visible",
                crate::type_checker::diagnostics::shown_type_name(name)
            ),
            span,
        );
    }

    /// Resolves built-in type aliases like Map<K,V>, List<T>, Set<T>.
    fn resolve_builtin_type_alias(
        &mut self,
        name: &str,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        // Try collection types first (capitalized: "Array", "List", "Map", "Set")
        if let Some(kind) = BuiltinCollectionKind::from_name(name) {
            return match kind {
                BuiltinCollectionKind::Array => self.resolve_alias_array(args, context),
                BuiltinCollectionKind::List => self.resolve_alias_list(args, context),
                BuiltinCollectionKind::Map => self.resolve_alias_map(args, context),
                BuiltinCollectionKind::Set => self.resolve_alias_set(args, context),
            };
        }

        // Lowercase collection aliases (legacy support).
        match name {
            n if n == LIST_LOWERCASE_ALIAS => return self.resolve_alias_list(args, context),
            n if n == SET_LOWERCASE_ALIAS => return self.resolve_alias_set(args, context),
            _ => {}
        }

        // Non-collection types using constants
        if self
            .optional_enum()
            .is_some_and(|optional| optional.name == name)
        {
            return self.resolve_alias_option(args, context);
        }
        match name {
            n if n == LINEAR_TYPE_NAME => self.resolve_alias_linear(args, context),
            _ => None,
        }
    }

    fn resolve_alias_map(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 2 {
            return None;
        }
        let k = self.resolve_type_argument(&args[0], context);
        self.refuse_optional_member(MatchedBy::MapKey, &k, args[0].span);
        self.refuse_unmatchable_element(MatchedBy::MapKey, &k, args[0].span, context);
        let v = self.resolve_type_argument(&args[1], context);
        Some(make_type(TypeKind::Custom(
            BuiltinCollectionKind::Map.name().to_string(),
            Some(vec![
                self.create_type_argument(k),
                self.create_type_argument(v),
            ]),
        )))
    }

    fn resolve_alias_array(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 2 {
            return None;
        }
        let elem = self.resolve_type_argument(&args[0], context);
        let folded_size = self.folded_array_size(&args[1], context);
        Some(make_type(TypeKind::Custom(
            BuiltinCollectionKind::Array.name().to_string(),
            Some(vec![self.create_type_argument(elem), folded_size]),
        )))
    }

    /// The size `size` of an array type, as the integer it folds to where
    /// `context` is in scope: a named constant, or arithmetic over one, is
    /// the value it names, as a literal is. A size that folds is recorded for
    /// the written type, so the stages after checking, which have no scope to
    /// fold a name in, read the value; any other size is left as written.
    fn folded_array_size(&mut self, size: &TypeArgument, context: &Context) -> TypeArgument {
        let Some(value) = Self::try_eval_const_argument(size, Some(context)) else {
            return size.clone();
        };
        let folded = rewritten(size, TypeArgKind::Value(ValueArg::Int(value)));
        self.record_folded_value_argument(size, &folded);
        folded
    }

    fn resolve_alias_list(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 1 {
            return None;
        }
        let t = self.resolve_type_argument(&args[0], context);
        Some(make_type(TypeKind::Custom(
            BuiltinCollectionKind::List.name().to_string(),
            Some(vec![self.create_type_argument(t)]),
        )))
    }

    fn resolve_alias_set(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 1 {
            return None;
        }
        let t = self.resolve_type_argument(&args[0], context);
        self.refuse_optional_member(MatchedBy::SetElement, &t, args[0].span);
        self.refuse_unmatchable_element(MatchedBy::SetElement, &t, args[0].span, context);
        Some(make_type(TypeKind::Custom(
            BuiltinCollectionKind::Set.name().to_string(),
            Some(vec![self.create_type_argument(t)]),
        )))
    }

    /// Refuse the element a constructed Set, or the key a constructed Map, is
    /// instantiated at when `==` cannot compare two of its values, the way the
    /// same type written as an annotation is refused.
    ///
    /// `span` is the written instantiation, reported where the argument
    /// itself carries no position.
    pub(crate) fn refuse_unmatchable_collection_argument(
        &mut self,
        class: &str,
        resolved_args: &[TypeArgument],
        written_args: &[Expression],
        span: Span,
        context: &Context,
    ) {
        let role = match BuiltinCollectionKind::from_name(class) {
            Some(BuiltinCollectionKind::Set) => MatchedBy::SetElement,
            Some(BuiltinCollectionKind::Map) => MatchedBy::MapKey,
            Some(BuiltinCollectionKind::Array | BuiltinCollectionKind::List) | None => return,
        };
        let (Some(resolved), Some(written)) = (resolved_args.first(), written_args.first()) else {
            return;
        };
        let at = if written.span == Span::default() {
            span
        } else {
            written.span
        };
        if let Ok(ty) = self.extract_type_from_argument(resolved) {
            self.refuse_unmatchable_element(role, &ty, at, context);
        }
    }

    /// Refuse `ty` as `role` — a Set element or a Map key — when `==` cannot
    /// compare two of its values: the collection matches what it holds by
    /// `==`, so a value it cannot compare could be added twice and never found.
    ///
    /// A type spelling one of the body's own parameters is decided where the
    /// parameter is bound, so the comparison the collection runs is recorded
    /// as one the body makes, and each instantiation answers it.
    fn refuse_unmatchable_element(
        &mut self,
        role: MatchedBy,
        ty: &Type,
        span: Span,
        context: &Context,
    ) {
        if let Err(reason) = self.check_type_structurally_comparable(ty) {
            let explained = reason.message();
            let explained = explained.trim_start_matches("Type mismatch: ");
            let shown = crate::type_checker::diagnostics::spelled(ty);
            let message = match role {
                MatchedBy::SetElement => format!(
                    "`{shown}` cannot be a Set element, which is matched by `==`: {explained}"
                ),
                MatchedBy::MapKey => {
                    format!("`{shown}` cannot be a Map key, which is matched by `==`: {explained}")
                }
            };
            self.push_refused_comparison(
                reason.own_code(),
                message,
                span,
                TypeSides::wanting("a type `==` can compare", ty),
                (
                    reason.help(),
                    crate::type_checker::type_mismatch::MismatchExtras::default(),
                ),
            );
            return;
        }
        let equal = crate::ast::operator::BinaryOp::Equal;
        let result = make_type(TypeKind::Boolean);
        self.record_binary_requirement(
            (ty, &equal, ty),
            &result,
            crate::type_checker::instantiation_requirements::WrittenLiterals::default(),
            context,
        );
        self.record_element_matching(ty, span, context);
    }

    fn resolve_alias_option(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 1 {
            return None;
        }
        let t = self.resolve_type_argument(&args[0], context);
        Some(make_type(TypeKind::Option(Box::new(t))))
    }

    fn resolve_alias_linear(
        &mut self,
        args: &Option<Vec<TypeArgument>>,
        context: &Context,
    ) -> Option<Type> {
        let args = args.as_ref()?;
        if args.len() != 1 {
            return None;
        }
        let t = self.resolve_type_argument(&args[0], context);
        Some(make_type(TypeKind::Linear(Box::new(t))))
    }

    /// Validates a type definition and returns the resolved type.
    fn validate_and_resolve_type_definition(
        &mut self,
        name: &str,
        def: TypeDefinition,
        resolved_args: Option<Vec<TypeArgument>>,
        expr: &Expression,
        context: &Context,
    ) -> Type {
        if let Some(own) = Self::own_definition_type(name, &def, resolved_args.as_deref(), context)
        {
            return own;
        }
        match def {
            TypeDefinition::Struct(struct_def) => {
                self.validate_generics(&resolved_args, &struct_def.generics, context, expr.span);
                self.validate_vector_component(name, resolved_args.as_deref(), expr.span);
                make_type(TypeKind::Custom(name.to_string(), resolved_args))
            }
            TypeDefinition::Enum(enum_def) => {
                self.validate_generics(&resolved_args, &enum_def.generics, context, expr.span);
                make_type(TypeKind::Custom(name.to_string(), resolved_args))
            }
            TypeDefinition::Generic(gen_def) => {
                if resolved_args.is_some() {
                    self.report_error(
                        DiagnosticCode::TypGenericArgumentCount,
                        "Generic type parameter cannot have generic arguments".to_string(),
                        expr.span,
                    );
                }
                make_type(TypeKind::Generic(name.to_string(), gen_def.bounds.clone()))
            }
            TypeDefinition::Alias(alias_def) => {
                self.resolve_type_alias(name, alias_def, resolved_args, expr, context)
            }
            TypeDefinition::Class(class_def) => {
                self.validate_generics(&resolved_args, &class_def.generics, context, expr.span);
                make_type(TypeKind::Custom(name.to_string(), resolved_args))
            }
            TypeDefinition::Trait(trait_def) => {
                self.validate_generics(&resolved_args, &trait_def.generics, context, expr.span);
                make_type(TypeKind::Custom(name.to_string(), resolved_args))
            }
        }
    }

    /// The type a class, trait or enum's own name stands for when it is written
    /// bare inside its own body: the definition at its own generic parameters,
    /// which is what `Self` resolves to there.
    ///
    /// Stored with no arguments instead, a generic definition's own name would
    /// be carried that way into every signature naming it, and a call site
    /// substituting the receiver's type arguments into that signature outside
    /// the body would read the parameter as the definition with no arguments —
    /// an arity mismatch against every instantiation, the receiver's included.
    ///
    /// A name written with arguments already says which instantiation it means,
    /// and a name a generic parameter shadows stands for that parameter.
    fn own_definition_type(
        name: &str,
        def: &TypeDefinition,
        args: Option<&[TypeArgument]>,
        context: &Context,
    ) -> Option<Type> {
        if args.is_some() || context.current_class.as_deref() != Some(name) {
            return None;
        }
        let names_the_body_being_checked = match def {
            TypeDefinition::Class(_) | TypeDefinition::Trait(_) | TypeDefinition::Enum(_) => true,
            TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_) => {
                false
            }
        };
        if !names_the_body_being_checked {
            return None;
        }
        context.current_class_type.clone()
    }

    /// Refuses a vector written at a component type that has no inline layout.
    ///
    /// A vector is laid out from its component's byte width: a collection
    /// strides its elements by that width, and reference counting reads such an
    /// element as bytes rather than as a pointer. A component without a width
    /// leaves the two to disagree — codegen falls back to storing a pointer that
    /// nothing retains, and the element reads back as zeros or garbage — so the
    /// vector is refused here, where the component is written.
    ///
    /// A component still standing as a generic parameter is not judged: the
    /// concrete type arrives at the instantiation site, and refusing the
    /// parameter would refuse the vector declarations themselves. Only a
    /// resolved `Generic` counts as one — a bare `Custom` name is a struct or a
    /// class, which has no inline layout and is refused like any other.
    ///
    /// A type node the compiler synthesized carries no source range. It is a
    /// copy of a spelling the reader wrote somewhere — an array literal's
    /// inferred element type, a declaration read out of another module — and
    /// that occurrence is refused where it stands, so reporting again here
    /// would only repeat it against the file's first byte.
    pub(crate) fn validate_vector_component(
        &mut self,
        name: &str,
        args: Option<&[TypeArgument]>,
        span: Span,
    ) {
        if vec_dim(name).is_none() || span.is_empty() {
            return;
        }
        let Some(TypeArgKind::Type(component, _)) = args.and_then(|a| a.first()).map(|a| &a.node)
        else {
            return;
        };
        if is_vector_component(&component.kind)
            || matches!(component.kind, TypeKind::Error | TypeKind::Generic(..))
        {
            return;
        }
        self.report_error_with_help(
            DiagnosticCode::TypVectorBuiltin,
            format!(
                "Vector component type '{}' is not supported",
                spelled(component)
            ),
            span,
            format!("'{name}' component must be one of: {VECTOR_COMPONENT_TYPE_NAMES}"),
        );
    }

    /// Refuses `ty` when it is a vector whose component is not a scalar it can
    /// be held as,
    /// and answers whether it did — so the caller can stop rather than report a
    /// second, vaguer reason for the same type.
    ///
    /// [`Self::validate_vector_component`] refuses such a vector where its
    /// components are written; a type named in a position that constructs no
    /// value — the element of a sized array constructor — is never written that
    /// way, so the same refusal is asked for here.
    pub(crate) fn refuse_unsupported_vector_component(&mut self, ty: &Type, span: Span) -> bool {
        let TypeKind::Custom(name, args) = &ty.kind else {
            return false;
        };
        if vec_type_dim(&ty.kind).is_none()
            || held_value_layout(&ty.kind, LayoutScope::program(self.type_definitions())).is_some()
        {
            return false;
        }
        self.validate_vector_component(name, args.as_deref(), span);
        true
    }

    /// Resolves a type alias with generic substitution.
    fn resolve_type_alias(
        &mut self,
        name: &str,
        alias_def: super::context::AliasDefinition,
        resolved_args: Option<Vec<TypeArgument>>,
        expr: &Expression,
        _context: &Context,
    ) -> Type {
        let expected_count = alias_def.generics.as_ref().map_or(0, |g| g.len());
        let provided_count = resolved_args.as_ref().map_or(0, |a| a.len());

        if expected_count != provided_count {
            self.report_generic_count_mismatch(name, expected_count, provided_count, expr);
            return Self::error_type();
        }

        // Substitute generic parameters
        if let Some(gen_defs) = &alias_def.generics {
            let mut mapping = std::collections::HashMap::new();
            if let Some(args) = &resolved_args {
                for (gen_def, arg_expr) in gen_defs.iter().zip(args.iter()) {
                    let arg_type = self
                        .extract_type_from_argument(arg_expr)
                        .unwrap_or_else(|_| Self::error_type());
                    mapping.insert(gen_def.name.clone(), arg_type);
                }
            }
            return self.substitute_type(&alias_def.template, &mapping);
        }

        alias_def.template.clone()
    }

    /// Reports a generic argument count mismatch error.
    fn report_generic_count_mismatch(
        &mut self,
        name: &str,
        expected: usize,
        provided: usize,
        expr: &Expression,
    ) {
        let message = if expected == 0 && provided > 0 {
            format!(
                "Type alias '{}' is not generic but {} type argument(s) were provided",
                name, provided
            )
        } else if provided == 0 && expected > 0 {
            format!(
                "Type alias '{}' requires {} type argument(s)",
                name, expected
            )
        } else {
            format!(
                "Type alias '{}' expects {} type argument(s), got {}",
                name, expected, provided
            )
        };
        self.report_error(DiagnosticCode::TypGenericArgumentCount, message, expr.span);
    }

    /// Reports an unknown type error with suggestions.
    fn report_unknown_type(&mut self, name: &str, expr: &Expression, context: &Context) {
        let span = self.unknown_type_span(expr);
        if name.starts_with(|c: char| c.is_uppercase())
            && self.report_hidden_type_import_hint(name, span)
        {
            return;
        }

        let capacity = context
            .type_definitions
            .iter()
            .map(|s| s.len())
            .sum::<usize>()
            + self.type_table.global_type_definitions.len()
            + 6;
        let mut candidates: Vec<&str> = Vec::with_capacity(capacity);
        for scope in &context.type_definitions {
            candidates.extend(scope.keys().map(|s| s.as_str()));
        }
        candidates.extend(
            self.type_table
                .global_type_definitions
                .keys()
                .map(|s| s.as_str()),
        );
        candidates.extend(["Int", "Float", "String", "Bool", "Void", "Any"]);

        if let Some(suggestion) = find_best_match(name, &candidates) {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypTypeNotFound,
                format!("Unknown type: {}", name),
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, name, &suggestion),
            );
        } else {
            self.report_error(
                DiagnosticCode::TypTypeNotFound,
                format!("Unknown type: {}", name),
                span,
            );
        }
    }

    /// Where to report a type that did not resolve.
    ///
    /// A node the compiler synthesized from another module's declaration
    /// carries no source range, and a report against one renders at the file's
    /// first byte. The expression that needed the type is what the reader can
    /// act on, so it stands in.
    fn unknown_type_span(&self, expr: &Expression) -> Span {
        match self.synthesized_type_use_site {
            Some(use_site) if expr.span.is_empty() => use_site,
            Some(_) | None => expr.span,
        }
    }

    /// Tries to evaluate a constant integer expression at compile time,
    /// with context for resolving constant identifiers.
    pub(crate) fn try_eval_const_int_with_context(
        expr: &Expression,
        context: &Context,
    ) -> Option<i128> {
        Self::eval_const_int_inner(expr, Some(context))
    }

    /// Resolves a named binding to its constant integer value, or `None` when
    /// the name is unbound, reassignable, or non-integer. Shared by the bare
    /// identifier and value-generic type-slot (`Array<T, SIZE>`) arms so both
    /// fold a named binding the same way.
    ///
    /// A `const` and an immutable `let` both hold a single value for the whole
    /// lifetime of the binding, so either folds. A `var` can be assigned after
    /// its declaration, so the recorded initializer says nothing about the
    /// value at a later use site and never folds. A value parameter of the
    /// same name hides the binding, and is no constant.
    pub(crate) fn resolve_const_int(name: &str, context: Option<&Context>) -> Option<i128> {
        let info = context?.resolve_value_info(name)?;
        if !info.is_constant && info.mutable {
            return None;
        }
        match &info.value {
            Some(Literal::Integer(val)) => val.as_i128(),
            _ => None,
        }
    }

    /// The integer a value generic's argument folds to: a value, or a bare
    /// name read as a constant (a value slot parses `SIZE` as a type);
    /// `None` for any other type, or a name with no constant value.
    pub(crate) fn try_eval_const_argument(
        argument: &TypeArgument,
        context: Option<&Context>,
    ) -> Option<i128> {
        match &argument.node {
            TypeArgKind::Value(value) => {
                value.fold(&mut |name| Self::resolve_const_int(name, context))
            }
            TypeArgKind::Type(ty, false) => match &ty.kind {
                TypeKind::Custom(name, None) => Self::resolve_const_int(name, context),
                _ => None,
            },
            TypeArgKind::Type(_, true) => None,
        }
    }

    fn eval_const_int_inner(expr: &Expression, context: Option<&Context>) -> Option<i128> {
        match &expr.node {
            ExpressionKind::Literal(Literal::Integer(val)) => val.as_i128(),
            ExpressionKind::Identifier(name, _) => Self::resolve_const_int(name, context),
            // A value-generic slot parses a bare named const as a type
            // (`Array<T, SIZE>` → `Type(Custom("SIZE"))`); resolve it as a
            // constant so it folds like the identifier form.
            ExpressionKind::Type(ty, false) => match &ty.kind {
                TypeKind::Custom(name, None) => Self::resolve_const_int(name, context),
                _ => None,
            },
            // A negated literal is folded from the literal itself, which is
            // what makes `i128::MIN` — whose magnitude only a `u128` holds —
            // a constant; any other negation must stay in range.
            ExpressionKind::Unary(UnaryOp::Negate, inner) => match &inner.node {
                ExpressionKind::Literal(Literal::Integer(val)) => val.negated(),
                _ => Self::eval_const_int_inner(inner, context)?.checked_neg(),
            },
            ExpressionKind::Unary(UnaryOp::Plus, inner) => {
                Self::eval_const_int_inner(inner, context)
            }
            ExpressionKind::Binary(left, op, right) => {
                let l = Self::eval_const_int_inner(left, context)?;
                let r = Self::eval_const_int_inner(right, context)?;
                checked_integer_arithmetic(*op, l, r)
            }
            ExpressionKind::Call(callee, args) => {
                if args.is_empty() {
                    if let ExpressionKind::Identifier(name, _) = &callee.node {
                        if let Some(ctx) = context {
                            if let Some(info) = ctx.resolve_info(name) {
                                if info.is_constant {
                                    if let Some(Literal::Integer(val)) = &info.value {
                                        return val.as_i128();
                                    }
                                }
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Records that the error `message` at `span` in the current file has been
    /// reported, and answers whether this is its first report. The file is
    /// the imported module being checked, so the same error at the same
    /// position in two modules is two reports.
    pub(crate) fn mark_first_report(&mut self, message: &str, span: Span) -> bool {
        let file = self
            .modules
            .current_source_override
            .as_ref()
            .map(|(path, _)| path.clone());
        self.diagnostics.mark_reported(ReportKey {
            file,
            message: message.to_owned(),
            span,
        })
    }

    /// Reports a syntax error from an imported module, preserving its original
    /// error code and title. The caller must set `current_source_override` before
    /// calling this so the error is attributed to the correct file.
    pub(crate) fn report_syntax_error(&mut self, syntax_err: &crate::error::syntax::SyntaxError) {
        let mut err = crate::error::type_error::TypeError::from_syntax_error(syntax_err);
        err.source_override = self.modules.current_source_override.clone();
        if self.mark_first_report(&syntax_err.to_string(), syntax_err.span) {
            self.diagnostics.push_error(err);
        }
    }

    /// Returns the binding name when `expr` is a bare identifier whose symbol
    /// is gpu-resident. Compound expressions, unresolved names, and host
    /// bindings yield `None`. Shared by the element-cross-read, host-call, and
    /// cross-residency-assignment validation.
    /// Methods on a gpu-resident array that read only compile-time metadata and
    /// never touch the device buffer. Safe from any host context and safe as a
    /// function-param operation. Single source of truth shared by the host-context
    /// member-call gate and `compute_function_residency` whitelist so the
    /// two cannot diverge on what counts as buffer-touching.
    pub(crate) fn is_gpu_metadata_method(name: &str) -> bool {
        name == "length"
    }

    /// Method-form calls on a gpu-resident array that are sanctioned from
    /// top-level host context: metadata reads (`length`) plus the bulk device
    /// operations that have dedicated readback hooks (`slice` returns a host
    /// `List`, `reduce` returns a scalar). Each yields a fresh host value without
    /// a per-element cross-read. Every other method touches the buffer and is
    /// rejected.
    pub(crate) fn is_sanctioned_gpu_host_method(name: &str) -> bool {
        Self::is_gpu_metadata_method(name) || matches!(name, "slice" | "reduce")
    }

    /// Refuses the `out` buffer parameter `param` of `function`, a function
    /// device code calls at `span`: a kernel writes a buffer element where it
    /// holds the buffer, so a call never writes one.
    pub(crate) fn refuse_out_buffer_parameter(&mut self, function: &str, param: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "'{function}' runs on the device and writes the buffer passed as its 'out' \
                 parameter '{param}': a function a kernel calls reads a buffer, and only the \
                 kernel holding the buffer writes its elements"
            ),
            span,
            format!(
                "return the value the function computes instead of writing '{param}', and \
                 write the element where the kernel holds the buffer, handing the function \
                 the buffer and the index it reads, e.g. `seen[i] = next(seen, i)`"
            ),
        );
    }

    /// Whether the argument `arg` of a call device code makes is a buffer
    /// the kernel binds: a gpu-resident binding, or a parameter of the
    /// device code, which its launch binds. An array the kernel declares
    /// itself is neither.
    pub(crate) fn names_device_buffer(&self, arg: &Expression, context: &Context) -> bool {
        let ExpressionKind::Identifier(name, None) = &arg.node else {
            return false;
        };
        let Some(info) = context.resolve_info(name) else {
            return false;
        };
        let is_bound_parameter = info.is_parameter && context.is_device_code();
        match info.residency {
            BindingResidency::Gpu => true,
            BindingResidency::Host => is_bound_parameter,
        }
    }

    pub(crate) fn gpu_resident_identifier<'a>(
        &self,
        expr: &'a Expression,
        context: &Context,
    ) -> Option<&'a str> {
        let ExpressionKind::Identifier(name, None) = &expr.node else {
            return None;
        };
        match context.resolve_info(name)?.residency {
            BindingResidency::Gpu => Some(name.as_str()),
            BindingResidency::Host => None,
        }
    }

    /// Records a type error under `code`. Every diagnosis must name the registry
    /// family it belongs to, so a new call site cannot go out uncoded.
    pub(crate) fn report_error(&mut self, code: DiagnosticCode, message: String, span: Span) {
        if self.suppress_diagnostics {
            return;
        }
        if self.mark_first_report(&message, span) {
            let mut err = TypeError::coded(code, message, span, None);
            err.source_override = self.modules.current_source_override.clone();
            self.diagnostics.push_error(err);
        }
    }

    /// Records a type error together with the repair that resolves it.
    ///
    /// The caller supplies the repair because only the check that raised the
    /// error knows the facts it rests on; nothing downstream re-derives them
    /// from the message text.
    pub(crate) fn report_error_with_repair(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        repair: RepairRequest,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        if self.mark_first_report(&message, span) {
            let mut err = TypeError::coded(code, message, span, None);
            err.source_override = self.modules.current_source_override.clone();
            err.repair = Some(repair);
            self.diagnostics.push_error(err);
        }
    }

    /// Records a type error together with the other places the same defect
    /// shows up.
    ///
    /// The related notes travel on the one report rather than becoming reports
    /// of their own, so a consumer repairs a single thing instead of chasing
    /// each echo of it separately. A repair given here covers every one of
    /// them, for the same reason: one mistake, one edit to make.
    pub(crate) fn report_error_with_related(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        help: Option<String>,
        related: Vec<crate::error::diagnostic::RelatedNote>,
        repair: Option<RepairRequest>,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        if self.mark_first_report(&message, span) {
            let mut err = TypeError::coded(code, message, span, help);
            err.source_override = self.modules.current_source_override.clone();
            err.related = related;
            err.repair = repair;
            self.diagnostics.push_error(err);
        }
    }

    /// Report the type mismatch `message` at `value`, a `found` refused for a
    /// location of type `expected`. The help is the most specific one known:
    /// a struct held at a trait, a function value at other scalar widths, an
    /// array literal where a list or set belongs (`[1, 2, 3]` is always an
    /// array, and the collection it was meant to be is built from it), or
    /// else the conversion between the two types.
    pub(crate) fn report_mismatch_at(
        &mut self,
        message: String,
        value: &Expression,
        (expected, found): (&Type, &Type),
    ) {
        let specific = self
            .struct_held_at_a_trait_help(value, expected)
            .or_else(|| {
                self.lambda_rewritten_at_widths(value, expected, found)
                    .map(|signature| {
                        format!(
                            "a function value is called at the type it is stored at, and a scalar \
                         type agrees only with itself; write the function as `{signature}`"
                        )
                    })
            })
            .or_else(|| array_literal_for_a_collection_help(value, expected))
            .or_else(|| atomic_readback_help(found));
        // Only the conversion help names an edit determined by the two types.
        let (help, repair) = match specific {
            Some(help) => (help, None),
            None => (
                self.conversion_help(expected, found),
                self.cast_repair(expected, found, value),
            ),
        };
        self.push_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            message,
            value.span,
            TypeSides::of(expected, found),
            help,
            MismatchExtras {
                repair,
                ..MismatchExtras::default()
            },
        );
    }

    /// Why `value` cannot be stored where the trait `expected` is declared,
    /// when it is a struct: a struct holds data only and implements no trait,
    /// so only a class can be held at one.
    fn struct_held_at_a_trait_help(&self, value: &Expression, expected: &Type) -> Option<String> {
        let TypeKind::Custom(trait_name, _) = &expected.kind else {
            return None;
        };
        let definitions = &self.type_table.global_type_definitions;
        if !matches!(definitions.get(trait_name), Some(TypeDefinition::Trait(_))) {
            return None;
        }
        let Some(TypeKind::Custom(struct_name, _)) = self.get_type(value.id).map(|ty| &ty.kind)
        else {
            return None;
        };
        if !matches!(
            definitions.get(struct_name),
            Some(TypeDefinition::Struct(_))
        ) {
            return None;
        }
        Some(format!(
            "a struct holds data only and implements no trait; make '{struct_name}' a class \
             implementing '{trait_name}' to hold it as one"
        ))
    }

    /// The signature `value`, an anonymous function of type `found` refused
    /// for the function type `expected`, is accepted at, when the two differ
    /// only in the width of scalar parameters or result: the function's own
    /// parameter names at the expected types, as `fn(a int, b int) int`.
    ///
    /// The result compared is the one `found` carries, which is the one the
    /// body gives a function written without a return type.
    fn lambda_rewritten_at_widths(
        &self,
        value: &Expression,
        expected: &Type,
        found: &Type,
    ) -> Option<String> {
        let (
            ExpressionKind::Lambda(lambda),
            TypeKind::Function(wanted),
            TypeKind::Function(inferred),
        ) = (&value.node, &expected.kind, &found.kind)
        else {
            return None;
        };
        if lambda.params.len() != wanted.params.len() {
            return None;
        }
        let written = |ty: Option<&Expression>| match ty {
            Some(ty) => self.extract_type_from_expression(ty).ok(),
            None => Some(make_type(TypeKind::Void)),
        };
        let only_widths_differ = |own: Option<Type>, wanted: Option<Type>| match (own, wanted) {
            (Some(own), Some(wanted)) => {
                own.kind == wanted.kind
                    || (scalar_width(&own.kind).is_some()
                        && scalar_width(&wanted.kind).is_some()
                        && Self::is_float_kind(&own.kind) == Self::is_float_kind(&wanted.kind))
            }
            _ => false,
        };
        let parameters_agree = lambda
            .params
            .iter()
            .zip(&wanted.params)
            .all(|(own, wanted)| {
                only_widths_differ(written(Some(&own.typ)), written(Some(&wanted.typ)))
            });
        let result_agrees = only_widths_differ(
            written(inferred.return_type.as_deref()),
            written(wanted.return_type.as_deref()),
        );
        if !parameters_agree || !result_agrees {
            return None;
        }
        let written_text = |ty: &Expression| written(Some(ty)).map(|ty| spelled(&ty));
        let parameters: Vec<String> = lambda
            .params
            .iter()
            .zip(&wanted.params)
            .map(|(own, wanted)| Some(format!("{} {}", own.name, written_text(&wanted.typ)?)))
            .collect::<Option<_>>()?;
        let result = match wanted.return_type.as_deref() {
            Some(ty) => format!(" {}", written_text(ty)?),
            None => String::new(),
        };
        Some(format!("fn({}){result}", parameters.join(", ")))
    }

    /// Reports a type error with a help message, once per error in each file.
    pub(crate) fn report_error_with_help(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        help: String,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        if self.mark_first_report(&message, span) {
            let mut err = TypeError::coded(code, message, span, Some(help));
            err.source_override = self.modules.current_source_override.clone();
            self.diagnostics.push_error(err);
        }
    }

    /// Reports a type error with both help text and a repair suggestion.
    /// The help text is presented to the user, and the repair is returned as an
    /// auto-applicable fix. Both are preserved in the diagnostic output.
    pub(crate) fn report_error_with_help_and_repair(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        help: String,
        repair: RepairRequest,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        if self.mark_first_report(&message, span) {
            let mut err = TypeError::coded(code, message, span, Some(help));
            err.source_override = self.modules.current_source_override.clone();
            err.repair = Some(repair);
            self.diagnostics.push_error(err);
        }
    }

    /// Reports a type error whose help names a replacement, together with the
    /// edit that writes it where one could be determined.
    ///
    /// The help is the same sentence either way. Whether the edit travels with
    /// it is decided by the check that raised the diagnostic, which is the only
    /// place that knows whether the bytes it recorded are the ones the reader
    /// wrote.
    pub(crate) fn report_error_with_help_and_optional_repair(
        &mut self,
        code: DiagnosticCode,
        message: String,
        span: Span,
        help: String,
        repair: Option<RepairRequest>,
    ) {
        self.report_error_with_related(code, message, span, Some(help), Vec::new(), repair);
    }

    /// Reports an already-classified error, preserving its diagnostic code.
    /// Errors built from a [`TypeErrorKind`] must travel this path; the
    /// message-only reporters relabel everything as a generic type error.
    pub(crate) fn report_typed_error(&mut self, mut error: TypeError) {
        if self.suppress_diagnostics {
            return;
        }
        let properties = error.kind.properties();
        let message = properties.message.unwrap_or_default();
        if self.mark_first_report(&message, error.span) {
            error.source_override = self.modules.current_source_override.clone();
            self.diagnostics.push_error(error);
        }
    }

    /// Reports a type warning with an error code, title, message, and help text.
    /// Records a warning under `code`. Typed for the same reason errors are:
    /// a mistyped code string would otherwise ship silently.
    pub(crate) fn report_warning(
        &mut self,
        code: DiagnosticCode,
        title: String,
        message: String,
        span: Span,
        help: Option<String>,
    ) {
        self.report_warning_with_repair(code, title, message, span, help, None);
    }

    /// Records a warning together with the edit its help describes, where the
    /// check that raised it could determine one.
    ///
    /// A warning whose help names the exact token to write instead has already
    /// decided the edit, so it travels with one rather than leaving every
    /// consumer to re-type it. The same warning about a node the compiler
    /// synthesized has no bytes to edit and carries the sentence alone.
    pub(crate) fn report_warning_with_repair(
        &mut self,
        code: DiagnosticCode,
        title: String,
        message: String,
        span: Span,
        help: Option<String>,
        repair: Option<RepairRequest>,
    ) {
        if self.suppress_diagnostics {
            return;
        }
        use crate::error::diagnostic::{Diagnostic, Severity};
        self.diagnostics.push_warning(Diagnostic {
            severity: Severity::Warning,
            code: Some(code.as_str()),
            title,
            message,
            span: Some(span),
            help,
            notes: Vec::new(),
            source_override: self.modules.current_source_override.clone(),
            expected: None,
            actual: None,
            repair,
        });
    }

    /// Checks whether a field type contains the struct `target_name` directly
    /// (without going through an optional/pointer indirection), which would
    /// make the type infinitely sized.
    pub(crate) fn is_infinite_recursive_type(&self, target_name: &str, ty: &TypeKind) -> bool {
        let mut visited = std::collections::HashSet::new();
        self.contains_type_directly(target_name, ty, &mut visited)
    }

    fn contains_type_directly<'a>(
        &'a self,
        target_name: &str,
        ty: &'a TypeKind,
        visited: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        match ty {
            TypeKind::Custom(name, _) if name == target_name => true,
            TypeKind::Custom(name, _) => {
                if !visited.insert(name.as_str()) {
                    return false; // Already checked, avoid infinite loop
                }
                // Check if this custom type transitively contains target_name
                if let Some(TypeDefinition::Struct(def)) =
                    self.type_table.global_type_definitions.get(name)
                {
                    def.fields.iter().any(|(_, field_ty, _)| {
                        self.contains_type_directly(target_name, &field_ty.kind, visited)
                    })
                } else {
                    false
                }
            }
            // Tuple fields are inline, so check them
            TypeKind::Tuple(elements) => elements.iter().any(|expr| {
                if let TypeArgKind::Type(t, _) = &expr.node {
                    self.contains_type_directly(target_name, &t.kind, visited)
                } else {
                    false
                }
            }),
            // Optional, List, Array, Set, Map use pointer indirection — safe
            TypeKind::Option(_)
            | TypeKind::List(_)
            | TypeKind::Array(_, _)
            | TypeKind::Set(_)
            | TypeKind::Map(_, _) => false,
            _ => false,
        }
    }
}

/// What a collection matches a value by `==` as.
#[derive(Clone, Copy)]
pub(crate) enum MatchedBy {
    /// An element of a Set.
    SetElement,
    /// A key of a Map.
    MapKey,
}

impl MatchedBy {
    /// The collection that matches its members this way.
    pub(crate) fn collection(&self) -> &'static str {
        match self {
            Self::SetElement => "a Set",
            Self::MapKey => "a Map",
        }
    }

    /// An empty collection of this kind, as source writes one.
    pub(crate) fn empty_example(&self) -> &'static str {
        match self {
            Self::SetElement => "Set<int>()",
            Self::MapKey => "Map<String, int>()",
        }
    }
}

/// The help for an atomic buffer stored where a buffer of plain integers is
/// declared: the readback keeps the atomic type, and its elements already
/// read as the integers it holds.
fn atomic_readback_help(found: &Type) -> Option<String> {
    let element = crate::ast::types::atomic_buffer_element(&found.kind)?;
    Some(format!(
        "an atomic buffer reads back as `{}`, whose elements read as `{}`: drop the declared \
         type (`let host = buffer`) and index the result",
        crate::type_checker::diagnostics::spelled(found),
        crate::type_checker::diagnostics::spelled(&crate::ast::factory::make_type(element.clone()))
    ))
}

/// The help for an array literal stored where a list or set is expected:
/// `[1, 2, 3]` is always an array, and the collection is built from it.
fn array_literal_for_a_collection_help(value: &Expression, expected: &Type) -> Option<String> {
    if !matches!(value.node, ExpressionKind::Array(..)) {
        return None;
    }
    let TypeKind::Custom(collection, _) = &expected.kind else {
        return None;
    };
    matches!(
        BuiltinCollectionKind::from_name(collection),
        Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Set)
    )
    .then(|| {
        format!(
            "`[...]` is an array literal; build the {collection} from it with `{collection}([...])`"
        )
    })
}

/// `l op r` for an integer arithmetic `op` (`+`, `-`, `*`, `/`, `%`), computed
/// on the mathematical values. `None` when the result leaves `i128`, the
/// divisor is zero, or `op` is not arithmetic.
pub(crate) fn checked_integer_arithmetic(op: BinaryOp, l: i128, r: i128) -> Option<i128> {
    match op {
        BinaryOp::Add => l.checked_add(r),
        BinaryOp::Sub => l.checked_sub(r),
        BinaryOp::Mul => l.checked_mul(r),
        BinaryOp::Div => l.checked_div(r),
        BinaryOp::Mod => l.checked_rem(r),
        BinaryOp::BitwiseOr
        | BinaryOp::BitwiseAnd
        | BinaryOp::BitwiseXor
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::LessThan
        | BinaryOp::LessThanEqual
        | BinaryOp::GreaterThan
        | BinaryOp::GreaterThanEqual
        | BinaryOp::Not
        | BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::Range
        | BinaryOp::In
        | BinaryOp::NullCoalesce => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::factory::make_type;
    use crate::ast::type_arguments::{type_argument, value_argument, TypeArgument};
    use crate::ast::types::{Type, TypeKind};
    use crate::type_checker::loop_places::tests::checked;

    /// The classes `class` at `args` extends in `source`, each rendered.
    fn rendered_bases(source: &str, class: &str, args: Option<Vec<TypeArgument>>) -> Vec<String> {
        let result = checked(source);
        let ty = make_type(TypeKind::Custom(class.to_string(), args));
        (result.type_checker.base_classes_of(&ty).iter())
            .map(ToString::to_string)
            .collect()
    }

    const HOLDER: &str = "class Holder<T>\n    var value T\n\n";

    #[test]
    fn a_base_reached_at_a_value_parameter_is_read_at_the_value() {
        let source = format!("{HOLDER}class Small<Size> extends Holder<Array<int, Size>>\n");
        let bases = rendered_bases(&source, "Small", Some(vec![value_argument(3)]));
        assert_eq!(bases, vec!["Holder<Array(int, 3)>"]);
    }

    #[test]
    fn a_base_reached_at_a_list_of_a_parameter_is_read_at_the_list() {
        let source = format!("{HOLDER}class Small<T> extends Holder<[T]>\n");
        let int = make_type(TypeKind::Int);
        let bases = rendered_bases(&source, "Small", Some(vec![type_argument(int)]));
        assert_eq!(bases, vec!["Holder<List(int)>"]);
    }

    #[test]
    fn a_base_a_clause_leaves_unpinned_is_passed_over_for_the_bases_above_it() {
        let source = "class Root\n    var id int\n\n\
                      class Base<T> extends Root\n    var value T\n\n\
                      class Kid<T, U> extends Base<U>\n";
        let int = make_type(TypeKind::Int);
        let bases = rendered_bases(source, "Kid", Some(vec![type_argument(int)]));
        assert_eq!(bases, vec!["Root"]);
    }

    #[test]
    fn a_class_named_without_arguments_reads_its_bases_at_its_own_parameters() {
        let source = "class Base<A, B>\n    var a A\n    var b B\n\n\
                      class Kid<U> extends Base<int, U>\n";
        assert_eq!(rendered_bases(source, "Kid", None), vec!["Base<int, U>"]);
    }

    /// Rendering spells a value name and a type parameter alike, so the base
    /// is compared with the clause as the class writes it.
    #[test]
    fn a_class_named_without_arguments_reads_its_value_parameter_as_the_clause_writes_it() {
        let source = format!("{HOLDER}class Small<Size> extends Holder<Array<int, Size>>\n");
        let result = checked(&source);
        let small = make_type(TypeKind::Custom("Small".to_string(), None));
        let bases = result.type_checker.base_classes_of(&small);
        let definitions = &result.type_checker.type_table.global_type_definitions;
        let Some(crate::type_checker::context::TypeDefinition::Class(small_def)) =
            definitions.get("Small")
        else {
            panic!("`Small` is declared as a class");
        };
        let written = small_def.base_class_args.clone().unwrap_or_default();
        let holder = TypeKind::Custom(
            "Holder".to_string(),
            Some(written.into_iter().map(type_argument).collect()),
        );
        let kinds: Vec<_> = bases.into_iter().map(|base| base.kind).collect();
        assert_eq!(kinds, vec![holder]);
    }

    const OP: &str = "trait Op<V>\n    fn run(a V) V\n        return a\n\n";

    /// The argument `class` at `args` reaches the trait `Op` at in `source`,
    /// rendered.
    fn rendered_op_argument(source: &str, class: &str, args: &[Type]) -> Option<String> {
        let result = checked(source);
        let argument = (result.type_checker).trait_argument_of_instantiation(class, args, "Op");
        argument.map(|argument| argument.to_string())
    }

    fn three() -> Type {
        crate::type_checker::generics::value_generic_marker_type(value_argument(3))
    }

    #[test]
    fn a_trait_argument_reached_through_a_base_is_read_at_the_child_arguments() {
        let source = format!(
            "{OP}class Base<T> implements Op<[T]>\n    var v T\n\n\
             class Kid<U> extends Base<U>\n"
        );
        let int = make_type(TypeKind::Int);
        assert_eq!(
            rendered_op_argument(&source, "Kid", &[int]),
            Some("List(int)".to_string())
        );
    }

    #[test]
    fn a_trait_argument_reached_through_a_value_parameter_is_read_at_the_value() {
        let source = format!(
            "{OP}class Base<T> implements Op<T>\n    var v T\n\n\
             class Large<Size> extends Base<Array<int, Size>>\n"
        );
        assert_eq!(
            rendered_op_argument(&source, "Large", &[three()]),
            Some("Array(int, 3)".to_string())
        );
    }

    #[test]
    fn a_trait_argument_asked_without_arguments_is_read_at_the_class_parameters() {
        let source = format!(
            "{OP}class Base<T> implements Op<[T]>\n    var v T\n\n\
             class Kid<U> extends Base<U>\n"
        );
        assert_eq!(
            rendered_op_argument(&source, "Kid", &[]),
            Some("List(U)".to_string())
        );
    }

    #[test]
    fn a_trait_argument_reached_through_a_parent_trait_is_read_at_the_arguments() {
        let source = format!(
            "{OP}trait Big<W> extends Op<[W]>\n    fn more(a W) W\n        return a\n\n\
             class Bag<T> implements Big<T?>\n    var v T\n"
        );
        let int = make_type(TypeKind::Int);
        assert_eq!(
            rendered_op_argument(&source, "Bag", &[int]),
            Some("List(int?)".to_string())
        );
        let source = format!(
            "{OP}trait Big<W> extends Op<W>\n    fn more(a W) W\n        return a\n\n\
             class Buf<Size> implements Big<Array<int, Size>>\n    var v int\n"
        );
        assert_eq!(
            rendered_op_argument(&source, "Buf", &[three()]),
            Some("Array(int, 3)".to_string())
        );
    }

    #[test]
    fn a_subclass_at_a_value_argument_iterates_at_the_value_its_extends_clause_pins() {
        let source = "use system.ops\nuse system.collections.list\n\n\
                      class Seq<T> implements Indexed<T>\n    var items [T]\n\n    \
                      fn length() int\n        return self.items.length()\n\n    \
                      fn element_at(index int) T\n        return self.items[index]\n\n\
                      class Rows<Size> extends Seq<Array<int, Size>>\n";
        let result = checked(source);
        let rows = make_type(TypeKind::Custom(
            "Rows".to_string(),
            Some(vec![value_argument(2)]),
        ));
        let element = result.type_checker.iterable_element_type(&rows);
        assert_eq!(
            element.map(|element| element.to_string()),
            Some("Array(int, 2)".to_string())
        );
    }

    #[test]
    fn a_class_reaching_no_such_trait_has_no_trait_argument() {
        let source = format!("{OP}class Base<T>\n    var v T\n\nclass Kid<U> extends Base<U>\n");
        let int = make_type(TypeKind::Int);
        assert_eq!(rendered_op_argument(&source, "Kid", &[int]), None);
    }
}
