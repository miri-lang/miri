// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A failing assertion over a sequence shows every element of both sides.

use super::utils::*;

#[test]
fn test_assert_eq_list_failure_shows_int_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List([1, 2]), List([1, 3]))
"#,
        "expected List([1, 3]), got List([1, 2])",
    );
}

#[test]
fn test_assert_eq_list_failure_quotes_string_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List(["a", "b c"]), List(["a", "b"]))
"#,
        r#"expected List(["a", "b"]), got List(["a", "b c"])"#,
    );
}

#[test]
fn test_assert_eq_list_failure_shows_nested_lists() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let got = List([List([1]), List([2, 3])])
    let want = List([List([1]), List([2])])
    assert_eq(got, want)
"#,
        "expected List([List([1]), List([2])]), got List([List([1]), List([2, 3])])",
    );
}

#[test]
fn test_assert_eq_list_failure_shows_struct_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

struct Point
    x int
    y int

fn main()
    let got = List([Point(x: 1, y: 2), Point(x: 3, y: 4)])
    let want = List([Point(x: 1, y: 2), Point(x: 3, y: 5)])
    assert_eq(got, want)
"#,
        "expected List([Point(x=1, y=2), Point(x=3, y=5)]), got List([Point(x=1, y=2), Point(x=3, y=4)])",
    );
}

#[test]
fn test_assert_eq_list_failure_shows_an_empty_side() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let none = List<int>()
    assert_eq(List([7]), none)
"#,
        "expected List([]), got List([7])",
    );
}

#[test]
fn test_assert_eq_list_failure_shows_optional_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let got List<int?> = List([Some(1), None])
    let want List<int?> = List([None, None])
    assert_eq(got, want)
"#,
        "expected List([None, None]), got List([Some(1), None])",
    );
}

#[test]
fn test_assert_eq_array_failure_shows_elements() {
    assert_runtime_error(
        r#"
use system.collections.array
use system.testing

fn main()
    assert_eq(Array<int, 3>(1, 2, 3), Array<int, 3>(1, 2, 4))
"#,
        "expected Array([1, 2, 4]), got Array([1, 2, 3])",
    );
}

#[test]
fn test_assert_ne_list_failure_shows_the_shared_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_ne(List([4, 5]), List([4, 5]))
"#,
        "List([4, 5])",
    );
}

#[test]
fn test_assert_eq_list_failure_in_a_generic_body_shows_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn same<T>(a T, b T)
    assert_eq(a, b)

fn main()
    same(List(["x"]), List(["y"]))
"#,
        r#"expected List(["y"]), got List(["x"])"#,
    );
}
