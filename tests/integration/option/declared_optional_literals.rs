// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A collection literal mixing bare values and `None`, written where an
//! optional element type is declared, holds that optional: each bare value is
//! stored as `Some`. A leading `None` holds the optional a later element
//! names, declared or not.

use super::utils::*;

#[test]
fn an_array_declared_optional_lifts_its_bare_elements() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [int?; 3] = [1, None, 3]
    println(f"{xs[0]} {xs[1]} {xs[2]}")
"#,
        "Some(1) None Some(3)",
    );
}

#[test]
fn a_list_constructor_naming_an_optional_lifts_its_bare_elements() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs = List<int?>([None, 2, 3])
    println(f"{xs[0]} {xs[1]} {xs.length()}")
"#,
        "None Some(2) 3",
    );
}

#[test]
fn a_list_binding_declared_optional_lifts_its_bare_strings() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs [String?] = List(["a" + "b", None])
    println(f"{xs[0]} {xs[1]}")
"#,
        "Some(ab) None",
    );
}

#[test]
fn an_undeclared_literal_mixing_none_and_values_is_still_refused() {
    assert_compiler_error(
        r#"
fn main()
    let xs = [1, None, 3]
    println(f"{xs[0]}")
"#,
        "Array elements must have the same type",
    );
}

#[test]
fn a_list_constructor_naming_an_optional_takes_a_leading_none() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs = List<int?>([None, Some(5), None])
    println(f"{xs[0]} {xs[1]} {xs[2]} {xs.length()}")
"#,
        "None Some(5) None 3",
    );
}

#[test]
fn a_list_binding_declared_optional_takes_a_leading_none() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs [int?] = List([None, Some(5)])
    println(f"{xs[0]} {xs[1]}")
"#,
        "None Some(5)",
    );
}

#[test]
fn a_list_of_optional_strings_takes_a_leading_none() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs = List<String?>([None, Some("a" + "b"), None])
    for x in xs
        match x
            Some(s): println(s)
            None: println("none")
"#,
        "none\nab\nnone",
    );
}

#[test]
fn an_undeclared_literal_takes_its_element_type_past_a_leading_none() {
    assert_runs_with_output(
        r#"
fn main()
    let xs = [None, None, Some(7)]
    let ys [int?; 3] = xs
    println(f"{ys[0]} {ys[2]}")
"#,
        "None Some(7)",
    );
}

#[test]
fn a_leading_none_beside_a_bare_value_names_a_repair_that_applies() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let xs = [None, 5]
    println(f"{xs[0]}")
"#,
        "MER_TYP_039",
        "let xs = [None, 5]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(!help.contains("void"), "the help names no `void?`: {help}");
    assert!(
        help.contains("Some(..)"),
        "the help wraps the value: {help}"
    );
}
