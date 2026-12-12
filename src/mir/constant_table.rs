// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value of a `const` array, laid out once and read as a table.
//!
//! A read of a constant array is `Assign(local, Rvalue::ConstantTable(..))`:
//! the local, of the declared array type, holds an immortal reference to
//! the table, so a retain or a release of it changes nothing, and a write
//! through a copy of it copies the table first. Every leaf is a constant; a
//! leaf's type is read from the table's declared type, walking its array
//! and tuple element types, never from the literal the leaf holds.

use crate::ast::literal::Literal;
use crate::ast::types::Type;
use std::fmt;
use std::rc::Rc;

/// A constant array: its declared type and each element, in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConstantTable {
    /// The declared array type, e.g. `[(i8, f32); 2]`.
    pub ty: Type,
    /// The elements, one per slot of the array.
    pub elements: Vec<ConstantLeaf>,
}

/// One element of a constant table, or one member of a tuple element.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConstantLeaf {
    /// A number or a boolean: an integer, float or boolean literal.
    Scalar(Literal),
    /// A string, held by the table as an immortal string object.
    String(String),
    /// A nested array: a table of its own.
    Table(Rc<ConstantTable>),
    /// A tuple, its members in declaration order.
    Tuple(Vec<ConstantLeaf>),
}

/// A table by its type and its length, never its elements: a table may hold
/// tens of thousands, and this is what a diagnostic or a MIR listing shows.
/// The MIR text printer writes every leaf, and reads them back.
impl fmt::Display for ConstantTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "table {} [{} elements]", self.ty, self.elements.len())
    }
}

impl fmt::Display for ConstantLeaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConstantLeaf::Scalar(literal) => write!(f, "{literal}"),
            ConstantLeaf::String(text) => write!(f, "{text:?}"),
            ConstantLeaf::Table(table) => write!(f, "{table}"),
            ConstantLeaf::Tuple(members) => {
                write!(f, "(")?;
                write_leaves(f, members)?;
                write!(f, ")")
            }
        }
    }
}

fn write_leaves(f: &mut fmt::Formatter<'_>, leaves: &[ConstantLeaf]) -> fmt::Result {
    for (position, leaf) in leaves.iter().enumerate() {
        if position > 0 {
            write!(f, ", ")?;
        }
        write!(f, "{leaf}")?;
    }
    Ok(())
}
