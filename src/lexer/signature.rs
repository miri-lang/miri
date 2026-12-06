// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tracks where the lexer stands relative to a function signature.
//!
//! Inside a bracket pair a newline is whitespace, except where it ends an
//! anonymous function's signature: then the indented lines below are the
//! function's block (`apply(fn(n int) int` or `apply(fn(n int) int:` followed
//! by a body). Whether a line ends a signature is decided from the signature
//! itself — the parameter list a `fn` opened, then an optional return type and
//! an optional colon — and not from the last token or two, which cannot tell
//! a signature's colon from a named argument's or an inline `if`'s.

use super::Token;

/// Where the most recent `fn` signature stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Position {
    /// No signature is open.
    #[default]
    Outside,
    /// A `fn` was read and its parameter list has not opened yet.
    BeforeParameters,
    /// The parameter list closed at this bracket depth; a return type may
    /// follow, then a colon or the end of the line.
    AfterParameters { depth: usize },
    /// The colon that ends the signature was the last token.
    AfterColon,
}

/// The lexer's view of the function signature it is reading, if any.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SignatureTracker {
    position: Position,
}

impl SignatureTracker {
    /// Whether the parenthesis about to open is a `fn`'s parameter list.
    /// Consumes the pending `fn`: only the first parenthesis after it is one.
    pub(crate) fn opens_parameters(&mut self) -> bool {
        let opens = self.position == Position::BeforeParameters;
        if opens {
            self.position = Position::Outside;
        }
        opens
    }

    /// Records that a parameter list closed, leaving `depth` brackets open.
    pub(crate) fn close_parameters(&mut self, depth: usize) {
        self.position = Position::AfterParameters { depth };
    }

    /// Follows one emitted token, `depth` being the number of brackets open
    /// after it.
    pub(crate) fn follow(&mut self, token: &Token, depth: usize) {
        self.position = match (self.position, token) {
            (_, Token::Fn) => Position::BeforeParameters,
            (Position::AfterColon, _) => Position::Outside,
            (Position::AfterParameters { depth: tail }, _) if depth < tail => Position::Outside,
            (Position::AfterParameters { depth: tail }, Token::Colon) if depth == tail => {
                Position::AfterColon
            }
            (Position::AfterParameters { depth: tail }, Token::Comma) if depth == tail => {
                Position::Outside
            }
            (position, _) => position,
        };
    }

    /// Whether the line just read ends a signature whose parameter list
    /// closed with `depth` brackets open, so an indented line below it is the
    /// function's block.
    pub(crate) fn ends_signature(&self, depth: usize) -> bool {
        match self.position {
            Position::AfterParameters { depth: tail } => tail == depth,
            Position::AfterColon => true,
            Position::Outside | Position::BeforeParameters => false,
        }
    }

    /// Forgets the signature at the end of a line: the part of a signature
    /// after its parameter list never spans one.
    pub(crate) fn end_line(&mut self) {
        self.position = Position::Outside;
    }
}
