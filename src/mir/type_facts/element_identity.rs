// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a container recognises two of its elements as the same one, and which
//! element types answer a container's questions through their own methods.
//!
//! The runtime sees an element only as the bytes of its slot. A set matching
//! its elements, or a map its keys, must apply the rule `==` applies to them:
//! a string by its content, a float by the number it holds, a struct, tuple,
//! enum or class through the equality synthesized from its `==`, an optional
//! held as its bytes field by field, a built-in collection through its own
//! `equals`. An [`ElementIdentity`] names that rule for one element type,
//! read by the type the element is, so a backend registers it and decides
//! nothing.

use super::{TypeFacts, ValueLayout};
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind, STRING_TYPE_NAME};
use crate::mir::dispatch::ELEMENT_METHOD_NAMES;
use crate::mir::option_layout::LayoutScope;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::copy_judgement::ElementCopy;
use crate::type_checker::thunk_methods::{thunk_body, ThunkQuestion};
use std::collections::{HashMap, HashSet};

/// A question a container asks two of its elements, answered by a method the
/// element type declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementQuestion {
    /// Which of the two sorts first: the type's `compare`, a negative, zero or
    /// positive pointer-sized integer.
    Compare,
    /// Whether the two are the same element: the type's own `equals`, a boolean.
    Equals,
}

impl ElementQuestion {
    /// Every question, in the order their thunks are emitted — the order of
    /// [`ELEMENT_METHOD_NAMES`].
    pub const ALL: [ElementQuestion; 2] = [ElementQuestion::Compare, ElementQuestion::Equals];

    /// The kind of thunk a container calls to ask this question.
    pub fn thunk_kind(self) -> ThunkKind {
        match self {
            ElementQuestion::Compare => ThunkKind::Compare,
            ElementQuestion::Equals => ThunkKind::Equals,
        }
    }

    /// The question a thunk asks, as the ownership verdict names it.
    pub fn thunk_question(self) -> ThunkQuestion {
        match self {
            ElementQuestion::Compare => ThunkQuestion::Compare,
            ElementQuestion::Equals => ThunkQuestion::Equals,
        }
    }

    /// The method this question calls, as [`ELEMENT_METHOD_NAMES`] spells it.
    pub fn method_name(self) -> &'static str {
        let [ordering, equals] = ELEMENT_METHOD_NAMES;
        match self {
            ElementQuestion::Compare => ordering,
            ElementQuestion::Equals => equals,
        }
    }
}

/// The width of a float element matched by the number it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatWidth {
    F16,
    F32,
    F64,
}

/// The rule by which a set recognises two of its elements, or a map two of
/// its keys, as the same one.
#[derive(Clone, Debug, PartialEq)]
pub enum ElementIdentity {
    /// Nothing is registered: the element type names nothing concrete, or
    /// nothing `==` compares, or it is a tuple held as bytes that are its
    /// value, which every container starts out matching by.
    Unregistered,
    /// The bytes of the value are the value.
    Bytes,
    /// The value points at a string, matched by its content.
    StringContent,
    /// The value is a float of this width, matched by the number it holds, so
    /// `-0.0` and `0.0` are one element and every NaN is one element.
    Float(FloatWidth),
    /// The value is an optional held as bytes none of which is a reference,
    /// and its bytes are not its value: it is matched field by field, through the structural `equals`
    /// and `hash` thunks named here, which the backend emits from `layout`.
    FieldWise {
        thunks: Box<EqualityThunks>,
        layout: Box<ValueLayout>,
    },
    /// The value is matched through the thunks named here.
    Equals(Box<EqualityThunks>),
}

/// The thunks a set matches its elements, or a map its keys, through.
#[derive(Clone, Debug, PartialEq)]
pub struct EqualityThunks {
    /// The `equals` thunk two elements are compared through.
    pub equals: Symbol,
    /// The `hash` thunk consistent with `equals`, when there is one.
    pub hash: Option<Symbol>,
}

impl TypeFacts {
    /// How a set matches two elements, or a map two keys, of `kind`, in code
    /// leaving the parameters `open` unbound: the rule `==` applies to them.
    pub fn element_identity(&self, kind: &TypeKind, open: &HashSet<String>) -> ElementIdentity {
        let scope = self.layout_scope().opening(open);
        if let Some((thunks, layout)) = field_wise_thunks(kind, scope) {
            return ElementIdentity::FieldWise {
                thunks: Box::new(thunks),
                layout: Box::new(layout),
            };
        }
        let equals = crate::mir::dispatch::synthesized_equality_symbol(kind, self.definitions())
            .or_else(|| self.element_method_thunk(ElementQuestion::Equals, kind));
        if let Some(equals) = equals {
            let hash = crate::mir::dispatch::element_hash_symbol(kind, self.definitions());
            return ElementIdentity::Equals(Box::new(EqualityThunks { equals, hash }));
        }
        if let Some(width) = float_width(kind) {
            ElementIdentity::Float(width)
        } else if *kind == TypeKind::String {
            ElementIdentity::StringContent
        } else if is_matched_by_bytes(kind) {
            ElementIdentity::Bytes
        } else {
            ElementIdentity::Unregistered
        }
    }

