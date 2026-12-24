// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a constant table, and the section of a body that holds
//! the tables its statements read.
//!
//! ```text
//! table     := table '<' type '>' '[' leaf, … ']' | table n
//! leaf      := scalar | str "…" | table '<' type '>' '[' leaf, … ']' | '(' leaf, … ')'
//! entry     := table n ':' '<' type '>' '[' leaf, … ']'
//! ```
//!
//! A table may hold tens of thousands of leaves and be read in many places,
//! so a body writes each table it reads once, as an entry of its table
//! section before its blocks, numbered from 0 in the order of its first
//! read, and a read names the entry: `table n`. A body's text then grows with
//! its tables and its reads apart, never with their product, and a read back
//! body's reads of one entry share one table. A statement printed alone has
//! no section and writes its table in full, as a read in a written body may.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::literal::Literal;
use crate::mir::constant_table::{ConstantLeaf, ConstantTable};
use crate::mir::{Body, Rvalue, StatementKind};

use super::lexer::{Cursor, Token};
use super::places::{is_scalar_kind, quoted, read_count, read_literal, read_quoted, write_literal};
use super::types::{read_type, without_spans, write_type, Unprintable};
use super::ParseError;

/// The tables a body's statements read, each by its place in the body's
/// table section: the order of its first read.
#[derive(Default)]
pub(super) struct TableSection {
    indices: HashMap<*const ConstantTable, usize>,
    tables: Vec<Rc<ConstantTable>>,
}

impl TableSection {
    /// The tables `body` reads, in the order of their first read.
    pub(super) fn of(body: &Body) -> Self {
        let mut section = Self::default();
        let statements = (body.basic_blocks.iter()).flat_map(|block| &block.statements);
        for statement in statements {
            if let StatementKind::Assign(_, Rvalue::ConstantTable(table))
            | StatementKind::Reassign(_, Rvalue::ConstantTable(table)) = &statement.kind
            {
                section.add(table);
            }
        }
        section
    }

    fn add(&mut self, table: &Rc<ConstantTable>) {
        let next = self.tables.len();
        let index = *self.indices.entry(Rc::as_ptr(table)).or_insert(next);
        if index == next {
            self.tables.push(Rc::clone(table));
        }
    }

    /// Each table as an entry of the section, one line apiece.
    pub(super) fn write(&self, out: &mut String) -> Result<(), Unprintable> {
        for (index, table) in self.tables.iter().enumerate() {
            out.push_str(&format!("  table {index}: "));
            write_contents(out, table)?;
            out.push('\n');
        }
        Ok(())
    }

    /// A read of `table`: the section entry holding it, or the table in full
    /// when the section holds none.
    pub(super) fn write_read(
        &self,
        out: &mut String,
        table: &Rc<ConstantTable>,
    ) -> Result<(), Unprintable> {
        match self.indices.get(&Rc::as_ptr(table)) {
            Some(index) => out.push_str(&format!("table {index}")),
            None => write_table(out, table)?,
        }
        Ok(())
    }
}

/// `table` as its type and its leaves: `table <type> [leaf, …]`.
fn write_table(out: &mut String, table: &ConstantTable) -> Result<(), Unprintable> {
    out.push_str("table ");
    write_contents(out, table)
}

/// `table` past its `table` word: `<type> [leaf, …]`.
fn write_contents(out: &mut String, table: &ConstantTable) -> Result<(), Unprintable> {
    out.push('<');
    write_type(out, &table.ty)?;
    out.push_str("> [");
    write_leaves(out, &table.elements)?;
    out.push(']');
    Ok(())
}

fn write_leaves(out: &mut String, leaves: &[ConstantLeaf]) -> Result<(), Unprintable> {
    for (position, leaf) in leaves.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_leaf(out, leaf)?;
    }
    Ok(())
}

fn write_leaf(out: &mut String, leaf: &ConstantLeaf) -> Result<(), Unprintable> {
    match leaf {
        ConstantLeaf::Scalar(
            literal @ (Literal::Integer(_) | Literal::Float(_) | Literal::Boolean(_)),
        ) => write_literal(out, literal)?,
        ConstantLeaf::Scalar(
            Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) | Literal::None,
        ) => {
            return Err(Unprintable(
                "a constant table's scalar leaf holds a number or a boolean".to_string(),
            ))
        }
        ConstantLeaf::String(text) => {
            out.push_str("str ");
            out.push_str(&quoted(text));
        }
        ConstantLeaf::Table(table) => write_table(out, table)?,
        ConstantLeaf::Tuple(members) => {
            out.push('(');
            write_leaves(out, members)?;
            out.push(')');
        }
    }
    Ok(())
}

/// An entry of a body's table section past its `table` word, appended to
/// `section`, which holds the entries before it.
pub(super) fn read_entry(
    cursor: &mut Cursor,
    section: &mut Vec<Rc<ConstantTable>>,
) -> Result<(), ParseError> {
    let index = read_count(cursor, "a table number")?;
    if index != section.len() {
        let next = section.len();
        return Err(cursor.error_back(&format!("expected the next table, `table {next}`")));
    }
    cursor.require(":")?;
    section.push(Rc::new(read_contents(cursor)?));
    Ok(())
}

