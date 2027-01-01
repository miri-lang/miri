// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The pieces of a string, one at a time: what `pieces` and `lines` walk.
//!
//! `split` builds a list of every piece at once, so the whole of a large text
//! is held twice. These functions let the stdlib count the pieces once and read
//! them by position instead, one new string at a time. The position a walk has
//! got to is remembered beside the value read ([`super::piece_walk`]), so a
//! front-to-back walk scans the text once and reading a piece writes nothing.
//!
//! The pieces are exactly `split`'s: an empty separator yields the characters,
//! and a text without the separator is one piece. Lines are the pieces between
//! `"\n"`s, less one `"\r"` before the `"\n"`, and a text's final `"\n"` ends
//! its last line rather than starting an empty one.

use super::piece_walk::{self, Place};
use super::{deref_as_str, new_string_of_ascii, MiriString};
use crate::guard;

/// How many pieces `split` would cut `s` into at `separator`.
///
/// An empty separator cuts between characters, so an empty text has none;
/// any other separator leaves one more piece than it has occurrences.
///
/// # Safety
/// `s` and `separator` are each null or a valid `MiriString`.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_string_piece_count(
    s: *const MiriString,
    separator: *const MiriString,
) -> i64 {
    let (text, sep) = text_and_separator(s, separator);
    let count = match sep.as_bytes() {
        [] => text.chars().count(),
        [byte] => text.bytes().filter(|b| b == byte).count() + 1,
        _ => text.matches(sep).count() + 1,
    };
    count as i64
}

/// How many lines `s` holds: one per `"\n"`, and one more for text after the
/// last `"\n"`. An empty text has no lines.
///
/// # Safety
/// `s` is null or a valid `MiriString`.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_string_line_count(s: *const MiriString) -> i64 {
    guard::guard_check(s as *mut u8);
    let text = deref_as_str(s).as_bytes();
    let newlines = text.iter().filter(|&&b| b == b'\n').count();
    let unterminated = text.last().is_some_and(|&b| b != b'\n');
    (newlines + usize::from(unterminated)) as i64
}

/// A number for one walk over the pieces of a string, which no other walk of
/// the process has: what [`miri_rt_string_piece_at`] and
/// [`miri_rt_string_line_at`] remember a position under. The text and the
/// separator read under one number never change.
#[no_mangle]
pub extern "C" fn miri_rt_string_new_walk() -> i64 {
    piece_walk::new_walk() as i64
}

/// Piece `index` of `s`, cut at `separator`, as a new string, RC = 1; an empty
/// one past the last piece.
///
/// # Safety
/// `s` and `separator` are each null or a valid `MiriString`.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_string_piece_at(
    s: *const MiriString,
    separator: *const MiriString,
    walk: i64,
    index: i64,
) -> *mut MiriString {
    let (text, separator) = text_and_separator(s, separator);
    let (piece, _) = piece_at(text, separator, (walk, index));
    new_piece(piece, s)
}

/// Line `index` of `s`, as a new string, RC = 1. When a `"\n"` ends it, one
/// `"\r"` just before that is not part of the line; a `"\r"` ending the text,
/// with no `"\n"` after it, stays.
///
/// # Safety
/// `s` is null or a valid `MiriString`.
#[no_mangle]
pub unsafe extern "C" fn miri_rt_string_line_at(
    s: *const MiriString,
    walk: i64,
    index: i64,
) -> *mut MiriString {
    guard::guard_check(s as *mut u8);
    let (line, newline_follows) = piece_at(deref_as_str(s), "\n", (walk, index));
    let line = match line.strip_suffix('\r') {
        Some(stripped) if newline_follows => stripped,
        _ => line,
    };
    new_piece(line, s)
}

/// `index` when it is a position among `count` pieces; otherwise ends the
/// program with the index-out-of-bounds error list indexing reports.
#[no_mangle]
pub extern "C" fn miri_rt_string_piece_index(index: i64, count: i64) -> i64 {
    if (0..count).contains(&index) {
        return index;
    }
    // SAFETY: the call only reports the two numbers and ends the process.
    unsafe { crate::array::ffi::miri_rt_array_panic_oob(index, count.max(0) as usize) }
}

