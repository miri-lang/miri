// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The refusal of an atomic operation whose buffer cannot hold atomics.
//!
//! GPU atomics hold 32-bit integers only, so the buffer an atomic builtin acts
//! on must be `[Atomic<i32>; N]` or `[Atomic<u32>; N]`. The type checker
//! refuses any other buffer type it can see; lowering refuses the ones only an
//! instantiation reveals. Both say it in the words built here, every type
//! spelled as a program writes it.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::type_arguments::{TypeArgKind, TypeArgument};
use crate::ast::types::{array_element_and_size, Type, TypeKind, ATOMIC_TYPE_NAME};
use crate::error::syntax::Span;
use crate::type_checker::diagnostics::{spelled, spelled_kind};

/// What an atomic call on the wrong buffer is told.
pub(crate) struct AtomicBufferMismatch {
    pub message: String,
    pub help: String,
    /// The buffer type the operation needs, as source spells it.
    pub expected: String,
    /// The buffer type it was given, as source spells it.
    pub found: String,
}

/// The refusal of `builtin` acting on `buffer`, an argument of type `ty`.
pub(crate) fn atomic_buffer_mismatch(
    builtin: &str,
    buffer: &Expression,
    ty: &Type,
) -> AtomicBufferMismatch {
    let found = spelled(ty);
    let named = buffer_name(buffer);
    let subject = named
        .map(|name| format!("`{name}`"))
        .unwrap_or_else(|| "the buffer".to_string());
    let message = format!(
        "`{builtin}` needs a buffer of `[Atomic<i32>; N]` or `[Atomic<u32>; N]`, but {subject} \
         is `{found}`"
    );
    let help = match (named, atomic_replacement(ty)) {
        (Some(name), Some(replacement)) => {
            format!("declare `{name}` as `{replacement}` (atomics hold 32-bit integers only)")
        }
        (None, Some(replacement)) => {
            format!("pass a buffer declared as `{replacement}` (atomics hold 32-bit integers only)")
        }
        (_, None) => "pass a buffer declared with `gpu var buf = Array<Atomic<i32>, N>()` \
             (atomics hold 32-bit integers only)"
            .to_string(),
    };
    AtomicBufferMismatch {
        message,
        help,
        expected: "[Atomic<i32>; N] or [Atomic<u32>; N]".to_string(),
        found,
    }
}

/// The name a buffer argument is bound to, when it is a plain name.
fn buffer_name(buffer: &Expression) -> Option<&str> {
    match &buffer.node {
        ExpressionKind::Identifier(name, _) => Some(name),
        _ => None,
    }
}

/// The atomic buffer type that keeps an array's size: its element becomes
/// `Atomic<u32>` when it was `u32`, and `Atomic<i32>` otherwise.
fn atomic_replacement(ty: &Type) -> Option<String> {
    let (element, size) = array_element_and_size(&ty.kind)?;
    let unsigned = matches!(
        &element.node,
        TypeArgKind::Type(element, _) if matches!(element.kind, TypeKind::U32)
    );
    let integer = if unsigned {
        TypeKind::U32
    } else {
        TypeKind::I32
    };
    Some(atomic_buffer_type(integer, size.clone()))
}

/// The buffer of atomics holding `integer` sized by `size`, as a program
/// writes it.
fn atomic_buffer_type(integer: TypeKind, size: TypeArgument) -> String {
    let atomic = TypeKind::Custom(
        ATOMIC_TYPE_NAME.to_string(),
        Some(vec![type_argument(integer)]),
    );
    spelled_kind(&TypeKind::Array(
        Box::new(type_argument(atomic)),
        Box::new(size),
    ))
}

/// A type argument naming `kind`, written nowhere in the source.
fn type_argument(kind: TypeKind) -> TypeArgument {
    TypeArgument {
        id: 0,
        node: TypeArgKind::Type(Box::new(Type::new(kind, Span::default())), false),
        span: Span::default(),
    }
}
