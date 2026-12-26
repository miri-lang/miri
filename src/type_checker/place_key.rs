// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A place a program names, as a key two places are compared by: the
//! binding it starts at and the field and element steps taken from it.
//!
//! Two keys of one binding name places one of which may hold the other
//! when every step both take may be the same ([`PlaceKey::meets`]): two
//! different fields are different places, two indexes may be equal. A
//! write to a place changes a collection a loop walks when the two meet and
//! the write lands at the walked level or above it
//! ([`PlaceKey::changes_walked`]); a write below an element writes that
//! element only.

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

/// One step of a place: a field, by its name, or an element of a
/// collection, whose index or key may equal any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyStep {
    Field(String),
    Element,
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
    /// `scope`.
    pub(crate) fn of(
        expression: &Expression,
        scope: impl Fn(&Expression) -> Option<usize>,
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
        key.extend(&links)?;
        Some(key)
    }

    /// Takes the steps `links` takes, each a named field or an element;
    /// `None` when one is neither.
    pub(crate) fn extend(&mut self, links: &[PathLink<'_>]) -> Option<()> {
        for link in links {
            let step = match link {
                PathLink::Member(_, member, _) => {
                    let ExpressionKind::Identifier(field, _) = &member.node else {
                        return None;
                    };
                    KeyStep::Field(field.clone())
                }
                PathLink::Index(..) => KeyStep::Element,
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
                .all(|(mine, theirs)| mine == theirs)
    }

    /// Whether a write to `self` changes the collection `walked` names:
    /// the two meet, and the write lands at the walked level or above it.
    pub(crate) fn changes_walked(&self, walked: &Self) -> bool {
        self.steps.len() <= walked.steps.len() && self.meets(walked)
    }
}
