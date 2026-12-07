// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The iterator walks a failing assertion runs to show the values it
//! compared.
//!
//! `assert_eq` and `assert_ne` show a map, a set or any other field-less class
//! a `for` loop walks through its iterator by what that iterator hands out
//! ([`TypeChecker::rendered_walk`] decides which). Such a walk calls
//! `iterator()`, `next()` and `value()` and holds an instance of the iterator
//! class, none of which the program writes, so the checker records them here
//! as `check_for` records a loop's: the methods as pinning sites, and the
//! iterator class's instantiation so its bodies are compiled.
//!
//! A value whose iterator hands out a resource is not walked
//! ([`TypeChecker::rendered_walk`] says why), and the judgement is made here
//! over the types known while the body is checked.
//!
//! A compared value shows its parts too — an element, a field, a payload —
//! so every type a value of the compared type holds is visited, not only the
//! compared type itself. A type is visited once, and the visit stops after
//! [`MAX_SHOWN_TYPES`] types, so a type that grows through its own parts
//! (`Tree<T>` holding a `Tree<List<T>>`) cannot keep the checker walking.

use std::collections::HashMap;

use super::context::{Context, TypeDefinition};
use super::resource_types::ResourceTypes;
use super::type_identities::type_components;
use super::TypeChecker;
use crate::ast::testing_intrinsic::TestingIntrinsic;
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;

/// How many distinct types one assertion's values are searched through for
/// a walk to record.
const MAX_SHOWN_TYPES: usize = 256;

impl TypeChecker {
    /// Records the iterator walks a failure of the call whose callee is the
    /// expression `callee` runs to show its `compared` values, when the call
    /// is an assertion that shows them.
    pub(crate) fn record_rendered_walks<'a>(
        &mut self,
        callee: usize,
        compared: impl Iterator<Item = &'a Type>,
        span: Span,
        context: &Context,
    ) {
        let shows_values = (self.fn_analysis.intrinsic_names.get(&callee))
            .and_then(|name| TestingIntrinsic::from_name(name))
            .is_some_and(TestingIntrinsic::shows_compared_values);
        if !shows_values {
            return;
        }
        let mut resources: Option<ResourceTypes> = None;
        for shown in self.types_shown(compared) {
            let Some(rendered) = self.walk_shown_by_iterator(&shown) else {
                continue;
            };
            let resources = resources.get_or_insert_with(|| self.resource_types_so_far());
            if !rendered.hands_out_a_resource(resources) {
                self.record_iteration_method_sites(&rendered.walk, &shown, span, context);
            }
        }
    }

    /// The resources among the types declared so far, at the instantiations
    /// recorded so far.
    ///
    /// The program's own table is decided once every body is checked, and
    /// deciding it is what freezes it, so a body being checked reads this
    /// snapshot instead. Every type a compared value holds is declared by
    /// now; only a trait or a base class whose resource-holding class is
    /// declared in a module checked later reads differently here.
    fn resource_types_so_far(&self) -> ResourceTypes {
        ResourceTypes::of(
            &self.type_table.global_type_definitions,
            &self.generic_class_instantiations,
        )
    }

    /// Every type a value of one of the `compared` types holds, the compared
    /// types included, each once, up to [`MAX_SHOWN_TYPES`] of them.
    fn types_shown<'a>(&self, compared: impl Iterator<Item = &'a Type>) -> Vec<Type> {
        let mut shown: Vec<Type> = Vec::new();
        let mut pending: Vec<Type> = compared.cloned().collect();
        while let Some(ty) = pending.pop() {
            if shown.len() >= MAX_SHOWN_TYPES || shown.iter().any(|seen| seen.kind == ty.kind) {
                continue;
            }
            pending.extend(self.held_types(&ty));
            shown.push(ty);
        }
        shown
    }

    /// The types a value of type `ty` directly holds: the arguments its type
    /// is written with, the value an optional carries, a tuple's elements,
    /// and the fields of a struct or a class and the payloads of an enum's
    /// variants, each at `ty`'s arguments.
    fn held_types(&self, ty: &Type) -> Vec<Type> {
        let (components, inner) = type_components(&ty.kind);
        let mut held: Vec<Type> = components.into_iter().chain(inner).cloned().collect();
        let TypeKind::Custom(name, arguments) = &ty.kind else {
            return held;
        };
        let declared: Vec<&Type> = match self.type_table.global_type_definitions.get(name) {
            Some(TypeDefinition::Class(class)) => {
                class.fields.iter().map(|(_, field)| &field.ty).collect()
            }
            Some(TypeDefinition::Struct(definition)) => {
                definition.fields.iter().map(|(_, ty, _)| ty).collect()
            }
            Some(TypeDefinition::Enum(definition)) => {
                definition.variants.values().flatten().collect()
            }
            Some(
                TypeDefinition::Trait(_) | TypeDefinition::Alias(_) | TypeDefinition::Generic(_),
            )
            | None => Vec::new(),
        };
        let substitution: HashMap<String, Type> =
            self.instance_substitution(name, arguments.as_deref());
        held.extend(
            declared
                .into_iter()
                .map(|field| self.substitute_type(field, &substitution)),
        );
        held
    }
}
