// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The indexes along a written path run left to right, and each names the
//! slot it held when it ran. A later index of the same path that writes the
//! binding an earlier one reads — `a[j][bump(out j)]` — leaves the earlier index
//! as it was, whether the path is an assignment's target, an `out` argument
//! or the receiver of a method that writes it. The write lands in the
//! collection the path names, never in a copy of it.

use super::utils::*;

/// `bump` sets its `out` argument to 1 and returns 0; `far` sets it to 5,
/// past the end of every collection below, and returns 0; `set` writes 9
/// into its `out` argument.
const HELPERS: &str = r#"
use system.io
fn bump(j out int) int
    j = 1
    return 0

fn far(j out int) int
    j = 5
    return 0

fn set(x out int)
    x = 9
"#;

/// Runs `body` as `main` after the imports `uses` and the helpers.
fn assert_prints(uses: &str, body: &str, expected: &str) {
    assert_program(uses, &format!("fn main()\n{body}"), expected);
}

/// Runs `program` after the imports `uses` and the helpers.
fn assert_program(uses: &str, program: &str, expected: &str) {
    assert_heap_guard_output(&format!("{uses}\n{HELPERS}\n{program}"), expected);
}

const LIST: &str = "use system.collections.list";
const MAP: &str = "use system.collections.list\nuse system.collections.map";

#[test]
fn an_assignment_stores_into_the_row_its_first_index_named() {
    assert_prints(
        LIST,
        r#"
    var a = List([List([0, 0]), List([5, 5])])
    var j = 0
    a[j][bump(out j)] = 4
    println(f"<{a[0][0]} {a[1][0]} {j}>")
"#,
        "<4 5 1>",
    );
}

#[test]
fn a_compound_assignment_updates_the_row_its_first_index_named() {
    assert_prints(
        LIST,
        r#"
    var a = List([List([1, 0]), List([5, 5])])
    var j = 0
    a[j][bump(out j)] += 4
    println(f"<{a[0][0]} {a[1][0]}>")
"#,
        "<5 5>",
    );
}

#[test]
fn an_out_argument_is_the_slot_in_the_row_its_first_index_named() {
    assert_prints(
        LIST,
        r#"
    var a = List([List([0, 0]), List([5, 5])])
    var j = 0
    set(out a[j][bump(out j)])
    println(f"<{a[0][0]} {a[1][0]}>")
"#,
        "<9 5>",
    );
}

#[test]
fn a_writing_method_writes_the_receiver_in_the_row_its_first_index_named() {
    assert_prints(
        LIST,
        r#"
    var c = List([List([List([1])]), List([List([2])])])
    var j = 0
    c[j][bump(out j)].push(7)
    println(f"<{c[0][0].length()} {c[1][0].length()}>")
"#,
        "<2 1>",
    );
}

#[test]
fn a_read_of_the_same_path_reads_the_row_its_first_index_named() {
    assert_prints(
        LIST,
        r#"
    let a = List([List([3, 0]), List([5, 5])])
    var j = 0
    println(f"<{a[j][bump(out j)]}>")
"#,
        "<3>",
    );
}

#[test]
fn an_assignment_stores_under_the_key_its_first_index_named() {
    assert_prints(
        MAP,
        r#"
    var m = Map<int, List<int>>()
    m[0] = List([0, 0])
    m[1] = List([5, 5])
    var k = 0
    m[k][bump(out k)] = 4
    println(f"<{m[0][0]} {m[1][0]}>")
"#,
        "<4 5>",
    );
}

#[test]
fn a_writing_method_writes_the_receiver_under_the_key_its_first_index_named() {
    assert_prints(
        MAP,
        r#"
    var m = Map<int, List<List<int>>>()
    m[0] = List([List([1])])
    m[1] = List([List([2])])
    var k = 0
    m[k][bump(out k)].push(7)
    println(f"<{m[0][0].length()} {m[1][0].length()}>")
"#,
        "<2 1>",
    );
}

#[test]
fn an_array_row_index_moved_past_the_end_by_a_later_index_still_stores_in_range() {
    assert_prints(
        "",
        r#"
    var a = [[0, 0], [5, 5]]
    var j = 0
    a[j][far(out j) + 1] = 4
    println(f"<{a[0][1]} {a[1][1]} {j}>")
"#,
        "<4 5 5>",
    );
}

#[test]
fn a_shared_row_is_copied_and_the_original_left_unwritten() {
    assert_prints(
        LIST,
        r#"
    var a = List([List([0, 0]), List([5, 5])])
    let before = a
    var j = 0
    a[j][bump(out j)] = 4
    println(f"<{a[0][0]} {before[0][0]} {a[1][0]}>")
"#,
        "<4 0 5>",
    );
}

#[test]
fn every_index_of_a_three_step_path_names_the_slot_it_held_when_it_ran() {
    assert_prints(
        LIST,
        r#"
    var a = List([List([List([0, 0]), List([0, 0])]), List([List([5, 5]), List([5, 5])])])
    var j = 0
    var k = 0
    a[j][k][bump(out j) + bump(out k)] = 4
    println(f"<{a[0][0][0]} {a[1][1][0]}>")
"#,
        "<4 5>",
    );
}

#[test]
fn a_string_key_a_later_index_replaces_is_held_and_released_once() {
    assert_program(
        MAP,
        r#"
fn grow(s out String) int
    s = "bb"
    return 0

fn main()
    var m = Map<String, List<int>>()
    m["a"] = List([0, 0])
    m["bb"] = List([5, 5])
    var s = "a"
    m[s][grow(out s)] = 4
    println(f"<{m['a'][0]} {m['bb'][0]} {s}>")
"#,
        "<4 5 bb>",
    );
}

#[test]
fn a_field_index_a_later_index_writes_names_the_row_it_held() {
    assert_program(
        LIST,
        r#"
struct Grid
    rows List<List<int>>
    i int

fn main()
    var g = Grid(rows: List([List([0, 0]), List([5, 5])]), i: 0)
    g.rows[g.i][bump(out g.i)] = 4
    println(f"<{g.rows[0][0]} {g.rows[1][0]} {g.i}>")
"#,
        "<4 5 1>",
    );
}
