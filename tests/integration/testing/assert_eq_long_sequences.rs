// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A failing assertion over a long list or array keeps its message bounded:
//! each side shows its first ten and last ten elements with `...` between,
//! and the message names the first index at which the two sides differ.

use super::utils::*;
use crate::utils::miri_run;

/// The longest failure message an assertion over a long flat sequence may
/// print: twenty short elements a side, the difference and the location.
const MESSAGE_BOUND: usize = 2_000;

/// The longest failure message an assertion over a long sequence of long
/// sequences may print: twenty elided inner sequences a side, about 3,500
/// bytes, where the fifty of the test's sides in full would take 8,600.
const NESTED_MESSAGE_BOUND: usize = 5_000;

/// Run `code`, expect it to fail with `fragment`, and expect the whole output
/// to stay under [`MESSAGE_BOUND`] bytes.
fn assert_bounded_failure(code: &str, fragment: &str) {
    assert_failure_within(code, fragment, MESSAGE_BOUND);
}

/// Run `code`, expect it to fail with `fragment`, and expect the whole output
/// to stay under `bound` bytes.
fn assert_failure_within(code: &str, fragment: &str, bound: usize) {
    assert_runtime_error(code, fragment);
    let output = miri_run(code).output();
    assert!(
        output.len() < bound,
        "the failure message is {} bytes, over the {} byte bound:\n{}",
        output.len(),
        bound,
        output
    );
}

/// `elements` written as the arguments of an `Array<int, N>(...)` call.
fn array_arguments(elements: impl Iterator<Item = i64>) -> String {
    elements
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[test]
fn test_assert_eq_long_list_failure_elides_the_middle_of_each_side() {
    assert_bounded_failure(
        r#"
use system.collections.list
use system.testing

fn main()
    var a = List<int>()
    var b = List<int>()
    for i in 0..2000
        a.push(i)
        b.push(i)
    b.push(1)
    assert_eq(a, b)
"#,
        "expected List([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, ..., 1991, 1992, 1993, 1994, 1995, 1996, 1997, 1998, 1999, 1]), \
         got List([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, ..., 1990, 1991, 1992, 1993, 1994, 1995, 1996, 1997, 1998, 1999])",
    );
}

#[test]
fn test_assert_eq_list_one_side_longer_names_the_index_past_the_shorter() {
    assert_bounded_failure(
        r#"
use system.collections.list
use system.testing

fn main()
    var a = List<int>()
    var b = List<int>()
    for i in 0..2000
        a.push(i)
        b.push(i)
    b.push(1)
    assert_eq(a, b)
"#,
        "; first difference at index 2000: expected length 2001, got length 2000",
    );
}

#[test]
fn test_assert_eq_equal_length_lists_name_the_first_differing_index() {
    assert_bounded_failure(
        r#"
use system.collections.list
use system.testing

fn main()
    var a = List<int>()
    var b = List<int>()
    for i in 0..2000
        a.push(i)
        b.push(i)
    a[1500] = -1
    a[1700] = -2
    assert_eq(a, b)
"#,
        "; first difference at index 1500: expected 1500, got -1",
    );
}

#[test]
fn test_assert_eq_short_list_failure_names_the_first_differing_index() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List([1, 2, 3]), List([1, 5, 4]))
"#,
        "expected List([1, 5, 4]), got List([1, 2, 3]); first difference at index 1: expected 5, got 2",
    );
}

#[test]
fn test_assert_eq_difference_quotes_string_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List(["a", "b"]), List(["a", "c"]), "names")
"#,
        r#"got List(["a", "b"]); first difference at index 1: expected "c", got "b": names"#,
    );
}

#[test]
fn test_assert_eq_shorter_actual_names_its_length_as_the_index() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_eq(List<int>(), List([7]))
"#,
        "expected List([7]), got List([]); first difference at index 0: expected length 1, got length 0",
    );
}

#[test]
fn test_assert_eq_list_of_twenty_elements_renders_in_full() {
    let elements = array_arguments(0..20);
    let code = format!(
        r#"
use system.collections.list
use system.testing

fn main()
    let a = List([{elements}])
    var b = List([{elements}])
    b[19] = 99
    assert_eq(a, b)
"#
    );
    let shown = array_arguments(0..20);
    let expected_side = array_arguments((0..19).chain([99]));
    assert_runtime_error(
        &code,
        &format!(
            "expected List([{expected_side}]), got List([{shown}]); first difference at index 19"
        ),
    );
}

