// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The read-only data a module's code reads: its string literals and its
//! constant tables, each numbered once, in the order it is first read, and
//! defined once every function is translated.
//!
//! Translation numbers a datum where code reads it; `constant_tables`
//! defines the tables and the backend defines the string literals, among them
//! the strings the tables' elements hold.

use crate::mir::ConstantTable;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// The read-only data a module's code reads.
#[derive(Default)]
pub(crate) struct StaticData {
    pub(crate) string_literals: StringLiterals,
    pub(crate) constant_tables: ConstantTables,
}

/// Each distinct string literal a module's code reads, and its number.
///
/// The literals are kept in a `BTreeMap`, so they are defined in one order on
/// every build and the object holds its data symbols in that order.
#[derive(Default)]
pub(crate) struct StringLiterals {
    indices: BTreeMap<String, usize>,
}

impl StringLiterals {
    /// The number of the string literal `text`, numbering it when it is new.
    pub(crate) fn index_of(&mut self, text: &str) -> usize {
        if let Some(&index) = self.indices.get(text) {
            return index;
        }
        let index = self.indices.len();
        self.indices.insert(text.to_string(), index);
        index
    }

    /// Every literal with its number, in the order they are defined.
    pub(crate) fn into_numbered(self) -> impl Iterator<Item = (String, usize)> {
        self.indices.into_iter()
    }
}

/// The constant tables a module's code reads, each numbered once, in the
/// order it is first met, so a build numbers them the same every time.
///
/// Lowering hands every read of one `const` the one table it decided for
/// that declaration, so a table is known by its address: hashing its content
/// would walk the whole table at every read. Two declarations holding equal
/// elements are two tables. `tables` keeps every table numbered alive, so no
/// address is reused while it names one.
#[derive(Default)]
pub(crate) struct ConstantTables {
    indices: HashMap<*const ConstantTable, usize>,
    tables: Vec<Rc<ConstantTable>>,
}

impl ConstantTables {
    /// The number of `table`, numbering it when it is new.
    pub(crate) fn index_of(&mut self, table: &Rc<ConstantTable>) -> usize {
        let next = self.tables.len();
        let index = *self.indices.entry(Rc::as_ptr(table)).or_insert(next);
        if index == next {
            self.tables.push(Rc::clone(table));
        }
        index
    }

    /// The table numbered `index`, when one is.
    pub(crate) fn get(&self, index: usize) -> Option<&Rc<ConstantTable>> {
        self.tables.get(index)
    }
}
