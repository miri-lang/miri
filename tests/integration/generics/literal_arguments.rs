// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A number literal binds a type parameter only when no other argument does,
//! so it takes the width of the argument beside it, as it does beside an
//! operator: the order the arguments are written in does not decide the type.
//! A collection literal passed for a type parameter is built at the type the
//! other arguments bind it to, as it is where that type is declared.

use super::utils::*;

#[test]
fn a_float_literal_before_an_f32_argument_takes_its_width() {
    assert_runs_with_output(
        r#"
use system.io

fn first<T>(a T, b T) T
    return a

fn main()
    let b f32 = 1.5
    let x f32 = first(0.5, b)
    println(f"{x}")
"#,
        "0.5",
    );
}

#[test]
fn an_integer_literal_before_an_i64_argument_takes_its_width() {
    assert_runs_with_output(
        r#"
use system.io

fn first<T>(a T, b T) T
    return a

fn main()
    let b i64 = 9
    let x i64 = first(7, b)
    println(f"{x}")
"#,
        "7",
    );
}

/// With only literals, the first one still decides, as before.
#[test]
fn literals_alone_bind_the_parameter_at_their_own_type() {
    assert_runs_with_output(
        r#"
use system.io

fn first<T>(a T, b T) T
    return a

fn main()
    let x float = first(0.5, 1.5)
    println(f"{x}")
"#,
        "0.5",
    );
}

/// A literal that does not fit the type its sibling binds is refused, never
/// converted.
#[test]
fn a_float_literal_beside_an_int_argument_is_refused() {
    assert_compiler_error(
        r#"
fn first<T>(a T, b T) T
    return a

fn main()
    let n = 3
    let x = first(1.5, n)
"#,
        "expected int",
    );
}

#[test]
fn a_list_of_only_none_is_built_at_the_list_its_sibling_binds() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn second<T>(a T, b T) T
    return b

fn main()
    let values [int?] = List([Some(1), None])
    let xs = second(values, List([None, None]))
    println(f"{xs.length()} {xs[0]} {xs[1] ?? 7}")
"#,
        "2 None 7",
    );
}

#[test]
fn a_list_of_only_none_written_first_is_built_at_the_list_after_it() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn first<T>(a T, b T) T
    return a

fn main()
    let values [int?] = List([Some(1), None])
    let xs = first(List([None]), values)
    println(f"{xs.length()} {xs[0] ?? 7}")
"#,
        "1 7",
    );
}

#[test]
fn assert_eq_compares_a_list_of_only_none_at_the_declared_element_type() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list
use system.testing.{assert_eq}

fn main()
    let values [int?] = List([None, None])
    assert_eq(values, List([None, None]))
    assert_eq(List([None, None]), values)
    println("equal")
"#,
        "equal",
    );
}

#[test]
fn a_list_of_only_none_beside_a_list_of_non_optionals_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

fn first<T>(a T, b T) T
    return a

fn main()
    let names [String] = List(["a"])
    let xs = first(names, List([None]))
"#,
        "MER_TYP_",
    );
}

/// A literal holding only `None` names no payload, so the refusal never asks
/// for `void?` to be declared.
#[test]
fn a_refused_list_of_only_none_never_suggests_declaring_void() {
    let code = r#"
use system.collections.list

fn main()
    let absent = List([None])
    let xs [int] = absent
"#;
    let diagnostic = assert_refused_at(code, "MER_TYP_002", "let xs");
    let help = diagnostic.help.unwrap_or_default();
    assert!(!help.contains("void"), "help proposes void?: {help}");
}

#[test]
fn a_list_of_only_none_is_built_at_the_type_argument_the_call_writes() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn second<T>(a T, b T) T
    return b

fn main()
    let xs = second<List<int?>>(List([None]), List([None, None]))
    println(f"{xs.length()} {xs[1] ?? 4}")
"#,
        "2 4",
    );
}

/// The type a sibling binds may name the calling body's own type parameter,
/// as a declaration there may.
#[test]
fn a_list_of_only_none_is_built_at_the_callers_type_parameter() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn second<T>(a T, b T) T
    return b

fn absent_like<T>(xs [T?]) int
    let ys = second(xs, List([None]))
    return ys.length()

fn main()
    let values [int?] = List([Some(1), None])
    println(f"{absent_like(values)}")
"#,
        "1",
    );
}

#[test]
fn a_named_list_of_only_none_is_built_at_the_list_its_sibling_binds() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn second<T>(a T, b T) T
    return b

fn main()
    let values [int?] = List([Some(1), None])
    let xs = second(b: List([None]), a: values)
    println(f"{xs.length()} {xs[0] ?? 3}")
"#,
        "1 3",
    );
}
