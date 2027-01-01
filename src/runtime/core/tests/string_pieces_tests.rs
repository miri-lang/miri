// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The runtime half of `pieces` and `lines`: counting the pieces of a string
//! and reading one by position.

use miri_runtime_core::string::*;

unsafe fn make_str(s: &str) -> *mut MiriString {
    miri_rt_string_from_raw(s.as_ptr(), s.len())
}

/// The text of a string the runtime handed over, which it releases.
unsafe fn taken(s: *mut MiriString) -> String {
    let text = (*s).as_str().to_string();
    miri_rt_string_free(s);
    text
}

/// Every piece of `text`, read front to back and then back to front under one
/// walk, which find the same pieces.
unsafe fn walk(text: &str, sep: &str) -> Vec<String> {
    let s = make_str(text);
    let separator = make_str(sep);
    let count = miri_rt_string_piece_count(s, separator);
    let walk = miri_rt_string_new_walk();
    let read = |index| taken(miri_rt_string_piece_at(s, separator, walk, index));
    let pieces: Vec<String> = (0..count).map(read).collect();
    let mut backwards: Vec<String> = (0..count).rev().map(read).collect();
    backwards.reverse();
    assert_eq!(pieces, backwards, "{text:?} by {sep:?}");
    miri_rt_string_free(separator);
    miri_rt_string_free(s);
    pieces
}

#[test]
fn test_walked_pieces_match_split() {
    let cases = [
        ("", ","),
        ("abc", ","),
        ("a,b,", ","),
        (",a,,b", ","),
        ("a::b::::c", "::"),
        ("héllo wörld", " "),
        ("aébéc", "é"),
    ];
    for (text, sep) in cases {
        let expected: Vec<String> = text.split(sep).map(str::to_string).collect();
        assert_eq!(unsafe { walk(text, sep) }, expected, "{text:?} by {sep:?}");
    }
}

#[test]
fn test_an_empty_separator_walks_characters() {
    assert_eq!(unsafe { walk("héy", "") }, ["h", "é", "y"]);
    assert!(unsafe { walk("", "") }.is_empty());
}

#[test]
fn test_line_count_ignores_one_trailing_newline() {
    let cases = [
        ("", 0),
        ("a", 1),
        ("a\n", 1),
        ("a\nb", 2),
        ("\n", 1),
        ("\n\n", 2),
        ("a\r\nb\r\n", 2),
    ];
    for (text, lines) in cases {
        unsafe {
            let s = make_str(text);
            assert_eq!(miri_rt_string_line_count(s), lines, "{text:?}");
            miri_rt_string_free(s);
        }
    }
}

/// Every line of `text`, in order.
unsafe fn lines(text: &str) -> Vec<String> {
    let s = make_str(text);
    let walk = miri_rt_string_new_walk();
    let lines = (0..miri_rt_string_line_count(s))
        .map(|index| taken(miri_rt_string_line_at(s, walk, index)))
        .collect();
    miri_rt_string_free(s);
    lines
}

#[test]
fn test_a_line_drops_one_carriage_return_only_before_a_newline() {
    assert_eq!(unsafe { lines("a\r\nb\r\r\n") }, ["a", "b\r"]);
    assert_eq!(unsafe { lines("a\r") }, ["a\r"]);
    assert_eq!(unsafe { lines("\r\n\n") }, ["", ""]);
}

/// Two walks of one text, and walks of two texts, read side by side.
#[test]
fn test_walks_read_side_by_side_keep_their_own_places() {
    unsafe {
        let (left, right) = (make_str("a,bb,ccc"), make_str("x-y-z"));
        let (comma, dash) = (make_str(","), make_str("-"));
        let walks = [(); 3].map(|()| miri_rt_string_new_walk());
        for index in 0..3 {
            let ahead = taken(miri_rt_string_piece_at(left, comma, walks[0], index));
            let behind = taken(miri_rt_string_piece_at(left, comma, walks[1], 2 - index));
            let other = taken(miri_rt_string_piece_at(right, dash, walks[2], index));
            let at = index as usize;
            assert_eq!(ahead, ["a", "bb", "ccc"][at]);
            assert_eq!(behind, ["ccc", "bb", "a"][at]);
            assert_eq!(other, ["x", "y", "z"][at]);
        }
        for s in [left, right, comma, dash] {
            miri_rt_string_free(s);
        }
    }
}

#[test]
fn test_a_piece_past_the_last_is_empty() {
    unsafe {
        let s = make_str("é,b");
        let comma = make_str(",");
        let walk = miri_rt_string_new_walk();
        assert_eq!(taken(miri_rt_string_piece_at(s, comma, walk, 9)), "");
        assert_eq!(taken(miri_rt_string_line_at(s, walk, 9)), "");
        miri_rt_string_free(comma);
        miri_rt_string_free(s);
    }
}

#[test]
fn test_an_index_in_range_is_handed_back() {
    assert_eq!(miri_rt_string_piece_index(0, 1), 0);
    assert_eq!(miri_rt_string_piece_index(4, 5), 4);
}
