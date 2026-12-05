// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A bare `None` nested in an inner literal (`[[None], [Some(1)]]`) holds the
//! optional a sibling element names at its position, declared or not, in
//! either order, and is built and released at that optional.

use super::utils::*;

#[test]
fn a_declared_nested_literal_takes_an_inner_none() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [[int?; 1]; 2] = [[None], [Some(1)]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(1)",
    );
}

#[test]
fn an_undeclared_nested_literal_takes_an_inner_none_before_a_some() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [[None], [Some("a" + "b")]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(ab)",
    );
}

#[test]
fn an_undeclared_nested_literal_takes_an_inner_none_after_a_some() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [[Some("a" + "b")], [None]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "Some(ab) None",
    );
}

#[test]
fn an_inner_none_is_decided_by_a_later_sibling_not_the_next() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [[None, None], [None, None], [None, Some("c" + "d")]]
    println(f"{xs[0][0]} {xs[2][1]} {xs[1][1]}")
"#,
        "None Some(cd) None",
    );
}

#[test]
fn a_list_constructor_takes_a_doubly_nested_none() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let xs = List([[[None]], [[Some("e" + "f")]]])
    println(f"{xs[0][0][0]} {xs[1][0][0]} {xs.length()}")
"#,
        "None Some(ef) 2",
    );
}

#[test]
fn a_tuple_element_takes_an_inner_none() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [(None, 1), (Some("g" + "h"), 2)]
    let (first, n) = xs[0]
    let (second, m) = xs[1]
    println(f"{first} {n} {second} {m}")
"#,
        "None 1 Some(gh) 2",
    );
}

#[test]
fn a_map_value_takes_an_inner_none() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [{"a": None}, {"b": Some("i" + "j")}]
    println(f"{xs[0]['a']} {xs[1]['b']}")
"#,
        "None Some(ij)",
    );
}

#[test]
fn a_declared_nested_literal_of_only_nones_is_built_at_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [[String?; 1]; 2] = [[None], [None]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None None",
    );
}

#[test]
fn an_inner_none_beside_a_bare_value_names_a_repair_that_applies() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let xs = [[None], [5]]
    println(f"{xs[0][0]}")
"#,
        "MER_TYP_039",
        "let xs = [[None], [5]]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(!help.contains("void"), "the help names no `void?`: {help}");
    assert!(
        help.contains("Some(..)") && help.contains("`Array<int?, 1>`"),
        "the help wraps the value and names the element type: {help}"
    );
}

#[test]
fn the_repair_the_help_names_for_an_inner_none_compiles() {
    assert_runs_with_output(
        r#"
fn main()
    let xs = [[None], [Some(5)]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(5)",
    );
}

#[test]
fn a_binding_built_with_an_inner_none_is_not_decided_by_a_sibling() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let a = [None]
    let xs = [a, [Some(1)]]
    println(f"{xs[0][0]}")
"#,
        "MER_TYP_039",
        "let xs = [a, [Some(1)]]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(!help.contains("void"), "the help names no `void?`: {help}");
    assert!(
        help.contains("where the value holding `None` is first written"),
        "the help points at the binding: {help}"
    );
}

#[test]
fn the_repair_the_help_names_for_a_binding_holding_none_compiles() {
    assert_heap_guard_output(
        r#"
fn main()
    let a [String?; 1] = [None]
    let xs = [a, [Some("k" + "l")]]
    println(f"{xs[0][0]} {xs[1][0]}")
"#,
        "None Some(kl)",
    );
}

#[test]
fn a_none_wrapped_in_some_takes_the_optional_a_sibling_names() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs = [Some([None]), Some([Some("m" + "n")])]
    match xs[0]
        Some(inner): println(f"{inner[0]}")
        None: println("none")
    match xs[1]
        Some(inner): println(f"{inner[0]}")
        None: println("none")
"#,
        "None\nSome(mn)",
    );
}

#[test]
fn a_generic_body_builds_an_inner_none_at_its_instantiation() {
    assert_heap_guard_output(
        r#"
fn grid<T>(x T) [[T?; 1]; 2]
    return [[None], [Some(x)]]

fn main()
    let g = grid("a" + "b")
    let h = grid(7)
    println(f"{g[0][0]} {g[1][0]} {h[0][0]} {h[1][0]}")
"#,
        "None Some(ab) None Some(7)",
    );
}

#[test]
fn an_argument_literal_takes_an_inner_none_from_the_parameter() {
    assert_heap_guard_output(
        r#"
fn show(xs [[String?; 1]; 2])
    println(f"{xs[0][0]} {xs[1][0]}")

fn main()
    show([[None], [None]])
    show([[None], [Some("c" + "d")]])
"#,
        "None None\nNone Some(cd)",
    );
}

#[test]
fn an_inner_none_beside_a_binding_names_the_inline_repair() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let b = [5]
    let xs = [[None], b]
    println(f"{xs[0][0]}")
"#,
        "MER_TYP_039",
        "let xs = [[None], b]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(!help.contains("void"), "the help names no `void?`: {help}");
    assert!(
        help.contains("Some(..)") && help.contains("`Array<int?, 1>`"),
        "the help wraps the value beside the inline `None`: {help}"
    );
}
