// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `assert_eq` compares a value built from other values — a tuple, an
//! optional or a result holding one, a struct holding one — and a failing
//! one shows both sides with every part rendered as a compared value is.

use super::utils::*;

#[test]
fn test_assert_eq_equal_tuples_pass() {
    assert_runs_with_output(
        r#"
use system.io
use system.testing

fn main()
    assert_eq((1, 4), (1, 4))
    let pair (int, int)? = Some((1, 4))
    assert_eq(pair, Some((1, 4)))
    assert_eq((1, "a"), (1, "a"))
    println("compared")
"#,
        "compared",
    );
}

#[test]
fn test_assert_eq_tuple_failure_shows_elements() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq((1, 4), (1, 5))
"#,
        "expected (1, 5), got (1, 4)",
    );
}

#[test]
fn test_assert_eq_tuple_failure_quotes_string_elements() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq((1, "a b"), (1, "a"))
"#,
        r#"expected (1, "a"), got (1, "a b")"#,
    );
}

#[test]
fn test_assert_eq_one_element_tuple_failure_is_written_with_a_comma() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq((1,), (2,))
"#,
        "expected (2,), got (1,)",
    );
}

#[test]
fn test_assert_eq_nested_tuple_failure_shows_inner_tuple() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq(((1, 2), 3), ((1, 2), 4))
"#,
        "expected ((1, 2), 4), got ((1, 2), 3)",
    );
}

#[test]
fn test_assert_eq_optional_tuple_failure_shows_payload() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    let got (int, int)? = Some((1, 4))
    assert_eq(got, Some((1, 5)))
"#,
        "expected Some((1, 5)), got Some((1, 4))",
    );
}

#[test]
fn test_assert_eq_optional_tuple_failure_shows_absent_side() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    let got (int, int)? = None
    assert_eq(got, Some((1, 5)))
"#,
        "expected Some((1, 5)), got None",
    );
}

#[test]
fn test_assert_eq_list_of_tuples_failure_shows_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List([(1, 2), (3, 4)]), List([(1, 2), (3, 5)]))
"#,
        "expected List([(1, 2), (3, 5)]), got List([(1, 2), (3, 4)])",
    );
}

#[test]
fn test_assert_eq_optional_list_failure_shows_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let got [int]? = Some(List([1, 2]))
    assert_eq(got, Some(List([1, 3])))
"#,
        "expected Some(List([1, 3])), got Some(List([1, 2]))",
    );
}

#[test]
fn test_assert_eq_optional_struct_failure_shows_fields() {
    assert_runtime_error(
        r#"
use system.testing

struct Span
    first int
    last int

fn main()
    let got Span? = Some(Span(first: 1, last: 2))
    assert_eq(got, Some(Span(first: 1, last: 3)))
"#,
        "expected Some(Span(first=1, last=3)), got Some(Span(first=1, last=2))",
    );
}

#[test]
fn test_assert_eq_optional_string_failure_quotes_payload() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    let got String? = Some("a b")
    assert_eq(got, Some("a"))
"#,
        r#"expected Some("a"), got Some("a b")"#,
    );
}

#[test]
fn test_assert_eq_struct_with_list_field_failure_shows_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

struct Robbery
    total int
    houses [int]

fn main()
    let got = Robbery(total: 4, houses: List([0, 2]))
    assert_eq(got, Robbery(total: 4, houses: List([1, 3])))
"#,
        "expected Robbery(total=4, houses=List([1, 3])), got Robbery(total=4, houses=List([0, 2]))",
    );
}

#[test]
fn test_assert_eq_struct_with_tuple_struct_and_string_fields_failure_shows_each() {
    assert_runtime_error(
        r#"
use system.testing

struct Span
    first int
    last int

struct Found
    at (int, int)
    span Span
    name String

fn main()
    let got = Found(at: (1, 2), span: Span(first: 3, last: 4), name: "x")
    assert_eq(got, Found(at: (1, 2), span: Span(first: 3, last: 5), name: "x"))
"#,
        r#"expected Found(at=(1, 2), span=Span(first=3, last=5), name="x"), got Found(at=(1, 2), span=Span(first=3, last=4), name="x")"#,
    );
}

#[test]
fn test_assert_eq_equal_structs_with_list_and_tuple_fields_pass() {
    assert_runs_with_output(
        r#"
use system.collections.list
use system.io
use system.testing

struct Robbery
    total int
    houses [int]
    pair (int, int)

fn main()
    let got Robbery? = Some(Robbery(total: 4, houses: List([1, 3]), pair: (1, 3)))
    assert_eq(got, Some(Robbery(total: 4, houses: List([1, 3]), pair: (1, 3))))
    println("compared")
"#,
        "compared",
    );
}

#[test]
fn test_assert_eq_result_with_struct_error_failure_shows_fields() {
    assert_runtime_error(
        r#"
use system.testing

struct Mismatch
    at int

fn main()
    let got Result<int, Mismatch> = Result.Err(Mismatch(at: 2))
    let want Result<int, Mismatch> = Result.Err(Mismatch(at: 3))
    assert_eq(got, want)
"#,
        "expected Err(Mismatch(at=3)), got Err(Mismatch(at=2))",
    );
}

#[test]
fn test_assert_ne_equal_tuples_show_the_shared_value() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_ne((1, 4), (1, 4))
"#,
        "both were (1, 4)",
    );
}

#[test]
fn test_assert_eq_generic_struct_failure_shows_field_at_its_instance_type() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

struct Wrap<T>
    v T

fn main()
    assert_eq(Wrap(v: (1, List([2]))), Wrap(v: (1, List([3]))))
"#,
        "expected Wrap(v=(1, List([3]))), got Wrap(v=(1, List([2])))",
    );
}
