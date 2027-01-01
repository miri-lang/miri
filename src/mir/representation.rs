// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a value of a type is represented at the top level, as far as a
//! compiled body can tell: a word of some width and register class, counted or
//! not; a value held as its bytes; or an optional of some layers. Each type
//! written inside it is a representation of its own, compared on its own.
//!
//! A body shared by every instantiation of a generic type reads each type
//! parameter as one uncounted word. Comparing the representation of every
//! type the body handles at an instantiation's arguments with its
//! representation at that fallback is what decides whether the instantiation
//! may share the body: two types alike here are compiled alike.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::type_arguments::argument_type;
use crate::ast::types::{Type, TypeKind};
use crate::mir::option_layout::{LayerRepr, OptionalLayers};
use crate::type_checker::element_layout::{element_layout, ElementLayout};
use crate::type_checker::value_class::{
    held_value_layout, holding, value_class, LayoutScope, ScalarKind, ValueClass, ValueLayout,
    WORD_BYTES,
};

/// How a value of one type is represented at the top level: how it is held,
/// and how a collection lays it out as an element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Representation {
    held: Held,
    element: ElementLayout,
}

/// How a value is held, at the top level.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Held {
    /// One word: its width in bytes, whether it is a float, whether it counts.
    Word {
        bytes: u32,
        is_float: bool,
        is_counted: bool,
    },
    /// A value held as its bytes.
    Bytes(ValueLayout),
    /// An optional, layer by layer, outermost first.
    Optional(Vec<LayerRepr>),
    /// No value at all: `void`. A call answering with one returns nothing,
    /// so a body reading a parameter as a word cannot stand in for it.
    Nothing,
}

impl Representation {
    /// The representation of a value of `kind`, read against `scope`.
    pub fn of(kind: &TypeKind, scope: LayoutScope<'_>) -> Self {
        Self {
            held: held(kind, scope),
            element: element_layout(kind, scope),
        }
    }

    /// Whether an `out` argument of this representation may be handed as the
    /// address of the place holding it, so the callee writes that place in
    /// place: a counted word, a value held as its bytes, or an optional, each
    /// of which the place holds at the width the callee reads. A word nothing
    /// counts may sit in a slot narrower than the word a shared generic body
    /// reads it as, so it is copied into a slot of its own and back instead.
    pub fn is_passed_out_by_address(&self) -> bool {
        match &self.held {
            Held::Word { is_counted, .. } => *is_counted,
            Held::Bytes(_) | Held::Optional(_) => true,
            Held::Nothing => false,
        }
    }

    /// This representation with reference counting left out: what a body
    /// that only hands values on to the runtime sees. A boxed optional is then
    /// one word like any other pointer.
    pub fn without_counting(self) -> Self {
        let held = match self.held {
            Held::Word {
                bytes, is_float, ..
            } => Held::Word {
                bytes,
                is_float,
                is_counted: false,
            },
            Held::Optional(layers) if !layers.contains(&LayerRepr::Inline) => Held::Word {
                bytes: WORD_BYTES,
                is_float: false,
                is_counted: false,
            },
            other @ (Held::Optional(_) | Held::Bytes(_) | Held::Nothing) => other,
        };
        Self {
            held,
            element: self.element,
        }
    }
}

/// How a call hands the slot an `out` argument names to its callee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutHandover {
    /// The place itself, which a backend passes by the slot's address: the
    /// callee writes the slot in place.
    ByAddress,
    /// A temp the slot's value is copied into before the call, the temp
    /// handed over and copied back into the slot as the first statement
    /// after the call.
    CopiedIn,
}

/// How a call in a body hands over an `out` argument of `representation`:
/// the one answer every stage reads. A host body hands it by address where
/// the layout allows ([`Representation::is_passed_out_by_address`]). Device
/// code (`body_is_gpu`) always copies it in: a WGSL pointer parameter
/// reaches only a whole function variable, never storage or a sub-object,
/// and device code holds no counts a copy would have to keep.
pub fn out_handover(representation: &Representation, body_is_gpu: bool) -> OutHandover {
    if !body_is_gpu && representation.is_passed_out_by_address() {
        OutHandover::ByAddress
    } else {
        OutHandover::CopiedIn
    }
}

/// How a value of `kind` is held at the top level.
fn held(kind: &TypeKind, scope: LayoutScope<'_>) -> Held {
    if *kind == TypeKind::Void {
        return Held::Nothing;
    }
    let layers = OptionalLayers::of(kind, scope);
    if layers.is_optional() {
        return Held::Optional(layers.reprs());
    }
    if let Some(layout) = held_value_layout(kind, scope) {
        return Held::Bytes(layout);
    }
    let (bytes, is_float) = match value_class(kind, scope) {
        ValueClass::Scalar(scalar) => (scalar.size(), matches!(scalar, ScalarKind::Float(_))),
        ValueClass::Bitwise(_)
        | ValueClass::Inline(_)
        | ValueClass::Word(_)
        | ValueClass::Managed => (WORD_BYTES, false),
    };
    Held::Word {
        bytes,
        is_float,
        is_counted: holding(kind, scope).is_block(),
    }
}

/// The types `kind` is written with: a tuple's elements, a type's arguments,
/// a collection's element, key and value, an optional's payload, a function
/// type's parameters and result.
pub fn written_type_arguments(kind: &TypeKind) -> Box<dyn Iterator<Item = &Type> + '_> {
    match kind {
        TypeKind::Tuple(elements) | TypeKind::Custom(_, Some(elements)) => {
            Box::new(elements.iter().filter_map(argument_type))
        }
        TypeKind::List(element) | TypeKind::Set(element) | TypeKind::Array(element, _) => {
            Box::new(argument_type(element).into_iter())
        }
        TypeKind::Map(key, value) => {
            Box::new(argument_type(key).into_iter().chain(argument_type(value)))
        }
        TypeKind::Option(payload) => Box::new(std::iter::once(payload.as_ref())),
        TypeKind::Function(function) => Box::new(
            function
                .params
                .iter()
                .filter_map(|param| written_type(&param.typ))
                .chain(function.return_type.as_deref().and_then(written_type)),
        ),
        TypeKind::Custom(_, None)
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
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Generic(_, _)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_) => Box::new(std::iter::empty()),
    }
}

/// The type a closure type's parameter or return is written as, or `None`
/// for any other expression.
fn written_type(expr: &Expression) -> Option<&Type> {
    let ExpressionKind::Type(ty, _) = &expr.node else {
        return None;
    };
    Some(ty.as_ref())
}
