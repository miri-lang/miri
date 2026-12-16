// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A list built from an empty literal holds what the location it is stored at
//! declares: `List([])` names no element, so the slot width and how an element
//! is matched and released come from there.

use super::utils::*;

#[test]
fn test_a_list_from_an_empty_literal_is_built_at_the_declared_element_width() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    var wide List<i128> = List([])
    wide.push(170141183460469231731687303715884105727)
    wide.push(3)
    let kept = wide[0] == 170141183460469231731687303715884105727
    println(f"{kept} {wide[1] == 3}")
    var narrow List<i8> = List([])
    narrow.push(1)
    narrow.push(-2)
    println(f"{narrow[0]} {narrow[1]}")
"#,
        "true true\n1 -2",
    );
}

#[test]
fn test_a_list_from_an_empty_literal_releases_and_matches_its_strings() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    var words List<String> = List([])
    words.push("a" + "b")
    var copied = words
    copied.push("c" + "d")
    println(f"{words.length()} {copied.length()} {words.contains('a' + 'b')}")
"#,
        "1 2 true",
    );
}

#[test]
fn test_a_list_from_an_empty_literal_takes_the_type_first_stored_into_it() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    var words = List([])
    words.push("a" + "b")
    println(f"{words.length()} {words[0]}")
"#,
        "1 ab",
    );
}

#[test]
fn test_a_list_from_an_empty_literal_nothing_gives_a_type_is_an_empty_list() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    let none = List([])
    for _ in none
        println("an element")
    println(f"{none.length()}")
"#,
        "0",
    );
}
