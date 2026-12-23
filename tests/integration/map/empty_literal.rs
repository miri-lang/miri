// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An empty map literal holds what the location it is stored at declares.
//!
//! `{}` names no key and no value, so the map it builds takes both from where
//! it is stored: the width of its slots, how it matches a key and how it
//! releases an entry. Each test stores the literal at one kind of location,
//! writes the same text under two separately built keys, and reads it back: a
//! map built at any other type keeps both, finds neither, or releases an entry
//! it still lends.

use super::utils::*;

/// Writes `second` over `first` in the map named `m` and prints what it holds.
const WRITE_TWICE: &str = r#"
    m.set("x" + "y", "fir" + "st")
    m.set("x" + "y", "sec" + "ond")
    let got = m.get("x" + "y") ?? "missing"
    println(f"{m.length()} {got}")
"#;

/// Runs a `main` whose `setup` leaves a `Map<String, String>` named `m`, after
/// `declarations`, and checks that `m` matches its keys by their text.
fn assert_matches_keys_by_text(declarations: &str, setup: &str) {
    assert_runs_with_output(
        &format!("use system.io\n{declarations}\nfn main()\n{setup}{WRITE_TWICE}"),
        "1 second",
    );
}

#[test]
fn test_a_payload_bound_from_an_empty_literal_map_is_released_once() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var m Map<String, String> = {}
    m["a"] = "x" + "y"
    if let Some(l) = m.get("a")
        println(l)
    println("end")
"#,
        "xy\nend",
    );
}

#[test]
fn test_a_list_payload_matched_from_an_empty_literal_map_is_released_once() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    var m Map<String, List<int>> = {}
    m["a"] = List([1, 2])
    let held = m.get("a")
    match held
        Some(l): println(f"{l.length()}")
        None: println("missing")
    println("end")
"#,
        "2\nend",
    );
}

#[test]
fn test_an_empty_literal_at_a_declared_variable() {
    assert_matches_keys_by_text("", "    var m Map<String, String> = {}");
}

#[test]
fn test_an_empty_literal_assigned_to_a_variable() {
    assert_matches_keys_by_text(
        "",
        "    var m = {\"q\": \"r\" + \"s\"}\n    println(f\"{m.length()}\")\n    m = {}",
    );
}

#[test]
fn test_an_empty_literal_returned() {
    assert_matches_keys_by_text(
        "fn make() Map<String, String>\n    return {}\n",
        "    var m = make()",
    );
}

#[test]
fn test_an_empty_literal_as_a_one_line_body() {
    assert_matches_keys_by_text("fn make() Map<String, String>: {}\n", "    var m = make()");
}

#[test]
fn test_an_empty_literal_returned_by_a_lambda() {
    assert_matches_keys_by_text(
        "",
        "    let make = fn() Map<String, String>: {}\n    var m = make()",
    );
}

#[test]
fn test_an_empty_literal_passed_to_a_call() {
    assert_matches_keys_by_text(
        "fn same(m Map<String, String>) Map<String, String>: m\n",
        "    var m = same({})",
    );
}

#[test]
fn test_an_empty_literal_as_a_default_argument() {
    assert_matches_keys_by_text(
        "fn same(m Map<String, String> = {}) Map<String, String>: m\n",
        "    var m = same()",
    );
}

#[test]
fn test_an_empty_literal_at_a_constructor_field() {
    assert_matches_keys_by_text(
        "class Box\n    public var v Map<String, String>\n",
        "    let b = Box(v: {})\n    var m = b.v",
    );
}

#[test]
fn test_an_empty_literal_as_a_field_default() {
    assert_matches_keys_by_text(
        "class Box\n    public var v Map<String, String> = {}\n",
        "    let b = Box()\n    var m = b.v",
    );
}

#[test]
fn test_an_empty_literal_assigned_to_a_field() {
    assert_matches_keys_by_text(
        "class Box\n    public var v Map<String, String>\n    fn init()\n        self.v = {}\n",
        "    let b = Box()\n    var m = b.v",
    );
}

#[test]
fn test_an_empty_literal_at_an_optional() {
    assert_matches_keys_by_text(
        "",
        "    let o Map<String, String>? = {}\n    var m = o ?? {\"q\": \"r\"}",
    );
}

#[test]
fn test_an_empty_literal_wrapped_in_some() {
    assert_matches_keys_by_text(
        "",
        "    let o Map<String, String>? = Some({})\n    var m = o ?? {\"q\": \"r\"}",
    );
}

#[test]
fn test_an_empty_literal_in_place_of_a_missing_value() {
    assert_matches_keys_by_text(
        "fn none() Map<String, String>?: None\n",
        "    var m = none() ?? {}",
    );
}

#[test]
fn test_an_empty_literal_on_either_branch() {
    let declarations = "fn pick(c bool) Map<String, String>: {} if c else {\"q\": \"r\"}\n\
                        fn other(c bool) Map<String, String>: {\"q\": \"r\"} if c else {}\n";
    assert_matches_keys_by_text(declarations, "    var m = pick(true)");
    assert_matches_keys_by_text(declarations, "    var m = other(false)");
}

#[test]
fn test_an_empty_literal_beside_a_branch_that_names_its_types() {
    assert_matches_keys_by_text(
        "",
        "    let c = 1\n    var m = {} if c == 1 else {\"q\": \"r\"}",
    );
}

#[test]
fn test_an_empty_literal_inside_a_tuple() {
    assert_matches_keys_by_text(
        "",
        "    let t (Map<String, String>, int) = ({}, 1)\n    var m = t.0",
    );
}

