// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A declared type reaches every literal nested in the literal it is written
//! for: each inner collection, map value and tuple position is built at the
//! type declared for it, so an optional declared below the top lifts the bare
//! values written there as it does at the top.

use super::utils::*;

#[test]
fn a_declared_inner_optional_lifts_a_bare_value_beside_a_some() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [[int?; 1]; 2] = [[Some(1)], [5]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "Some(1) Some(5)",
    );
}

#[test]
fn a_declared_inner_optional_lifts_a_bare_value_beside_a_none() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [[int?; 1]; 2] = [[None], [5]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(5)",
    );
}

#[test]
fn a_declared_inner_optional_lifts_bare_strings_beside_a_none() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [[String?; 1]; 2] = [[None], ["a" + "b"]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(ab)",
    );
}

#[test]
fn a_declared_inner_optional_lifts_bare_strings_beside_a_some() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [[String?; 1]; 2] = [[Some("c" + "d")], ["e" + "f"]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "Some(cd) Some(ef)",
    );
}

#[test]
fn a_declared_optional_two_levels_down_lifts_its_bare_values() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [[[String?; 1]; 2]; 1] = [[["g" + "h"], [None]]]
    println(f"{xs[0][0][0]} {xs[0][1][0]}")
"#,
        "Some(gh) None",
    );
}

#[test]
fn a_declared_inner_list_of_optionals_lifts_its_bare_values() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs [[String?]] = List([List(["i" + "j"]), List([None])])
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "Some(ij) None",
    );
}

#[test]
fn a_declared_optional_map_value_lifts_a_bare_value() {
    assert_heap_guard_output(
        r#"
use system.collections.map

fn main()
    let m Map<String, String?> = {"a": "k" + "l", "b": None}
    let a = m.get("a")
    let b = m.get("b")
    println(f"{a} {b}")
"#,
        "Some(Some(kl)) Some(None)",
    );
}

#[test]
fn a_declared_map_value_holding_an_optional_lifts_its_bare_values() {
    assert_heap_guard_output(
        r#"
use system.collections.map

fn main()
    let m Map<String, [String?; 1]> = {"a": ["m" + "n"], "b": [None]}
    match m.get("a")
        Some(a): println(f"{a[0]}")
        None: println("missing")
    match m.get("b")
        Some(b): println(f"{b[0]}")
        None: println("missing")
"#,
        "Some(mn)\nNone",
    );
}

#[test]
fn a_declared_map_element_lifts_its_bare_values() {
    assert_heap_guard_output(
        r#"
use system.collections.map

fn main()
    let xs [Map<String, String?>; 2] = [{"a": "o" + "p"}, {"b": None}]
    let a = xs[0].get("a")
    let b = xs[1].get("b")
    println(f"{a} {b}")
"#,
        "Some(Some(op)) Some(None)",
    );
}

#[test]
fn a_declared_optional_tuple_position_lifts_a_bare_value() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [(int, String?); 2] = [(1, "q" + "r"), (2, None)]
    println(f"{xs[0].1} {xs[1].1}")
"#,
        "Some(qr) None",
    );
}

#[test]
fn a_declared_tuple_position_holding_an_optional_lifts_its_bare_values() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [(int, [String?; 1]); 2] = [(1, ["s" + "t"]), (2, [None])]
    println(f"{xs[0].1[0]} {xs[1].1[0]}")
"#,
        "Some(st) None",
    );
}

#[test]
fn a_declared_optional_reaches_the_branches_of_an_if() {
    assert_heap_guard_output(
        r#"
fn main()
    let c = true
    let xs [[String?; 1]; 2] = if c: [["a" + "b"], [None]] else: [[None], ["c" + "d"]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "Some(ab) None",
    );
}

#[test]
fn a_literal_an_index_reads_is_built_at_its_own_type() {
    assert_runs_with_output(
        r#"
fn main()
    let grid [[int?; 2]; 2] = [[1, 2], [3, None]]
    let rows [[int?; 2]; 2] = [grid[[1, 0][0]], [5, None]]
    println(f"{rows[0][1]} {rows[1][0]}")
"#,
        "None Some(5)",
    );
}

#[test]
fn an_undeclared_inner_some_beside_a_value_it_cannot_hold_is_refused() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let xs = [[Some(1)], ["a"]]
    println(f"{xs[0][0]}")
"#,
        "MER_TYP_039",
        "let xs = [[Some(1)], [\"a\"]]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("`Array<int?, 1>`") && help.contains("declare the collection's element type"),
        "the help names the element type and offers to declare it: {help}"
    );
}

#[test]
fn an_inner_value_the_declared_optional_does_not_hold_is_refused() {
    assert_compiler_error(
        r#"
fn main()
    let xs [[int?; 1]; 2] = [["a"], [5]]
    println(f"{xs[0][0]}")
"#,
        "must have the same type",
    );
}
