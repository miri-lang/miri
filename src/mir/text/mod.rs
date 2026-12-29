// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of MIR that reads back.
//!
//! A pass, a verifier rule or the reference interpreter is tested from a
//! small text file rather than from Miri source run through the whole front
//! end, so a shape the front end never produces can be tested, and a body a
//! differential run found diverging can be kept as a file. The printer is
//! the format: what it writes, the parser reads back to the same value, and
//! a field the printer leaves out is a defect the round trip shows.
//!
//! Source locations and node ids are provenance, not part of what a body
//! means, so the format carries neither: a parsed value holds empty spans,
//! and the round trip compares values with their spans cleared.
//!
//! The format makes no stability promise; it follows the IR, and a new op,
//! terminator field or type ships with its print and parse arms. Nothing a
//! normal build runs reaches the parser.

pub mod bodies;
pub(crate) mod lexer;
mod places;
mod round_trip;
pub mod statements;
mod tables;
pub mod terminators;
pub mod types;

pub use bodies::{
    body_without_spans, listed_body, parse_body, parse_program, print_body, print_program,
    ProgramTables,
};
pub use lexer::RuntimeLookup;
pub use places::print_literal;
pub use round_trip::{read_back_failure, round_trip_failures};
pub use statements::{parse_statement, print_statement, statement_without_spans};
pub use terminators::{parse_terminator, print_terminator, terminator_without_spans};
pub use types::{parse_type, print_type, without_spans, Unprintable};

/// A text that does not read as MIR, with where it stops reading: a
/// 1-based line and column of the text handed to the parser.
// TODO: the error carries no diagnostic code, since only tests and the
// `--verify-mir` round trip read the text form today. A command that reads a
// `.mir` file a user wrote should give it a registered code and an explain
// page, as every other refusal has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}