#[test]
fn test_assert_eq_list_of_twenty_one_elements_elides_one() {
    let elements = array_arguments(0..21);
    let code = format!(
        r#"
use system.collections.list
use system.testing

fn main()
    let a = List([{elements}])
    var b = List([{elements}])
    b[10] = 99
    assert_eq(a, b)
"#
    );
    assert_runtime_error(
        &code,
        "got List([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, ..., 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]); \
         first difference at index 10: expected 99, got 10",
    );
}

#[test]
fn test_assert_eq_long_array_failure_elides_and_names_the_index() {
    let got = array_arguments(0..30);
    let want = array_arguments((0..25).chain([-5]).chain(26..30));
    let code = format!(
        r#"
use system.collections.array
use system.testing

fn main()
    assert_eq(Array<int, 30>({got}), Array<int, 30>({want}))
"#
    );
    assert_bounded_failure(
        &code,
        "got Array([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, ..., 20, 21, 22, 23, 24, 25, 26, 27, 28, 29]); \
         first difference at index 25: expected -5, got 25",
    );
}

#[test]
fn test_assert_eq_nested_long_lists_elide_at_every_level() {
    assert_failure_within(
        r#"
use system.collections.list
use system.testing

fn main()
    var inner = List<int>()
    for i in 0..100
        inner.push(i)
    var a = List<List<int>>()
    var b = List<List<int>>()
    for i in 0..50
        a.push(inner)
        b.push(inner)
    b.push(List([1]))
    assert_eq(a, b)
"#,
        "List([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, ..., 90, 91, 92, 93, 94, 95, 96, 97, 98, 99])]); \
         first difference at index 50: expected length 51, got length 50",
        NESTED_MESSAGE_BOUND,
    );
}

#[test]
fn test_assert_eq_difference_renders_differing_nested_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let got = List([List([1]), List([2, 3])])
    let want = List([List([1]), List([2])])
    assert_eq(got, want)
"#,
        "; first difference at index 1: expected List([2]), got List([2, 3])",
    );
}

#[test]
fn test_assert_ne_list_failure_names_no_difference() {
    let output = miri_run(
        r#"
use system.collections.list
use system.testing

fn main()
    assert_ne(List([1, 2]), List([1, 2]))
"#,
    )
    .output();
    assert!(
        output.contains("List([1, 2])") && !output.contains("first difference"),
        "assert_ne shows the shared value and no difference:\n{output}"
    );
}

#[test]
fn test_assert_eq_scalar_failure_names_no_difference() {
    let output = miri_run(
        r#"
use system.testing

fn main()
    assert_eq(1, 2)
"#,
    )
    .output();
    assert!(
        output.contains("expected 2, got 1") && !output.contains("first difference"),
        "a scalar comparison carries no difference:\n{output}"
    );
}

#[test]
fn test_assert_eq_difference_compares_map_elements_where_they_lie() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let a = List([{"k": 1}, {"k": 2}])
    let b = List([{"k": 1}, {"k": 3}])
    assert_eq(a, b)
"#,
        r#"; first difference at index 1: expected Map({"k": 3}), got Map({"k": 2})"#,
    );
}

#[test]
fn test_assert_eq_difference_shows_optional_tuple_elements() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let a = List([Some((1, "a")), None, Some((2, "a"))])
    let b = List([Some((1, "a")), None, Some((2, "b"))])
    assert_eq(a, b)
"#,
        r#"; first difference at index 2: expected Some((2, "b")), got Some((2, "a"))"#,
    );
}

#[test]
fn test_assert_eq_difference_uses_the_elements_own_equals() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

class Reading
    var value int
    var note String

    fn equals(self, other Reading) bool
        return self.value == other.value

fn main()
    let a = List([Reading(value: 1, note: "x"), Reading(value: 2, note: "x")])
    let b = List([Reading(value: 1, note: "y"), Reading(value: 3, note: "y")])
    assert_eq(a, b)
"#,
        r#"; first difference at index 1: expected Reading(value=3, note="y"), got Reading(value=2, note="x")"#,
    );
}

#[test]
fn test_assert_eq_list_of_classes_with_a_generated_equality_reports_the_first_difference() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

class Cell implements Equatable
    var v int

fn main()
    assert_eq(List([Cell(v: 1)]), List([Cell(v: 2)]))
"#,
        "; first difference at index 0: expected Cell(v=2), got Cell(v=1)",
    );
}

#[test]
fn test_assert_eq_difference_of_a_list_reached_through_a_field() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

struct Bag
    items [int]

fn main()
    let a = Bag(items: List([1, 2, 3]))
    let b = Bag(items: List([1, 2]))
    assert_eq(a.items, b.items)
"#,
        "expected List([1, 2]), got List([1, 2, 3]); first difference at index 2: expected length 2, got length 3",
    );
}
