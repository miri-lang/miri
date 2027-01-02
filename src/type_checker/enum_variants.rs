// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The variants an enum declares, and the number each is known by.
//!
//! A variant's *tag* is the number a value built as it stores, and the number
//! `as` converts it to and from. It is the variant's declared position: the
//! index its declaration writes it at, from `0`. [`EnumVariants`] is the one
//! authority for it. Code that needs the number of a name asks
//! [`EnumVariants::tag_of`], code that holds a number asks
//! [`EnumVariants::tagged`], and code that builds a table indexed by tag walks
//! [`EnumVariants::by_tag`]; none of them counts variants for itself.

use crate::ast::types::Type;

/// The variants of one enum, each with its payload types, in the order the
/// declaration writes them.
#[derive(Debug, Clone, Default)]
pub struct EnumVariants {
    declared: Vec<(String, Vec<Type>)>,
    /// The positions in `declared`, ordered by variant name, so a variant is
    /// found by its name without walking the others.
    by_name: Vec<usize>,
}

impl EnumVariants {
    /// No variant.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares the variant `name` after the ones already here. A name
    /// declared before keeps its position and takes `payload` instead.
    pub fn declare(&mut self, name: String, payload: Vec<Type>) {
        match self.find(&name) {
            Ok(position) => {
                if let Some((_, held)) = self.declared.get_mut(position) {
                    *held = payload;
                }
            }
            Err(slot) => {
                self.by_name.insert(slot, self.declared.len());
                self.declared.push((name, payload));
            }
        }
    }

    /// The position of the variant `name`, or where in `by_name` it would go.
    fn find(&self, name: &str) -> Result<usize, usize> {
        self.by_name
            .binary_search_by(|&position| self.name_at(position).cmp(name))
            .map(|slot| self.by_name[slot])
    }

    fn name_at(&self, position: usize) -> &str {
        &self.declared[position].0
    }

    /// The tag a value built as the variant `name` stores: its declared
    /// position. `None` for a name the enum does not declare.
    pub fn tag_of(&self, name: &str) -> Option<usize> {
        self.find(name).ok()
    }

    /// The variant whose values store `tag`, with its payload types.
    pub fn tagged(&self, tag: usize) -> Option<(&str, &[Type])> {
        (self.declared.get(tag)).map(|(name, payload)| (name.as_str(), payload.as_slice()))
    }

    /// Every variant with its tag and payload types, in the order of the
    /// tags: entry `n` is the variant whose tag is `n`.
    pub fn by_tag(&self) -> impl ExactSizeIterator<Item = (usize, &str, &[Type])> {
        (self.declared.iter().enumerate())
            .map(|(tag, (name, payload))| (tag, name.as_str(), payload.as_slice()))
    }

    /// The payload types of the variant `name`.
    pub fn get(&self, name: &str) -> Option<&Vec<Type>> {
        let position = self.find(name).ok()?;
        self.declared.get(position).map(|(_, payload)| payload)
    }

    /// Whether the enum declares the variant `name`.
    pub fn contains_key(&self, name: &str) -> bool {
        self.find(name).is_ok()
    }

    /// Every variant with its payload types, as declared.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&String, &Vec<Type>)> {
        self.declared.iter().map(|(name, payload)| (name, payload))
    }

    /// The name of every variant, as declared.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &String> {
        self.declared.iter().map(|(name, _)| name)
    }

    /// The payload types of every variant, as declared.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Vec<Type>> {
        self.declared.iter().map(|(_, payload)| payload)
    }

    /// How many variants are declared.
    pub fn len(&self) -> usize {
        self.declared.len()
    }

    /// Whether no variant is declared.
    pub fn is_empty(&self) -> bool {
        self.declared.is_empty()
    }
}

impl FromIterator<(String, Vec<Type>)> for EnumVariants {
    fn from_iter<I: IntoIterator<Item = (String, Vec<Type>)>>(variants: I) -> Self {
        let mut declared = Self::new();
        for (name, payload) in variants {
            declared.declare(name, payload);
        }
        declared
    }
}

impl<const N: usize> From<[(String, Vec<Type>); N]> for EnumVariants {
    fn from(variants: [(String, Vec<Type>); N]) -> Self {
        variants.into_iter().collect()
    }
}
