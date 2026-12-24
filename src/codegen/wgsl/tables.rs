// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Constant tables in a shader, each declared once at module scope.
//!
//! A read of a `const` array is `Assign(local, Rvalue::ConstantTable(..))`.
//! Built where it is read, the array would be constructed again at every
//! read, at every pass of a loop reading it too. Each distinct table is
//! instead declared once, as a module-scope `const`, and read by name.
//!
//! A `const` rather than a `var<private>`: a constant is one value every
//! invocation shares, which naga writes to Metal's `constant` address space
//! and indexes there, where a private variable is a copy each invocation
//! makes when it starts and hands to every function reading it.
//!
//! A table is known by the constant expression it is written as, not by its
//! address: a device body narrows a table's floats into a copy of its own at
//! each read, and each scalar is spelled at the element type of the local
//! reading it. Two declarations holding equal elements are one constant,
//! which no read can tell apart, since nothing writes a constant.
//!
//! A table holding a value no constant expression gives — infinity, read
//! through its helper — is built where it is read.
//!
//! A local that holds nothing but one declared table is declared nowhere:
//! every read of it reads the declaration, so the table is not copied into
//! the local either. A local written any other way holds a copy of its own.

use crate::mir::place::PlaceContext;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, ConstantTable, Local, Place, Rvalue};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// The constant tables a module's bodies read, each declared once.
#[derive(Default)]
pub(super) struct TableDeclarations {
    /// The number of each declaration, by the constant expression it holds,
    /// numbered in the order it is first read.
    numbers: HashMap<String, usize>,
}

impl TableDeclarations {
    /// The name of the constant declaring `value`, declaring it when new.
    pub(super) fn name_of(&mut self, value: String) -> String {
        let next = self.numbers.len();
        table_name(*self.numbers.entry(value).or_insert(next))
    }

    /// The module-scope declaration of every table, in the order each was
    /// first read; empty when the module reads none.
    pub(super) fn section(&self) -> String {
        let mut ordered: Vec<(&usize, &String)> = self
            .numbers
            .iter()
            .map(|(value, number)| (number, value))
            .collect();
        ordered.sort_unstable_by_key(|(number, _)| **number);
        let mut section = String::new();
        for (number, value) in ordered {
            // Writing to a `String` cannot fail.
            let _ = writeln!(section, "const {} = {value};", table_name(*number));
        }
        if !section.is_empty() {
            section.push('\n');
        }
        section
    }
}

fn table_name(number: usize) -> String {
    format!("_table_{number}")
}

/// Each local of `body` that is written only by reading a constant table
/// into the whole local, with the tables read into it.
pub(super) fn table_holders(body: &Body) -> BTreeMap<Local, Vec<Rc<ConstantTable>>> {
    let mut finder = HolderFinder::default();
    finder.visit_body(body);
    let HolderFinder {
        mut holders,
        written,
    } = finder;
    holders.retain(|local, _| !written.contains(local));
    holders
}

/// The walk [`table_holders`] makes: every read of a table into a whole
/// local, and every local written any other way.
#[derive(Default)]
struct HolderFinder {
    holders: BTreeMap<Local, Vec<Rc<ConstantTable>>>,
    written: HashSet<Local>,
}

impl Visitor for HolderFinder {
    fn visit_assign(&mut self, block: BasicBlock, place: &Place, rvalue: &Rvalue) {
        // A reference or an atomic may write through the place it names.
        if let Rvalue::Ref(target)
        | Rvalue::AtomicOp {
            element: target, ..
        } = rvalue
        {
            self.written.insert(target.local);
        }
        if let Rvalue::ConstantTable(table) = rvalue {
            if place.projection.is_empty() {
                let tables = self.holders.entry(place.local).or_default();
                tables.push(Rc::clone(table));
                return;
            }
        }
        self.visit_place(place, PlaceContext::MutatingUse, block);
    }

    fn visit_local(&mut self, local: Local, context: PlaceContext, _block: BasicBlock) {
        if matches!(context, PlaceContext::MutatingUse) {
            self.written.insert(local);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One value read twice is one declaration; another value is the next.
    #[test]
    fn equal_values_share_a_name_and_new_ones_are_numbered_in_order() {
        let mut tables = TableDeclarations::default();
        let first = tables.name_of("array<i32, 2>(1, 2)".to_string());
        let second = tables.name_of("array<i32, 2>(3, 4)".to_string());
        assert_eq!(first, "_table_0");
        assert_eq!(second, "_table_1");
        assert_eq!(tables.name_of("array<i32, 2>(1, 2)".to_string()), first);
        assert_eq!(
            tables.section(),
            "const _table_0 = array<i32, 2>(1, 2);\n\
             const _table_1 = array<i32, 2>(3, 4);\n\n"
        );
    }

    /// A module reading no table declares nothing.
    #[test]
    fn a_module_reading_no_table_has_an_empty_section() {
        assert_eq!(TableDeclarations::default().section(), "");
    }
}