    /// The thunk through which a container asks `question` of two elements of
    /// `kind`, or `None` when the element type does not answer it itself.
    ///
    /// A string, and a class, are ordered through their own `compare`; a
    /// built-in collection matches through its own `equals`. A
    /// recorded instantiation of a generic class is asked through the thunk of
    /// that instantiation, so the body compiled for the element's concrete
    /// type answers. A tuple is ordered through the order lowering
    /// synthesized for it, when its elements order.
    pub fn element_method_thunk(
        &self,
        question: ElementQuestion,
        kind: &TypeKind,
    ) -> Option<Symbol> {
        if question == ElementQuestion::Compare && matches!(kind, TypeKind::Tuple(_)) {
            return crate::mir::dispatch::tuple_compare_symbol(kind, self.definitions())
                .filter(|order| self.tuple_orders.contains(order));
        }
        let name = answering_type_name(question, kind)?;
        if !self.answers(name, question) {
            return None;
        }
        let recorded = self.element_method_instantiation(name, custom_type_args(kind));
        Some(Symbol::type_thunk(
            question.thunk_kind(),
            name,
            recorded.iter().flatten(),
        ))
    }

    /// What the thunk `thunk`, through which a container asks `question` of
    /// two elements of `kind`, runs: the body lowering synthesized for the
    /// element type, which the thunk is, or the element's own method, which
    /// the thunk calls behind a null guard.
    pub(super) fn element_method_body(
        &self,
        question: ElementQuestion,
        kind: &TypeKind,
        thunk: &Symbol,
    ) -> super::element_registration::CallbackBody {
        use super::element_registration::CallbackBody;
        let method =
            answering_type_name(question, kind).filter(|name| self.answers(name, question));
        let Some(name) = method.filter(|_| !matches!(kind, TypeKind::Tuple(_))) else {
            return CallbackBody::Lowered(thunk.clone());
        };
        let recorded = self.element_method_instantiation(name, custom_type_args(kind));
        let body = self.element_method_symbol(name, question.method_name(), recorded.as_deref());
        let withheld = self.is_withheld(&body);
        CallbackBody::Method { body, withheld }
    }

    /// Whether elements of `type_name` answer `question` themselves: a thunk
    /// calls a body of their class for it
    /// ([`crate::type_checker::thunk_methods::thunk_body`]).
    ///
    /// Only a class does: a value type's bytes already answer it, and an enum
    /// may be stored as a bare discriminant the thunk's null guard would
    /// misread. A set or map of enums, structs or classes other than the
    /// built-in collections is matched through the equality the pipeline
    /// synthesizes from their `==` instead
    /// ([`crate::mir::dispatch::is_class_matched_by_synthesized_equality`]),
    /// which compares a class's runtime classes where other classes extend it.
    pub fn answers(&self, type_name: &str, question: ElementQuestion) -> bool {
        let is_own_equality = question != ElementQuestion::Equals
            || crate::mir::dispatch::is_matched_through_its_own_equals(type_name);
        is_own_equality
            && thunk_body(type_name, question.thunk_question(), self.definitions()).is_some()
    }

    /// Whether the class `type_name`, or a class it extends, implements the
    /// copy trait, directly or through a trait that extends it. How a
    /// container copies an element is [`Self::element_copy`]'s answer.
    pub fn is_cloneable(&self, type_name: &str) -> bool {
        crate::type_checker::context::implements_copy_trait(type_name, self.definitions())
    }

    /// How a container copies an element of `kind`: through a class's clone
    /// thunk, through the runtime's copy of an inner collection, or shared
    /// ([`crate::type_checker::copy_judgement::element_copy`], the answer the
    /// copy judgement refuses a shared resource by).
    pub fn element_copy<'k>(&self, kind: &'k TypeKind) -> ElementCopy<'k> {
        crate::type_checker::copy_judgement::element_copy(kind, self.definitions())
    }

    /// Whether a clone thunk is emitted for `type_name`: a thunk copies its
    /// elements through a `clone` body
    /// ([`crate::type_checker::thunk_methods::thunk_body`]); an abstract class
    /// has none of its own to call.
    pub fn has_clone_thunk(&self, type_name: &str) -> bool {
        thunk_body(type_name, ThunkQuestion::Clone, self.definitions()).is_some()
    }

    /// The instantiation of `class_name` whose element-method thunk is
    /// registered for its elements: the recorded one, when a method body was
    /// lowered for it, else `None` for the shared one.
    ///
    /// Thunks exist only for instantiations the pipeline monomorphizes, since
    /// each calls a method body lowered for its arguments. A body still
    /// written against a parameter — the shared copy of a generic function
    /// holding a `Set<Box<T>>` — records `Box<T>` as well, and naming its
    /// instantiation would reference a symbol nothing defines. A value
    /// argument — the size of a value generic — is read the way the registry
    /// records it, wrapped in a marker type, so an `Array<String, 2>` reaches
    /// the body lowered at `String` and `2`.
    pub fn element_method_instantiation(
        &self,
        class_name: &str,
        type_args: Option<&[TypeArgument]>,
    ) -> Option<Vec<Type>> {
        let concrete = element_instantiation_arguments(self.definitions(), class_name, type_args)?;
        let want = Symbol::type_thunk(ThunkKind::Drop, class_name, &concrete);
        let recorded = self
            .generic_class_instantiations()
            .get(class_name)?
            .iter()
            .any(|tuple| Symbol::type_thunk(ThunkKind::Drop, class_name, tuple) == want);
        recorded.then_some(concrete)
    }
}

