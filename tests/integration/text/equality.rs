// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A regex match is a value: two matches are equal when they cover the same
//! span with the same text.

use super::super::utils::*;

#[test]
fn matches_covering_the_same_span_and_text_are_equal() {
    assert_runs_with_output(
        r#"
use system.text
use system.collections.set

fn main()
    let first = re"[0-9]+".find_all("a12b34")
    let again = re"[0-9]+".find_all("a12b34")
    println(f"{first[0] == again[0]} {first[0] == first[1]}")
    println(f"{first[0].hash() == again[0].hash()}")
    var seen = Set<Match>()
    seen.add(first[0])
    seen.add(again[0])
    seen.add(first[1])
    println(f"{seen.length()}")
"#,
        "true false\ntrue\n2",
    );
}

#[test]
fn matches_of_the_same_text_at_different_places_are_unequal() {
    assert_runs_with_output(
        r#"
use system.text

fn main()
    let found = re"ab".find_all("ab-ab")
    println(f"{found[0].text() == found[1].text()} {found[0] == found[1]}")
"#,
        "true false",
    );
}