#[test]
fn test_an_empty_literal_inside_an_array() {
    assert_matches_keys_by_text(
        "",
        "    let t [Map<String, String>; 1] = [{}]\n    var m = t[0]",
    );
}

#[test]
fn test_an_empty_literal_beside_a_filled_one_in_an_array() {
    assert_matches_keys_by_text("", "    let t = [{}, {\"q\": \"r\"}]\n    var m = t[0]");
}

#[test]
fn test_an_empty_literal_as_the_value_of_a_map() {
    assert_matches_keys_by_text(
        "",
        "    let t Map<int, Map<String, String>> = {1: {}}\n    var m = t[1]",
    );
}

#[test]
fn test_an_empty_literal_stored_at_an_index() {
    assert_matches_keys_by_text(
        "",
        "    var t Map<int, Map<String, String>> = {1: {\"q\": \"r\"}}\n    t[2] = {}\n    var m = t[2]",
    );
}

#[test]
fn test_an_empty_literal_pushed_onto_a_list() {
    assert_matches_keys_by_text(
        "use system.collections.list\n",
        "    var l = List<Map<String, String>>()\n    l.push({})\n    var m = l[0]",
    );
}

#[test]
fn test_an_empty_literal_beside_the_argument_that_binds_the_parameter() {
    assert_matches_keys_by_text(
        "fn second<T>(_a T, b T) T: b\n",
        "    var m = second({\"q\": \"r\"}, {})",
    );
}

#[test]
fn test_an_empty_literal_handed_to_the_map_constructor() {
    assert_matches_keys_by_text(
        "use system.collections.map\n",
        "    var m = Map<String, String>({})",
    );
}

/// A binding written without a type is built at the type its first use names.
#[test]
fn test_an_empty_literal_in_a_binding_takes_the_type_it_is_read_at() {
    assert_matches_keys_by_text("", "    let e = {}\n    var m Map<String, String> = e");
}

#[test]
fn test_an_empty_literal_in_a_binding_takes_the_type_first_stored_into_it() {
    assert_matches_keys_by_text("", "    var m = {}");
}

/// Two uses cannot both name the type of one block.
#[test]
fn test_a_binding_read_at_two_map_types_is_refused() {
    assert_compiler_error(
        r#"
use system.io

fn texts(m Map<String, String>) int: m.length()
fn counts(m Map<String, int>) int: m.length()

fn main()
    let e = {}
    println(f"{texts(e)} {counts(e)}")
"#,
        "Map<String, String>",
    );
}

/// Nothing ever names what it holds, and nothing needs to.
#[test]
fn test_an_empty_literal_nothing_gives_a_type_is_an_empty_map() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let e = {}
    println(f"{e.length()} {e.is_empty()}")
    println(f"{({'a': 1}) == {}}")
"#,
        "0 true\nfalse",
    );
}

#[test]
fn test_an_empty_literal_is_built_at_the_declared_slot_widths() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var wide Map<int, i128> = {}
    wide.set(1, 170141183460469231731687303715884105727)
    wide.set(2, 5)
    let kept = wide[1] == 170141183460469231731687303715884105727
    println(f"{kept} {wide[2] == 5}")
    var narrow Map<i8, f32> = {}
    narrow.set(1, 1.5)
    narrow.set(2, 2.5)
    println(f"{narrow[1]} {narrow[2]} {narrow.length()}")
"#,
        "true true\n1.5 2.5 2",
    );
}

#[test]
fn test_an_empty_literal_holds_two_word_values_stored_at_an_index() {
    assert_runs_with_output(
        r#"
use system.io

enum Color
    Red
    Green(int)

fn main()
    var pairs Map<String, (int, int)> = {}
    pairs["k"] = (1, 2)
    let pair = pairs["k"]
    println(f"{pairs.length()} {pair.0} {pair.1}")
    var counts {String: int?} = {}
    counts["some"] = 10
    counts["none"] = None
    println(f"{counts.length()} {counts['some'] ?? -1} {counts['none'] ?? -1}")
    var ratios Map<String, float?> = {}
    ratios["k"] = Some(2.5)
    println(f"{ratios['k'] ?? 0.0}")
    var colors Map<String, Color?> = {}
    colors["k"] = Color.Green(7)
    colors["r"] = Color.Red
    match colors["k"]
        Some(Color.Green(n)): println(f"green {n} {colors.length()}")
        _: println("other")
"#,
        "1 1 2\n2 10 -1\n2.5\ngreen 7 2",
    );
}

#[test]
fn test_an_empty_literal_holds_two_word_keys() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var names Map<(int, int), String> = {}
    names[(3, 4)] = "a" + "b"
    names[(3, 4)] = "c" + "d"
    names[(4, 3)] = "e"
    println(f"{names.length()} {names[(3, 4)]} {names.contains_key((4, 3))}")
"#,
        "2 cd true",
    );
}

#[test]
fn test_a_key_an_empty_literal_map_refuses() {
    assert_compiler_error(
        r#"
fn main()
    var m Map<String, int> = {}
    m.set(1, 1)
"#,
        "expected String, got int",
    );
}

/// What such a loop builds out of its entry, a tuple, an array or one nested
/// in another, compiles as the entry does.
#[test]
fn test_a_loop_over_an_empty_literal_builds_from_its_entry() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let e = {}
    for k, v in e
        let _pair = (k, v)
        let _nested = ((k, v), 1)
        let _keys = [k]
        let _grid = [[k]]
        println("an entry")
    println("end")
"#,
        "end",
    );
}

#[test]
fn test_a_loop_over_an_empty_literal_nothing_gives_a_type_never_runs() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let e = {}
    for _ in e
        println("a key")
    for k, _v in e
        let _kept = k
        println("an entry")
    println("end")
"#,
        "end",
    );
}