/// The arguments of the generic class `class_name`, written `type_args`, that
/// an element thunk of its own could be registered at, once the registry
/// records the instantiation ([`TypeFacts::element_method_instantiation`]):
/// every argument monomorphizable. `None` for a class declaring no
/// parameters, and for arguments naming none or leaving a parameter open,
/// which reach the shared thunk.
pub(super) fn element_instantiation_arguments(
    definitions: &HashMap<String, TypeDefinition>,
    class_name: &str,
    type_args: Option<&[TypeArgument]>,
) -> Option<Vec<Type>> {
    definitions.get(class_name)?.generics()?;
    let concrete = type_args?
        .iter()
        .map(crate::mir::instantiation::instantiation_argument)
        .collect::<Option<Vec<Type>>>()?;
    if concrete.is_empty() {
        return None;
    }
    let monomorphized = concrete.iter().all(|arg| {
        crate::mir::instantiation::is_monomorphizable_type_argument(&arg.kind, definitions)
    });
    monomorphized.then_some(concrete)
}

/// The type whose own method answers `question` for an element of `kind`, if
/// one could: a string or a class for ordering, a class or a built-in
/// collection for equality, a class only where its equality is not
/// synthesized ([`TypeFacts::answers`]). Whether that type does answer is read from its
/// declaration ([`TypeFacts::answers`]), so a collection whose class declares
/// `equals` is matched through it, as `==` compares two of them.
/// `Atomic<scalar>` is stored as its scalar and answers nothing.
fn answering_type_name(question: ElementQuestion, kind: &TypeKind) -> Option<&str> {
    if *kind == TypeKind::String {
        return (question == ElementQuestion::Compare).then_some(STRING_TYPE_NAME);
    }
    if let TypeKind::Custom(name, _) = kind {
        if name == crate::ast::types::ATOMIC_TYPE_NAME {
            return None;
        }
        if BuiltinCollectionKind::from_name(name).is_none() {
            return Some(name);
        }
    }
    let builtin = kind.as_builtin_collection()?;
    (question == ElementQuestion::Equals).then_some(builtin.name())
}

/// The type arguments a custom element type is written with.
fn custom_type_args(kind: &TypeKind) -> Option<&[TypeArgument]> {
    if let TypeKind::Custom(_, args) = kind {
        args.as_deref()
    } else {
        None
    }
}

/// The width of a float element.
fn float_width(kind: &TypeKind) -> Option<FloatWidth> {
    if *kind == TypeKind::F16 {
        Some(FloatWidth::F16)
    } else if *kind == TypeKind::F32 {
        Some(FloatWidth::F32)
    } else if matches!(kind, TypeKind::Float | TypeKind::F64) {
        Some(FloatWidth::F64)
    } else {
        None
    }
}

/// The layout of an element of `kind` matched through the field-wise thunks
/// the backend emits from it: an optional held as bytes none of which is a
/// reference, which are not its value. `None` for every other element; a
/// tuple, wherever it is held, and an optional with a counted member among its
/// bytes are matched through the equality synthesized from their `==` instead.
///
/// TODO: this keeps a second authority for optional identity. A tuple's `==`
/// and hash are lowered in MIR, but an optional of bytes alone is compared
/// and hashed by a walk codegen derives from its layout. The two agree today
/// only by convention; optional equals/hash bodies should be lowered from the
/// same structural walk and these thunks deleted.
pub fn field_wise_layout(kind: &TypeKind, scope: LayoutScope<'_>) -> Option<ValueLayout> {
    if !matches!(kind, TypeKind::Option(_)) {
        return None;
    }
    crate::mir::type_facts::holding(kind, scope)
        .into_bitwise_layout()
        .filter(|layout| !layout.is_compared_by_bytes())
}

/// The structural `equals` and `hash` thunks an element of `kind` is matched
/// field by field through, when it is (see [`field_wise_layout`]), and the
/// layout they walk.
fn field_wise_thunks(
    kind: &TypeKind,
    scope: LayoutScope<'_>,
) -> Option<(EqualityThunks, ValueLayout)> {
    let layout = field_wise_layout(kind, scope)?;
    let equals = Symbol::structural_thunk_of(ThunkKind::Equals, kind)?;
    let hash = Symbol::structural_thunk_of(ThunkKind::Hash, kind);
    Some((EqualityThunks { equals, hash }, layout))
}

/// True when an element of `kind` is a scalar, whose bytes are its value.
fn is_matched_by_bytes(kind: &TypeKind) -> bool {
    matches!(
        kind,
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
            | TypeKind::Identifier
            | TypeKind::RawPtr
    )
}
