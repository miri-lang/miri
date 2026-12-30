// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Buffers of structs: which structs a `gpu let`/`gpu var` array holds, and
//! the refusal of every other struct where the buffer is declared.
//!
//! A buffer holds a struct as its bytes: the upload and the readback copy the
//! host's elements unconverted, and a kernel reads each field at its offset
//! ([`buffer_element_layout`]). That needs every field to be a number the
//! host stores at the 32-bit width the device reads it at, a vector of one, a
//! `bool`, an enum without payloads, or such a struct, and the host to hold
//! the struct inline at the buffer's stride. A struct with any other field is
//! accelerable, and so gpu-resident, but no buffer element: an `int` the host
//! keeps in 64 bits would reach the kernel as two halves.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::gpu_buffer_layout::{
    buffer_element_layout, unbuffered_struct_field, UnbufferedField,
};
use crate::ast::gpu_wire::{DeclaredShape, DeclaredTypes};
use crate::ast::statement::BindingResidency;
use crate::ast::types::{is_unresolved, vec_dim, Type, TypeKind, AUTO_COPY_MAX_SIZE};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::{spelled, spelled_kind};
use crate::type_checker::utils::{captured_buffer_element, is_gpu_buffer_element};
use crate::type_checker::value_class::{held_value_layout, LayoutScope};
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Whether a storage buffer holds elements of `kind`: a number or vector
    /// [`is_gpu_buffer_element`] admits, or a struct the host lays out as the
    /// buffer does ([`Self::is_buffer_struct`]).
    pub(crate) fn is_buffer_element(&self, kind: &TypeKind) -> bool {
        is_gpu_buffer_element(kind) || self.is_buffer_struct(kind)
    }

    /// Whether `kind` is a struct a storage buffer holds as its bytes: every
    /// field has a std430 lane, and the host holds the struct inline at the
    /// stride the buffer spaces it by.
    fn is_buffer_struct(&self, kind: &TypeKind) -> bool {
        let definitions = self.type_definitions();
        let Some(device) = buffer_element_layout(kind, definitions) else {
            return false;
        };
        held_value_layout(kind, LayoutScope::program(definitions))
            .is_some_and(|host| host.stride() == device.stride())
    }

    /// Whether `collection` is a buffer of structs a buffer holds as their
    /// bytes ([`Self::is_buffer_struct`]): gpu-resident, as its numbers are,
    /// though a `bool` or an enum it holds is no gpu-resident value alone.
    pub(crate) fn holds_buffer_structs(&self, collection: &Type) -> bool {
        captured_buffer_element(&collection.kind)
            .is_some_and(|element| self.is_buffer_struct(&element.kind))
    }

    /// Whether `kind` is a struct the declaration of a buffer judges, holding
    /// it or refusing it there ([`Self::refuse_unbuffered_struct`]), so a
    /// kernel capturing the buffer has nothing more to say about it.
    pub(crate) fn is_judged_buffer_struct(&self, kind: &TypeKind) -> bool {
        let definitions = self.type_definitions();
        buffer_element_layout(kind, definitions).is_some()
            || unbuffered_struct_field(kind, definitions).is_some()
    }

    /// Whether `receiver`, of type `kind`, is an element of a gpu-resident
    /// buffer, `name[index]`, whose struct the buffer's declaration judges
    /// ([`Self::is_judged_buffer_struct`]): a read of it inside a kernel has
    /// nothing to add to what the declaration said.
    pub(crate) fn is_declared_buffer_element(
        &self,
        receiver: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> bool {
        let ExpressionKind::Index(buffer, _) = &receiver.node else {
            return false;
        };
        let ExpressionKind::Identifier(name, _) = &buffer.node else {
            return false;
        };
        context
            .resolve_info(name)
            .is_some_and(|info| info.residency == BindingResidency::Gpu)
            && self.is_judged_buffer_struct(kind)
    }

    /// Refuses the gpu-resident `collection`, declared at `span`, when its
    /// element is a struct no buffer holds: one with a field whose host bytes
    /// are not the device's, or one too large for the host to hold inline.
    /// Answers whether it refused it.
    pub(crate) fn refuse_unbuffered_struct(&mut self, collection: &Type, span: Span) -> bool {
        let Some(element) = captured_buffer_element(&collection.kind) else {
            return false;
        };
        if self.is_buffer_element(&element.kind) {
            return false;
        }
        let definitions = self.type_definitions();
        if let Some(field) = unbuffered_struct_field(&element.kind, definitions) {
            // A field whose type did not resolve was refused where the struct
            // declares it; the buffer adds no second report for the same cause.
            if is_unresolved(field.kind) {
                return true;
            }
            let (message, help) = unbuffered_field_refusal(&element, &field);
            self.report_error_with_help(
                DiagnosticCode::TarGpuTypeNotAccelerable,
                message,
                span,
                help,
            );
        } else if let Some(field) =
            referenced_enum_field(&element.kind, LayoutScope::program(definitions), "")
        {
            let (message, help) = referenced_enum_refusal(&element, &field);
            self.report_error_with_help(
                DiagnosticCode::TarGpuTypeNotAccelerable,
                message,
                span,
                help,
            );
        } else if buffer_element_layout(&element.kind, definitions).is_some() {
            self.report_error_with_help(
                DiagnosticCode::TarGpuTypeNotAccelerable,
                format!(
                    "'{}' spans more than {AUTO_COPY_MAX_SIZE} bytes, so the host holds it behind \
                     a reference and a gpu buffer cannot hold it as its bytes.",
                    spelled(&element)
                ),
                span,
                "Split the struct into smaller structs, each in a buffer of its own indexed \
                 like the others."
                    .to_string(),
            );
        } else {
            return false;
        }
        true
    }
}