/// The text and the separator behind two FFI pointers, null reading as empty.
///
/// # Safety
/// Each pointer is null or a valid `MiriString`.
unsafe fn text_and_separator<'a>(
    s: *const MiriString,
    separator: *const MiriString,
) -> (&'a str, &'a str) {
    guard::guard_check(s as *mut u8);
    guard::guard_check(separator as *mut u8);
    (deref_as_str(s), deref_as_str(separator))
}

/// A new string of `piece`, a part of `source`. Every piece of an ASCII string
/// is ASCII, so none is scanned again.
///
/// # Safety
/// `source` is null or a valid `MiriString`.
unsafe fn new_piece(piece: &str, source: *const MiriString) -> *mut MiriString {
    let ascii = source.is_null() || (*source).ascii;
    new_string_of_ascii(piece, ascii || piece.is_ascii())
}

/// Piece `index` of `text` cut at `separator`, and whether a separator ends
/// it. The scan resumes from the place remembered for `walk`, and the place
/// after the piece is remembered in turn.
fn piece_at<'a>(text: &'a str, separator: &str, (walk, index): (i64, i64)) -> (&'a str, bool) {
    let walk = walk as u64;
    let wanted = index.max(0) as usize;
    let Place { index, mut byte } = piece_walk::resume(walk, wanted);
    for _ in index..wanted {
        let Some(rest) = text.get(byte..) else {
            return ("", false);
        };
        byte += piece_length(rest, separator) + separator.len();
    }
    let Some(rest) = text.get(byte..) else {
        return ("", false);
    };
    let length = piece_length(rest, separator);
    if length == rest.len() {
        piece_walk::finish(walk);
        return (rest, false);
    }
    let next = Place {
        index: wanted + 1,
        byte: byte + length + separator.len(),
    };
    piece_walk::remember(walk, next);
    (&rest[..length], true)
}

/// How many bytes of `rest`, which starts at a piece, that piece holds: up to
/// the next `separator`, or all of it. With an empty separator a piece is one
/// character.
fn piece_length(rest: &str, separator: &str) -> usize {
    let length = match separator.as_bytes() {
        [] => rest.chars().next().map_or(0, char::len_utf8),
        [byte] => rest.bytes().position(|b| b == *byte).unwrap_or(rest.len()),
        _ => rest.find(separator).unwrap_or(rest.len()),
    };
    count_probes(length);
    length
}

#[cfg(test)]
thread_local! {
    static PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts bytes scanned to find a piece, for the tests that hold a full walk
/// to a linear cost.
#[inline]
fn count_probes(_bytes: usize) {
    #[cfg(test)]
    PROBES.with(|probes| probes.set(probes.get() + _bytes));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes scanned on this thread since the last call.
    fn take_probes() -> usize {
        PROBES.with(|probes| probes.replace(0))
    }

    #[test]
    fn a_walk_scans_each_byte_once() {
        let text = "some words of text\n".repeat(10_000);
        let walk = miri_rt_string_new_walk();
        take_probes();
        for index in 0..10_000 {
            let (line, _) = piece_at(&text, "\n", (walk, index));
            assert_eq!(line, "some words of text");
        }
        assert!(take_probes() <= text.len());
    }

    /// Each line starts more walks than positions are remembered and leaves
    /// them half way; the walk over the lines still resumes.
    #[test]
    fn a_walk_scans_each_byte_once_around_abandoned_walks() {
        let text = "a b c\n".repeat(5_000);
        let lines = miri_rt_string_new_walk();
        take_probes();
        for index in 0..5_000 {
            let (line, _) = piece_at(&text, "\n", (lines, index));
            for _ in 0..20 {
                let words = miri_rt_string_new_walk();
                assert_eq!(piece_at(line, " ", (words, 0)).0, "a");
            }
        }
        let inner = 5_000 * 20;
        assert!(take_probes() <= text.len() + inner);
    }

    #[test]
    fn a_lookup_past_the_last_piece_finds_nothing() {
        for (text, separator) in [("a,b", ","), ("", ""), ("hé", "")] {
            let walk = miri_rt_string_new_walk();
            assert_eq!(piece_at(text, separator, (walk, 50)), ("", false));
        }
    }
}
