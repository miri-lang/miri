// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The escape sequences a string literal may contain.
//!
//! One table answers both questions about a backslash in a string: the lexer
//! asks whether the character after it starts an escape, and refuses the
//! literal when it does not; the parser asks which character the escape
//! stands for. A regex literal is not read here, because its escapes belong to
//! the pattern.

use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};

/// Each escape, as the character written after the backslash, beside the
/// character it stands for. `\{` and `\}` write a brace an f-string would
/// otherwise read as an interpolation delimiter.
pub const KNOWN_ESCAPES: &[(char, char)] = &[
    ('n', '\n'),
    ('t', '\t'),
    ('r', '\r'),
    ('\\', '\\'),
    ('0', '\0'),
    ('\'', '\''),
    ('"', '"'),
    ('{', '{'),
    ('}', '}'),
];

/// The character the escape written as `\written` stands for, or `None` when
/// `written` starts no escape.
pub fn escaped_char(written: char) -> Option<char> {
    KNOWN_ESCAPES
        .iter()
        .find(|(escape, _)| *escape == written)
        .map(|(_, meaning)| *meaning)
}

/// The first backslash in `text` whose next character starts no escape, as
/// its byte offset in `text` and that character.
///
/// `text` is a literal's body without its quotes. A trailing backslash with
/// nothing after it cannot occur in a lexed literal, since it would have
/// escaped the closing quote, and is not reported.
pub fn first_unknown_escape(text: &str) -> Option<(usize, char)> {
    let mut chars = text.char_indices();
    while let Some((offset, ch)) = chars.next() {
        if ch != '\\' {
            continue;
        }
        match chars.next() {
            Some((_, written)) if escaped_char(written).is_none() => {
                return Some((offset, written));
            }
            Some(_) | None => {}
        }
    }
    None
}

/// Refuses `text`, a literal's body starting at byte `text_start` of the
/// source, at its first unknown escape. The error spans the backslash and the
/// character after it.
pub(crate) fn refuse_unknown_escape(text: &str, text_start: usize) -> Result<(), SyntaxError> {
    match first_unknown_escape(text) {
        Some((offset, escape)) => {
            let start = text_start + offset;
            let end = start + '\\'.len_utf8() + escape.len_utf8();
            Err(SyntaxError::new(
                SyntaxErrorKind::UnknownEscape { escape },
                Span::new(start, end),
            ))
        }
        None => Ok(()),
    }
}