/// The first field of the struct `kind`, reached through any struct it holds
/// and named by `prefix` and the fields reaching it, whose type is an enum
/// without payloads the host holds by reference, not as its tag: one with a
/// `drop` hook, or with an equality of its own.
fn referenced_enum_field<'d>(
    kind: &'d TypeKind,
    scope: LayoutScope<'d>,
    prefix: &str,
) -> Option<UnbufferedField<'d>> {
    let TypeKind::Custom(name, None) = kind else {
        return None;
    };
    let DeclaredShape::Struct(fields) = scope.definitions.declared_shape(name) else {
        return None;
    };
    fields.into_iter().find_map(|(field, field_kind)| {
        let path = if prefix.is_empty() {
            field.to_string()
        } else {
            format!("{prefix}.{field}")
        };
        let is_referenced_enum = matches!(field_kind, TypeKind::Custom(enum_name, None)
            if scope.definitions.declared_shape(enum_name) == DeclaredShape::FieldlessEnum)
            && held_value_layout(field_kind, scope).is_none();
        if is_referenced_enum {
            return Some(UnbufferedField {
                path,
                kind: field_kind,
            });
        }
        referenced_enum_field(field_kind, scope, &path)
    })
}

/// The message and the repair refusing a buffer of `element`, a struct whose
/// enum `field` the host holds by reference.
fn referenced_enum_refusal(element: &Type, field: &UnbufferedField<'_>) -> (String, String) {
    let message = format!(
        "'{}' is a struct whose field '{}' has type '{}', which a gpu buffer cannot hold: the \
         enum has a drop hook or an equality of its own, so the host holds it by reference, \
         and a buffer holds a struct as its bytes.",
        spelled(element),
        field.path,
        spelled_kind(field.kind)
    );
    let name = field.path.rsplit('.').next().unwrap_or(&field.path);
    let help = format!(
        "Keep '{name}' in a host collection beside the buffer, indexed like it, or declare \
         '{}' without a drop hook and without its own equality.",
        spelled_kind(field.kind)
    );
    (message, help)
}

/// The message and the repair refusing a buffer of `element`, a struct whose
/// `field` no buffer holds.
fn unbuffered_field_refusal(element: &Type, field: &UnbufferedField<'_>) -> (String, String) {
    let message = format!(
        "'{}' is a struct whose field '{}' has type '{}', which a gpu buffer cannot hold: a \
         buffer holds a struct as its bytes, so every field must be an i32, u32 or f32, a \
         vector of one, a bool, an enum without payloads, or a struct of those.",
        spelled(element),
        field.path,
        spelled_kind(field.kind)
    );
    let name = field.path.rsplit('.').next().unwrap_or(&field.path);
    let help = match lane_type(field.kind) {
        Some(lane) => {
            format!("Declare the field as '{name} {lane}', the 32-bit type the device reads it at.")
        }
        None => format!(
            "Keep '{name}' in a host collection beside the buffer, indexed like it, and leave \
             the struct its 32-bit numbers."
        ),
    };
    (message, help)
}

/// The type a field of type `kind` is declared at to hold its numbers in a
/// buffer: the 32-bit integer of its signedness, `f32` for a float, and the
/// same vector of such a component. `None` for a type that holds no number,
/// and for a `bool`, which a buffer holds as it is.
fn lane_type(kind: &TypeKind) -> Option<String> {
    let lane = match kind {
        TypeKind::Int | TypeKind::I8 | TypeKind::I16 | TypeKind::I32 | TypeKind::I64 => "i32",
        TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64 => "u32",
        TypeKind::Float | TypeKind::F16 | TypeKind::F32 | TypeKind::F64 => "f32",
        TypeKind::Custom(name, Some(args)) => {
            let dim = vec_dim(name)?;
            let component = crate::ast::type_arguments::argument_type_at(args, 0)?;
            return Some(format!("Vec{dim}<{}>", lane_type(&component.kind)?));
        }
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
        | TypeKind::Custom(_, None)
        | TypeKind::Meta(_)
        | TypeKind::Option(_)
        | TypeKind::Linear(_) => return None,
    };
    Some(lane.to_string())
}
