// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `match` or `if` whose first branch yields a bare `None` takes the
//! optional a later branch names, whatever the branch order: the `None` is
//! that optional's absent value, never a `void?` the other branches must
//! match.

use super::utils::*;

#[test]
fn a_match_tail_starting_with_none_returns_the_optional_a_later_arm_names() {
    assert_heap_guard_output(
        r#"
fn first_or_none(flag bool, value int) int?
    match flag
        false: None
        true: Some(value)

fn main()
    println(f"{first_or_none(true, 2) ?? 0} {first_or_none(false, 2) ?? 0}")
"#,
        "2 0",
    );
}

#[test]
fn a_returned_match_starting_with_none_returns_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn half(value int) int?
    return match value % 2
        1: None
        _: Some(value / 2)

fn main()
    println(f"{half(8) ?? -1} {half(7) ?? -1}")
"#,
        "4 -1",
    );
}

#[test]
fn a_bound_match_starting_with_none_holds_the_optional_with_and_without_a_declaration() {
    assert_heap_guard_output(
        r#"
fn main()
    let flag = true
    let declared int? = match flag
        false: None
        true: Some(3)
    let inferred = match flag
        false: None
        true: Some(4)
    println(f"{declared ?? 0} {inferred ?? 0} {inferred}")
"#,
        "3 4 Some(4)",
    );
}

#[test]
fn several_none_arms_before_a_some_hold_its_optional() {
    assert_heap_guard_output(
        r#"
fn describe(n int) String?
    match n
        0: None
        1: None
        _: Some(f"n={n}")

fn main()
    let dash = "-"
    println(f"{describe(0) ?? dash} {describe(1) ?? dash} {describe(5) ?? dash}")
"#,
        "- - n=5",
    );
}

#[test]
fn a_generic_match_starting_with_none_returns_the_parameter_optional() {
    assert_heap_guard_output(
        r#"
fn keep<T>(flag bool, value T) T?
    match flag
        false: None
        true: Some(value)

fn kept<T>(flag bool, value T) T?
    match flag
        true: Some(value)
        false: None

fn main()
    let s = keep(true, "a" + "b")
    let n = keep(false, 7)
    let t = kept(true, "c" + "d")
    let m = kept(false, 8)
    let dash = "-"
    println(f"{s ?? dash} {n ?? 0} {t ?? dash} {m ?? 0}")
"#,
        "ab 0 cd 0",
    );
}

#[test]
fn a_match_on_an_optional_starting_with_none_maps_its_payload() {
    assert_heap_guard_output(
        r#"
fn doubled(x int?) int?
    match x
        None: None
        Some(v): Some(v * 2)

fn main()
    println(f"{doubled(Some(21)) ?? 0} {doubled(None) ?? 0}")
"#,
        "42 0",
    );
}

#[test]
fn an_if_expression_starting_with_none_holds_the_optional_its_else_names() {
    assert_heap_guard_output(
        r#"
fn main()
    let flag = false
    let x = if flag: None else: Some(3)
    let y int? = if flag: None else: Some(4)
    let s = if flag: None else: Some("a" + "b")
    let dash = "-"
    println(f"{x ?? 0} {y ?? 0} {s ?? dash}")
"#,
        "3 4 ab",
    );
}

#[test]
fn a_none_arm_beside_a_bare_value_names_a_repair_that_applies() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let flag = true
    let x = match flag
        false: None
        true: 5
    println(f"{x}")
"#,
        "MER_TYP_002",
        "false: None",
    );
    assert!(
        diagnostic.message.contains("None"),
        "the refusal spells the bare `None` as written: {}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        !help.contains("void") && !diagnostic.message.contains("void"),
        "the refusal names no `void?`: {} / {help}",
        diagnostic.message
    );
    assert!(
        help.contains("Some(..)"),
        "the help wraps the value: {help}"
    );
}

#[test]
fn a_leading_none_holds_a_counted_payload_a_nested_if_or_an_inner_optional() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Box
    var label String
    fn init(label String)
        self.label = label

fn pick(n int) Box?
    match n
        0: None
        1:
            let b = Box("one" + "!")
            if n > 5
                None
            else
                Some(b)
        _: Some(Box(f"n{n}"))

fn nested(flag bool) Option<int?>
    match flag
        true: None
        false: Some(Some(1))

fn from_variable(flag bool) String?
    let none = None
    match flag
        true: none
        false: Some("x" + "y")

fn main()
    let dash = "-"
    let fallback = Box(dash)
    println(f"{(pick(0) ?? fallback).label} {(pick(1) ?? fallback).label} {(pick(7) ?? fallback).label}")
    println(f"{nested(true)} {nested(false)}")
    println(f"{from_variable(true) ?? dash} {from_variable(false) ?? dash}")
    let xs = List([1, 2, 3])
    let found = match xs.length()
        0: None
        _: Some(xs)
    println(f"{(found ?? List<int>()).length()}")
"#,
        "- one! n7\nNone Some(Some(1))\n- xy\n3",
    );
}

#[test]
fn an_if_expression_with_none_beside_a_bare_value_names_a_repair_that_applies() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let flag = true
    let z = if flag: None else: "s"
    println(f"{z}")
"#,
        "MER_TYP_002",
        "let z = if flag",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        diagnostic.message.contains("got None") && !help.contains("void"),
        "the refusal spells `None` and names no `void?`: {} / {help}",
        diagnostic.message
    );
    assert!(
        help.contains("Some(..)") && help.contains("`String?`"),
        "the help wraps the other value and names the optional it makes: {help}"
    );
}
