// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A place a program names, as a key two places are compared by: the
//! binding it starts at and the field and element steps taken from it.
//!
//! Two keys of one binding name places one of which may hold the other
//! when every step both take may be the same ([`PlaceKey::meets`]): two
//! different fields are different places, and so are the elements at two
//! different constant indexes; any other two indexes may be equal
//! ([`KeyStep::may_be`], the one answer every rule comparing places reads). A
//! write to a place changes a collection a loop walks when the two meet and
//! the write lands at the walked level or above it
//! ([`PlaceKey::changes_walked`]); a write below an element writes that
//! element only.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, PathLink};

/// The binding a place starts at: its name, and the identity of the scope
/// declaring it when the place was resolved against the scopes, so a
/// binding shadowing another of the same name from an inner scope is
/// another binding. A `let` redeclaring a name in its own scope keys alike
/// with the binding it redeclares
/// ([`crate::type_checker::TypeChecker::binding_scopes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingKey {
    pub name: String,
    pub scope: Option<usize>,
}

/// One step of a place: a field, by its name, or a tuple's slot, by its
/// position spelled as the program writes it, or an element of a
/// collection, with the integer its index is when that is a constant of a
/// list or an array: a literal or a `const`. Any other index or key may
/// equal any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyStep {
    Field(String),
    Element(Option<i128>),
}

impl KeyStep {
    /// Whether this step and `other`, taken from one value, may reach the
    /// same part of it.
    pub(crate) fn may_be(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Field(mine), Self::Field(theirs)) => mine == theirs,
            (Self::Element(Some(mine)), Self::Element(Some(theirs))) => mine == theirs,
            (Self::Element(None), Self::Element(_)) | (Self::Element(_), Self::Element(None)) => {
                true
            }
            (Self::Field(_), Self::Element(_)) | (Self::Element(_), Self::Field(_)) => false,
        }
    }
}

/// The constant each index of a list or an array is, by the index
/// expression's id, for every index written as an integer literal or as the
/// name of a `const`.
#[derive(Debug, Default)]
pub(crate) struct ConstantIndexes {
    values: HashMap<usize, i128>,
}

impl ConstantIndexes {
    /// Records that the index expression `index` is the constant `value`. A
    /// negative one names no element.
    pub(crate) fn record(&mut self, index: &Expression, value: i128) {
        if value >= 0 {
            self.values.insert(index.id, value);
        }
    }

    /// The constant `index` is, when it is one.
    pub(crate) fn value(&self, index: &Expression) -> Option<i128> {
        self.values.get(&index.id).copied()
    }
}

/// A place a program names: a binding and the steps taken from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlaceKey {
    pub root: BindingKey,
    pub steps: Vec<KeyStep>,
}

impl PlaceKey {
    /// The place `expression` spells, when it is a binding, `self`, or a
    /// path of named fields and elements from one, its root declared in
    /// `scope`, the constant each index is read off `constants`.
    pub(crate) fn of(
        expression: &Expression,
        scope: impl Fn(&Expression) -> Option<usize>,
        constants: &ConstantIndexes,
    ) -> Option<Self> {
        let (root, links) = path_links(expression);
        let ExpressionKind::Identifier(name, _) = &root.node else {
            return None;
        };
        let root = BindingKey {
            name: name.clone(),
            scope: scope(root),
        };
        let mut key = Self {
            root,
            steps: Vec::new(),
        };
        key.extend(&links, constants)?;
        Some(key)
    }

    /// Takes the steps `links` takes, each a named field, a tuple's slot or
    /// an element at the index `constants` knows; `None` when one is none of
    /// them.
    pub(crate) fn extend(
        &mut self,
        links: &[PathLink<'_>],
        constants: &ConstantIndexes,
    ) -> Option<()> {
        for link in links {
            let step = match link {
                PathLink::Member(_, member, _) => {
                    if let ExpressionKind::Identifier(field, _) = &member.node {
                        KeyStep::Field(field.clone())
                    } else if let ExpressionKind::Literal(slot) = &member.node {
                        KeyStep::Field(slot.to_string())
                    } else {
                        return None;
                    }
                }
                PathLink::Index(_, index, _) => KeyStep::Element(constants.value(index)),
            };
            self.steps.push(step);
        }
        Some(())
    }

    /// Whether a write to `self` may reach `other`: one binding, and every
    /// step both take may be the same, so one place holds the other.
    pub(crate) fn meets(&self, other: &Self) -> bool {
        self.root == other.root
            && (self.steps.iter())
                .zip(&other.steps)
                .all(|(mine, theirs)| mine.may_be(theirs))
    }

    /// Whether `self` is a value on the way to `other`, which lies a step or
    /// more below it, an element standing for any it may be.
    pub(crate) fn encloses(&self, other: &Self) -> bool {
        self.steps.len() < other.steps.len() && self.meets(other)
    }

    /// Whether every step is a field, so the key names one place for
    /// certain.
    pub(crate) fn is_through_fields(&self) -> bool {
        (self.steps.iter()).all(|step| matches!(step, KeyStep::Field(_)))
    }

    /// Whether a write to `self` changes the collection `walked` names:
    /// the two meet, and the write lands at the walked level or above it.
    pub(crate) fn changes_walked(&self, walked: &Self) -> bool {
        self.steps.len() <= walked.steps.len() && self.meets(walked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(root: &str, steps: &[KeyStep]) -> PlaceKey {
        PlaceKey {
            root: BindingKey {
                name: root.to_string(),
                scope: None,
            },
            steps: steps.to_vec(),
        }
    }

    fn field(name: &str) -> KeyStep {
        KeyStep::Field(name.to_string())
    }

    #[test]
    fn a_place_encloses_what_lies_below_it_whatever_the_indexes() {
        let cell = key("grid", &[KeyStep::Element(None), field("cell")]);
        assert!(key("grid", &[]).encloses(&cell));
        assert!(key("grid", &[KeyStep::Element(None)]).encloses(&cell));
    }

    #[test]
    fn a_place_encloses_neither_itself_nor_a_sibling_nor_another_binding() {
        let cell = key("row", &[field("cell"), field("heat")]);
        assert!(!cell.encloses(&cell));
        assert!(!key("row", &[field("ambient")]).encloses(&cell));
        assert!(!key("other", &[]).encloses(&cell));
        assert!(!cell.encloses(&key("row", &[field("cell")])));
    }

    #[test]
    fn only_a_path_of_fields_names_one_place_for_certain() {
        assert!(key("p", &[]).is_through_fields());
        assert!(key("p", &[field("left"), field("0")]).is_through_fields());
        assert!(!key("p", &[KeyStep::Element(None), field("left")]).is_through_fields());
    }

    #[test]
    fn only_different_constant_indexes_keep_two_elements_apart() {
        let held = |index| key("ps", &[KeyStep::Element(index), field("held")]);
        assert!(!held(Some(0)).meets(&held(Some(1))));
        assert!(held(Some(1)).meets(&held(Some(1))));
        assert!(held(Some(0)).meets(&held(None)));
        assert!(held(None).meets(&held(Some(1))));
        assert!(held(None).meets(&held(None)));
        assert!(!key("ps", &[KeyStep::Element(Some(0))]).encloses(&held(Some(1))));
    }
}
