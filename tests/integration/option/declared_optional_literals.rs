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

#[test]
fn a_declared_optional_of_a_sized_integer_lifts_a_bare_literal() {
    assert_heap_guard_output(
        r#"
fn main()
    let xs [i8?; 2] = [1, None]
    let ys [[i8?; 1]; 2] = [[1], [None]]
    let us [u8?; 3] = [None, 255, 7]
    let ws [i32?; 2] = [-2147483648, None]
    let ss [String?; 2] = ["a" + "b", None]
    println(f"{xs[0]} {ys[0][0]} {ys[1][0]} {us[0]} {us[1]} {us[2]} {ws[0]} {ss[0]} {ss[1]}")
"#,
        "Some(1) Some(1) None None Some(255) Some(7) Some(-2147483648) Some(ab) None",
    );
}

#[test]
fn a_lifted_literal_is_stored_at_the_payload_width() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [i8?; 2] = [-1, None]
    if let Some(x) = xs[0]
        let wide int = x as int
        println(f"{x == -1} {wide + 1}")
"#,
        "true 0",
    );
}

#[test]
fn a_declared_optional_of_a_narrow_float_lifts_a_bare_literal() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [f32?; 3] = [1.5, None, -0.25]
    println(f"{xs[0]} {xs[1]} {xs[2]}")
"#,
        "Some(1.5) None Some(-0.25)",
    );
}

#[test]
fn a_lifted_literal_out_of_its_payload_range_is_refused_with_the_range() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let xs [i8?; 2] = [300, None]
    println(f"{xs[0]}")
"#,
        "MER_TYP_068",
        "let xs [i8?; 2] = [300, None]",
    );
    assert!(
        diagnostic.message.contains("i8"),
        "the range names the payload: {}",
        diagnostic.message
    );
}

#[test]
fn every_literal_position_lifts_a_bare_literal_to_a_sized_payload() {
    assert_heap_guard_output(
        r#"
use system.collections.list
use system.collections.map

fn main()
    let m {String: i8?} = {"a": 1, "b": None}
    let t (i8?, u16?) = (1, None)
    let l [i8?] = List([1, None])
    let c = List<u8?>([None, 3])
    let a = m.get("a") ?? None
    let b = m.get("b") ?? None
    println(f"{a} {b} {t.0} {t.1} {l[0]} {l[1]} {c[0]} {c[1]}")
"#,
        "Some(1) None Some(1) None Some(1) None None Some(3)",
    );
}

#[test]
fn an_optional_literal_beside_a_bare_one_takes_the_declared_payload() {
    assert_runs_with_output(
        r#"
fn main()
    let xs [i8?; 3] = [Some(4), 5, None]
    println(f"{xs[0]} {xs[1]} {xs[2]}")
"#,
        "Some(4) Some(5) None",
    );
}

#[test]
fn a_variant_beside_a_bare_one_is_built_at_the_declared_arguments() {
    assert_heap_guard_output(
        r#"
enum E<A, B>
    L(A)
    R(B, A)

fn show(e E<String, i128>?) String
    match e
        Some(E.L(a)): return f"L {a}"
        Some(E.R(b, a)): return f"R {b} {a}"
        None: return "none"

fn main()
    let s = "x" + "y"
    let xs [E<String, i128>?; 2] = [E.L(s), E.R(1700000000000, s)]
    println(f"{show(xs[0])} {show(xs[1])}")
"#,
        "L xy R 1700000000000 xy",
    );
}

#[test]
fn a_value_the_declared_optional_cannot_hold_is_refused_against_the_declaration() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let n int = 1
    let xs [i8?; 2] = [None, n]
    println(f"{xs[0]}")
"#,
        "MER_TYP_039",
        "let xs [i8?; 2] = [None, n]",
    );
    assert!(
        diagnostic.message.contains("declared `i8?`") && diagnostic.message.contains("`int`"),
        "the refusal names the declaration and the value: {}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        !help.contains("declare the"),
        "the type is declared already: {help}"
    );
    assert!(
        help.contains("as i8"),
        "the help converts the value: {help}"
    );
}

#[test]
fn a_string_where_an_optional_number_is_declared_names_the_payload() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let xs [int?; 2] = ["a", None]
    println(f"{xs[0]}")
"#,
        "MER_TYP_039",
        "let xs [int?; 2] = [\"a\", None]",
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        !help.contains("String?"),
        "no declaration of the value's type: {help}"
    );
    assert!(
        help.contains("`int` or `None`"),
        "the help names the payload: {help}"
    );
}

#[test]
fn an_inner_literal_takes_the_sized_payload_an_optional_declares() {
    assert_runs_with_output(
        r#"
fn first(o [i8; 1]?) String
    if let Some(a) = o
        return f"{a[0]}"
    return "none"

fn main()
    let xs [[i8; 1]?; 2] = [[-3], None]
    let ys [[i8; 1]?; 2] = [[1], [2]]
    println(f"{first(xs[0])} {first(xs[1])} {first(ys[0])} {first(ys[1])}")
"#,
        "-3 none 1 2",
    );
}

#[test]
fn an_inner_literal_the_declared_type_cannot_hold_is_refused_against_it() {
    let diagnostic = assert_refused_at(
        r#"
fn main()
    let n int = 1
    let xs [[i8?; 1]; 2] = [[n], [None]]
    println(f"{xs[0][0]}")
"#,
        "MER_TYP_039",
        "let xs [[i8?; 1]; 2]",
    );
    assert!(
        diagnostic.message.contains("declared `Array<i8?, 1>`"),
        "the refusal names the declaration: {}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        !help.contains("declare the"),
        "the type is declared already: {help}"
    );
}
