// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The rule that a runtime class comparison reads two class instances that
//! carry a class word, of one hierarchy, into a `bool`.
//!
//! The backend answers `same_class(a, b)` by loading each instance's class
//! word and comparing the two. That answer means what it says only when:
//!
//! - each place holds a class instance, so the word it loads is a class word
//!   and not a count, a length or a scalar's bits;
//! - each class carries the word, pointing at its vtable: a class with none
//!   stores null, and two instances of different such classes would compare
//!   as one;
//! - one class is the other or an ancestor of it, so the two could be one
//!   runtime class at all, which is what an equality across a hierarchy asks;
//! - the destination is a `bool`, the width the comparison writes.
//!
//! The types are read from the body's declarations and the type table, and
//! the hierarchy from each class's declared base, never from the pass that
//! wrote the comparison.

use std::collections::HashMap;

use super::{local_display_name, VerificationViolation};
use crate::ast::types::TypeKind;
use crate::mir::place_type::PlaceTypes;
use crate::mir::rvalue::Rvalue;
use crate::mir::statement::StatementKind;
use crate::mir::{Body, Place};
use crate::type_checker::context::{class_is_or_extends, class_needs_vtable, TypeDefinition};

type TypeDefinitions = HashMap<String, TypeDefinition>;

/// Every runtime class comparison in `body` that reads a place holding no
/// class instance, a class carrying no class word, two classes of different
/// hierarchies, or that writes a place that is no `bool`.
pub fn verify_same_class(body: &Body, definitions: &TypeDefinitions) -> Vec<VerificationViolation> {
    let rule = SameClassRule {
        body,
        types: PlaceTypes::of(body),
        definitions,
    };
    body.basic_blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(dest, Rvalue::SameClass(left, right))
            | StatementKind::Reassign(dest, Rvalue::SameClass(left, right)) => {
                Some((dest, left, right))
            }
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => None,
        })
        .flat_map(|(dest, left, right)| rule.violations(dest, (left, right)))
        .collect()
}

/// One body's places read against the type table.
struct SameClassRule<'a> {
    body: &'a Body,
    types: PlaceTypes<'a>,
    definitions: &'a TypeDefinitions,
}

impl SameClassRule<'_> {
    /// What is wrong with `dest = same_class(left, right)`.
    fn violations(
        &self,
        dest: &Place,
        (left, right): (&Place, &Place),
    ) -> Vec<VerificationViolation> {
        let mut found: Vec<_> = self.destination_violation(dest).into_iter().collect();
        match (self.class_of(left), self.class_of(right)) {
            (Ok(left_class), Ok(right_class)) => {
                found.extend(self.class_word_violation(left, left_class));
                if right_class != left_class {
                    found.extend(self.class_word_violation(right, right_class));
                }
                found.extend(self.hierarchy_violation((left, left_class), (right, right_class)));
            }
            (left_class, right_class) => {
                found.extend(
                    left_class
                        .err()
                        .map(|message| self.violation(left, message)),
                );
                found.extend(
                    right_class
                        .err()
                        .map(|message| self.violation(right, message)),
                );
            }
        }
        found
    }

    /// The finding when `dest` is declared at a type other than `bool`.
    fn destination_violation(&self, dest: &Place) -> Option<VerificationViolation> {
        let written = self.types.declared(dest)?;
        (written.kind != TypeKind::Boolean).then(|| {
            let message = format!(
                "`same_class` writes a bool, but {dest} is a `{}`",
                written.kind
            );
            self.violation(dest, message)
        })
    }

    /// The class of the instance `place` holds, or why it holds none.
    fn class_of(&self, place: &Place) -> Result<&str, String> {
        let Some(ty) = self.types.declared(place) else {
            return Err(format!(
                "`same_class` reads the class word of {place}, whose type cannot be read, so it \
                 holds no class instance the comparison can be sure of"
            ));
        };
        let class = if let TypeKind::Custom(name, _) = &ty.kind {
            (self.definitions.get_key_value(name))
                .filter(|(_, definition)| matches!(definition, TypeDefinition::Class(_)))
                .map(|(name, _)| name.as_str())
        } else {
            None
        };
        class.ok_or_else(|| {
            format!(
                "`same_class` reads the class word of {place}, a `{}`, which is no class instance",
                ty.kind
            )
        })
    }

    /// The finding when instances of `class`, which `place` holds, store
    /// null where their class word would be.
    fn class_word_violation(&self, place: &Place, class: &str) -> Option<VerificationViolation> {
        (!class_needs_vtable(class, self.definitions)).then(|| {
            let message = format!(
                "`same_class` reads the class word of {place}, but `{class}` carries no class \
                 word: it is not abstract, extends no class, no class extends it and it \
                 implements no trait, so every instance of it stores null there"
            );
            self.violation(place, message)
        })
    }

    /// The finding when neither class is the other or an ancestor of it.
    fn hierarchy_violation(
        &self,
        (left, left_class): (&Place, &str),
        (right, right_class): (&Place, &str),
    ) -> Option<VerificationViolation> {
        let is_one_hierarchy = class_is_or_extends(left_class, right_class, self.definitions)
            || class_is_or_extends(right_class, left_class, self.definitions);
        (!is_one_hierarchy).then(|| {
            let message = format!(
                "`same_class` compares {left}, a `{left_class}`, with {right}, a \
                 `{right_class}`: neither class extends the other, so the two are never one \
                 runtime class"
            );
            self.violation(left, message)
        })
    }

    fn violation(&self, place: &Place, message: String) -> VerificationViolation {
        VerificationViolation {
            local: place.local,
            local_name: local_display_name(self.body, place.local),
            message,
        }
    }
}
