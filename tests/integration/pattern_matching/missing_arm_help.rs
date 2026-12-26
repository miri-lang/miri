// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A match that leaves a case without an arm says which arm to add, in the
//! rendered report and in the JSON envelope alike, so a reader and an agent
//! are handed the same repair.

use super::utils::*;
use crate::utils::miri_check_json;

const NON_EXHAUSTIVE: &str = "MER_TYP_038";

/// The help `program` reports under the non-exhaustive match code, read from
/// `miri check --format json`.
fn json_help(program: &str) -> String {
    let envelope = miri_check_json(program);
    let diagnostic = (envelope.diagnostics.into_iter())
        .find(|d| d.code.as_deref() == Some(NON_EXHAUSTIVE))
        .unwrap_or_else(|| panic!("a {NON_EXHAUSTIVE} refusal of:\n{program}"));
    let help = diagnostic.help.clone();
    help.unwrap_or_else(|| panic!("the refusal carries a help line: {diagnostic:#?}"))
}

/// Asserts `program` is refused with `help` in both the rendered report and
/// the JSON envelope.
fn assert_help_in_both_outputs(program: &str, help: &str) {
    assert_compiler_error(program, help);
    assert_eq!(json_help(program), help);
}

#[test]
fn a_match_missing_enum_variants_names_each_as_its_pattern_is_written() {
    assert_help_in_both_outputs(
        r#"
enum Color
    Red
    Green
    Blue

fn main()
    let c = Color.Red
    match c
        Color.Red: println("red")
"#,
        "add an arm for 'Color.Blue, Color.Green'; a guarded arm covers nothing, \
         because its guard can fail.",
    );
}

#[test]
fn a_guarded_arm_leaves_its_variant_named_in_the_help() {
    assert_help_in_both_outputs(
        r#"
enum Shape
    Circle(float)
    Square(float)

fn area(s Shape) float
    match s
        Shape.Circle(r) if r > 0.0: r * r
        Shape.Square(w): w * w

fn main()
    println(f"{area(Shape.Square(2.0))}")
"#,
        "add an arm for 'Shape.Circle'; a guarded arm covers nothing, because its guard \
         can fail.",
    );
}

#[test]
fn a_match_missing_none_names_it() {
    assert_help_in_both_outputs(
        r#"
fn main()
    let x int? = 5
    match x
        Some(n): println(f"{n}")
"#,
        "add an arm for 'None'; a guarded arm covers nothing, because its guard can fail.",
    );
}

#[test]
fn a_match_missing_some_names_it() {
    assert_help_in_both_outputs(
        r#"
fn show(o String?) String
    match o
        Some("a"): "is a"
        None: "none"

fn main()
    println(show(Some("b")))
"#,
        "add an arm for 'Some'; a guarded arm covers nothing, because its guard can fail.",
    );
}

#[test]
fn a_match_missing_a_bool_value_names_it() {
    assert_help_in_both_outputs(
        r#"
fn main()
    let b = false
    let q = match b
        true: 10
    print(f"{q}")
"#,
        "add an arm for 'false'; a guarded arm covers nothing, because its guard can fail.",
    );
}

#[test]
fn a_match_on_an_integer_without_a_catch_all_asks_for_one() {
    assert_help_in_both_outputs(
        r#"
fn main()
    let x = 1
    let r = match x
        3: 1
    print(f"{r}")
"#,
        "add a '_' arm for the values the other arms leave out; a guarded arm covers \
         nothing, because its guard can fail.",
    );
}