/// A read of a table past its `table` word: an entry of `section` by its
/// number, or a table written in full.
pub(super) fn read_table_read(
    cursor: &mut Cursor,
    section: &[Rc<ConstantTable>],
) -> Result<Rc<ConstantTable>, ParseError> {
    if !matches!(cursor.peek(), Some(Token::Integer(_))) {
        return Ok(Rc::new(read_contents(cursor)?));
    }
    let index = read_count(cursor, "a table number")?;
    section.get(index).map(Rc::clone).ok_or_else(|| {
        let held = match section.len() {
            0 => "this body's table section holds no table".to_string(),
            count => format!("this body's table section holds tables 0 to {}", count - 1),
        };
        cursor.error_back(&format!("no table {index}: {held}"))
    })
}

/// A table past its `table` word, written in full: `<type> [leaf, …]`.
fn read_contents(cursor: &mut Cursor) -> Result<ConstantTable, ParseError> {
    cursor.require("<")?;
    let ty = read_type(cursor)?;
    cursor.require(">")?;
    cursor.require("[")?;
    let elements = read_leaves(cursor, "]")?;
    Ok(ConstantTable { ty, elements })
}

/// Comma-separated leaves up to and past `close`.
fn read_leaves(cursor: &mut Cursor, close: &str) -> Result<Vec<ConstantLeaf>, ParseError> {
    let mut leaves = Vec::new();
    while !cursor.eat(close) {
        leaves.push(read_leaf(cursor)?);
        if !cursor.eat(",") {
            cursor.require(close)?;
            break;
        }
    }
    Ok(leaves)
}

fn read_leaf(cursor: &mut Cursor) -> Result<ConstantLeaf, ParseError> {
    if cursor.eat_word("table") {
        return Ok(ConstantLeaf::Table(Rc::new(read_contents(cursor)?)));
    }
    if cursor.eat_word("str") {
        return Ok(ConstantLeaf::String(read_quoted(cursor)?));
    }
    if cursor.eat("(") {
        return Ok(ConstantLeaf::Tuple(read_leaves(cursor, ")")?));
    }
    match cursor.peek() {
        Some(Token::Word(word)) if is_scalar_kind(word) => {
            Ok(ConstantLeaf::Scalar(read_literal(cursor)?))
        }
        _ => {
            Err(cursor
                .error("expected a table leaf: a number, a boolean, `str`, `table` or a tuple"))
        }
    }
}

/// The tables of one body with every span in their types empty, as a parsed
/// body holds them: each table is cleared once however many statements read
/// it, and one that holds no span is shared rather than rebuilt.
#[derive(Default)]
pub(super) struct SpanFreeTables {
    /// Each table seen, by its address, beside its cleared form; the table
    /// is kept so its address names it for as long as this lives.
    cleared: HashMap<*const ConstantTable, (Rc<ConstantTable>, Rc<ConstantTable>)>,
}

impl SpanFreeTables {
    /// `table` with every span in its types empty, its nested tables' too.
    pub(super) fn table(&mut self, table: &Rc<ConstantTable>) -> Rc<ConstantTable> {
        if let Some((_, cleared)) = self.cleared.get(&Rc::as_ptr(table)) {
            return Rc::clone(cleared);
        }
        let cleared = (self.rebuilt_table(table)).map_or_else(|| Rc::clone(table), Rc::new);
        let entry = (Rc::clone(table), Rc::clone(&cleared));
        self.cleared.insert(Rc::as_ptr(table), entry);
        cleared
    }

    /// `table` with its spans cleared; `None` when it holds none.
    fn rebuilt_table(&mut self, table: &ConstantTable) -> Option<ConstantTable> {
        let ty = without_spans(&table.ty);
        let elements = self.rebuilt_leaves(&table.elements);
        if elements.is_none() && ty == table.ty {
            return None;
        }
        let elements = elements.unwrap_or_else(|| table.elements.clone());
        Some(ConstantTable { ty, elements })
    }

    /// `leaves` with the spans of every table among them cleared; `None`
    /// when no leaf holds one, so the leaves are kept as they are.
    fn rebuilt_leaves(&mut self, leaves: &[ConstantLeaf]) -> Option<Vec<ConstantLeaf>> {
        let mut rebuilt: Option<Vec<ConstantLeaf>> = None;
        for (position, leaf) in leaves.iter().enumerate() {
            match (self.rebuilt_leaf(leaf), rebuilt.as_mut()) {
                (Some(changed), Some(done)) => done.push(changed),
                (Some(changed), None) => {
                    let mut done = leaves[..position].to_vec();
                    done.push(changed);
                    rebuilt = Some(done);
                }
                (None, Some(done)) => done.push(leaf.clone()),
                (None, None) => {}
            }
        }
        rebuilt
    }

    fn rebuilt_leaf(&mut self, leaf: &ConstantLeaf) -> Option<ConstantLeaf> {
        match leaf {
            ConstantLeaf::Table(table) => {
                let cleared = self.table(table);
                (!Rc::ptr_eq(&cleared, table)).then_some(ConstantLeaf::Table(cleared))
            }
            ConstantLeaf::Tuple(members) => self.rebuilt_leaves(members).map(ConstantLeaf::Tuple),
            ConstantLeaf::Scalar(_) | ConstantLeaf::String(_) => None,
        }
    }
}
