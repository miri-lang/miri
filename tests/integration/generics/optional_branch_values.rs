// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A generic function binding an `if` or `match` that yields `Some(item)` or
//! `None` holds a `T?` at every type argument: the `None` names no payload,
//! so it leaves `T` open for the `Some` branch to settle, whichever branch
//! comes first.

use super::utils::*;

/// The types each form is instantiated at: a word-sized scalar, a float, a
/// bool, an inline struct, a counted string and a class.
const TYPES: &str = r#"
struct Point
    x int
    y int

class Box
    var label String
    fn init(label String)
        self.label = label
"#;

/// A `main` calling `form` at every type of [`TYPES`], first so the `Some`
/// branch runs, then at `int` so the `None` branch does.
fn program(form: &str, taken: &str, absent: &str) -> String {
    format!(
        "{TYPES}
{form}

fn main()
    let i = form({taken}, 2) ?? 0
    let f = form({taken}, 2.5) ?? 0.0
    let b = form({taken}, true) ?? false
    let p = form({taken}, Point(x: 1, y: 2)) ?? Point(x: 0, y: 0)
    let dash = \"-\"
    let s = form({taken}, \"a\" + \"b\") ?? dash
    let c = form({taken}, Box(\"c\" + \"d\")) ?? Box(dash)
    let none = form({absent}, 9) ?? 0
    println(f\"{{i}} {{f}} {{b}} {{p.y}} {{s}} {{c.label}} {{none}}\")
"
    )
}

const EXPECTED: &str = "2 2.5 true 2 ab cd 0";

#[test]
fn a_bound_inline_if_yielding_some_or_none_holds_the_parameter_optional() {
    assert_heap_guard_output(
        r#"
fn pick<T>(flag bool, item T) T?
    let picked = if flag: Some(item) else: None
    picked

fn main()
    println(f"{pick(true, 2) ?? 0} {pick(false, 2) ?? 0}")
"#,
        "2 0",
    );
}

#[test]
fn a_bound_if_yielding_some_or_none_holds_the_optional_at_every_type() {
    let form = r#"
fn form<T>(flag bool, item T) T?
    let picked = if flag: Some(item) else: None
    picked
"#;
    assert_heap_guard_output(&program(form, "true", "false"), EXPECTED);
}

#[test]
fn a_bound_if_yielding_none_first_holds_the_optional_at_every_type() {
    let form = r#"
fn form<T>(flag bool, item T) T?
    let picked = if flag: None else: Some(item)
    picked
"#;
    assert_heap_guard_output(&program(form, "false", "true"), EXPECTED);
}

#[test]
fn a_bound_match_yielding_some_or_none_holds_the_optional_at_every_type() {
    let form = r#"
fn form<T>(n int, item T) T?
    let chosen = match n
        0: Some(item)
        _: None
    chosen
"#;
    assert_heap_guard_output(&program(form, "0", "1"), EXPECTED);
}

#[test]
fn a_match_nested_in_an_arm_yielding_some_or_none_holds_the_optional_at_every_type() {
    let form = r#"
fn form<T>(n int, item T) T?
    let found = match n
        0:
            match n == 0
                true: Some(item)
                false: None
        _: None
    found
"#;
    assert_heap_guard_output(&program(form, "0", "1"), EXPECTED);
}
