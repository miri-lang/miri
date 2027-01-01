// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Shared reference-counting helpers for MIR.
//!
//! [`RcClassifier`] is the single authority on how a value of a type is
//! reference counted: the lowering context, RC insertion, the passes that move or
//! elide references and the verifier all ask it, through
//! [`Body::holds_counted`] (does a copy retain and an end release) and
//! [`Body::is_block`] (is the value one word naming a counted block, with a
//! header to read and a block to free). The two differ for an inline
//! aggregate, whose bytes hold references and are no block.
//! It answers from the value-class authority's [`Holding`] of the declared
//! type; a slot's release is that authority's [`slot_release`].
//!
//! [`slot_release`]: crate::type_checker::value_class::slot_release
//!
//! [`Body::holds_counted`]: crate::mir::Body::holds_counted
//! [`Body::is_block`]: crate::mir::Body::is_block

use crate::ast::type_arguments::TypeArgKind;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::TypeKind;
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::value_class::{
    holding, CountedAggregates, Holding, LayoutScope, ValueLayout,
};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

/// Decides whether a value of a type is reference counted, by its value class
/// read against the program's type table and the way the program holds its
/// counted aggregates.
///
/// A body carries one, shared with every other body lowered from the same
/// check, and asks it at the body's own type parameters.
#[derive(Clone)]
pub struct RcClassifier {
    definitions: Rc<HashMap<String, TypeDefinition>>,
    aggregates: CountedAggregates,
}

impl RcClassifier {
    /// A classifier reading `definitions`, of a program holding its counted
    /// aggregates as `aggregates` says.
    pub fn new(
        definitions: Rc<HashMap<String, TypeDefinition>>,
        aggregates: CountedAggregates,
    ) -> Self {
        Self {
            definitions,
            aggregates,
        }
    }

    /// What a type written in a body that leaves `type_params` open is laid
    /// out against.
    pub fn layout_scope<'s>(&'s self, type_params: &'s HashSet<String>) -> LayoutScope<'s> {
        LayoutScope::new(&self.definitions, self.aggregates, type_params)
    }

    /// Whether releasing the last reference to a `type_name` runs a
    /// `fn drop(self)` hook, declared on the type or inherited from a base
    /// class. A pass must keep every release of such a value, since removing
    /// one skips the hook.
    pub fn runs_drop_hook(&self, type_name: &str) -> bool {
        crate::type_checker::utils::has_drop_hook(type_name, &self.definitions)
    }

    /// How a value of `kind`, written in a body that leaves `type_params`
    /// open, is held: the value-class authority's one answer.
    pub fn holding(&self, kind: &TypeKind, type_params: &HashSet<String>) -> Holding {
        holding(kind, self.layout_scope(type_params))
    }

    /// Whether a value of `kind`, written in a body that leaves `type_params`
    /// open, is one word naming a counted block ([`Holding::is_block`]).
    pub fn is_block(&self, kind: &TypeKind, type_params: &HashSet<String>) -> bool {
        self.holding(kind, type_params).is_block()
    }

    /// Whether a copy of a value of `kind`, written in a body that leaves
    /// `type_params` open, takes a reference and its end releases one
    /// ([`Holding::holds_counted`]).
    pub fn holds_counted(&self, kind: &TypeKind, type_params: &HashSet<String>) -> bool {
        self.holding(kind, type_params).holds_counted()
    }

    /// The layout a value of `kind`, written in a body that leaves
    /// `type_params` open, is held in as its bytes, counted members or not;
    /// `None` when it is held as a word.
    pub fn value_layout(
        &self,
        kind: &TypeKind,
        type_params: &HashSet<String>,
    ) -> Option<ValueLayout> {
        self.holding(kind, type_params).into_layout()
    }

    /// Whether a value of `kind`, written in a body that leaves `type_params`
    /// open, holds no reference at all ([`Holding::holds_no_reference`]). A
    /// type parameter left open holds whatever its instantiation does, so it
    /// is not such a value.
    pub fn holds_no_reference(&self, kind: &TypeKind, type_params: &HashSet<String>) -> bool {
        self.holding(kind, type_params).holds_no_reference()
    }

    /// The type table every type is classified against.
    pub fn definitions(&self) -> &HashMap<String, TypeDefinition> {
        &self.definitions
    }
}

impl fmt::Debug for RcClassifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RcClassifier")
            .field("definitions", &self.definitions.len())
            .field("aggregates", &self.aggregates)
            .finish()
    }
}

/// Two classifiers are equal when they hold aggregates alike and read one
/// table, or both read an empty one. Type definitions have no equality of their own, so two copies
/// of one program's table are told apart.
impl PartialEq for RcClassifier {
    fn eq(&self, other: &Self) -> bool {
        self.aggregates == other.aggregates
            && (Rc::ptr_eq(&self.definitions, &other.definitions)
                || (self.definitions.is_empty() && other.definitions.is_empty()))
    }
}

/// Whether `name<args>` is the compiler-known atomic element type.
///
/// That type is always written with its scalar component (`Atomic<u32>`), and
/// is stored as that scalar. A user type that only shares the name carries no
/// component, and is an ordinary heap object like any other class or struct.
pub fn is_builtin_atomic(name: &str, args: Option<&[TypeArgument]>) -> bool {
    name == crate::ast::types::ATOMIC_TYPE_NAME && atomic_component(args).is_some()
}

/// The scalar component `args` names for the atomic element type, if any.
pub fn atomic_component(args: Option<&[TypeArgument]>) -> Option<&TypeArgument> {
    args?
        .first()
        .filter(|arg| matches!(arg.node, TypeArgKind::Type(_, _)))
}
