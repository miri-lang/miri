// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A failing assertion over a collection shows the elements of both sides:
//! a list or an array by position, a map or a set through its iterator. A
//! long list or array is elided; `assert_eq_long_sequences` covers that.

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

#[test]
fn test_assert_eq_map_failure_shows_string_keys_and_int_values() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq({"a": 1}, {"a": 2})
"#,
        r#"expected Map({"a": 2}), got Map({"a": 1})"#,
    );
}

#[test]
fn test_assert_eq_set_failure_shows_int_elements() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_eq({1}, {2})
"#,
        "expected Set({2}), got Set({1})",
    );
}

#[test]
fn test_assert_eq_map_failure_shows_list_values() {
    assert_runtime_error(
        r#"
use system.collections.list
use system.testing

fn main()
    let got = {"k": List([1, 2])}
    let want = {"k": List([1])}
    assert_eq(got, want)
"#,
        r#"expected Map({"k": List([1])}), got Map({"k": List([1, 2])})"#,
    );
}

#[test]
fn test_assert_eq_map_failure_shows_set_values() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    let got = {"k": {"x"}}
    let want = {"k": {"y"}}
    assert_eq(got, want)
"#,
        r#"expected Map({"k": Set({"y"})}), got Map({"k": Set({"x"})})"#,
    );
}

#[test]
fn test_assert_eq_map_failure_shows_an_empty_side() {
    assert_runtime_error(
        r#"
use system.collections.map
use system.testing

fn main()
    let none = Map<String, int>()
    assert_eq({"a": 1}, none)
"#,
        r#"expected Map({}), got Map({"a": 1})"#,
    );
}

#[test]
fn test_assert_ne_map_failure_shows_the_shared_entries() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    assert_ne({"a": 1}, {"a": 1})
"#,
        r#"Map({"a": 1})"#,
    );
}

#[test]
fn test_assert_eq_set_failure_in_a_generic_body_reaches_the_failure() {
    assert_runtime_error(
        r#"
use system.testing

fn same<T>(a T, b T)
    assert_eq(a, b)

fn main()
    same({"x"}, {"y"})
"#,
        "assertion failed",
    );
}

#[test]
fn test_assert_eq_struct_failure_shows_a_map_field() {
    assert_runtime_error(
        r#"
use system.collections.map
use system.testing

struct Tally
    counts Map<String, int>

fn main()
    assert_eq(Tally(counts: {"a": 1}), Tally(counts: {"a": 3}))
"#,
        r#"expected Tally(counts=Map({"a": 3})), got Tally(counts=Map({"a": 1}))"#,
    );
}

#[test]
fn test_assert_ne_optional_set_failure_shows_the_set() {
    assert_runtime_error(
        r#"
use system.testing

fn main()
    let got Set<int>? = Some({5})
    let want Set<int>? = Some({5})
    assert_ne(got, want)
"#,
        "both were Some(Set({5}))",
    );
}

/// A user class walked through its iterator. `Digits` declares no fields, so
/// it is shown by what its iterator hands out; `Countdown` keeps its fields.
const USER_ITERABLES: &str = r#"
use system.ops
use system.testing

class Digits implements Iterable<int>, Equatable
    public fn iterator() Iterator<int>
        return DigitsIterator(2)
    public fn equals(other Self) bool
        return true

class Countdown implements Iterable<int>, Equatable
    var start int
    fn init(start int)
        self.start = start
    public fn iterator() Iterator<int>
        return DigitsIterator(self.start)
    public fn equals(other Self) bool
        return self.start == other.start

class DigitsIterator implements Iterator<int>
    var left int
    fn init(left int)
        self.left = left
    public fn next() int?
        if self.left <= 0: return None
        self.left -= 1
        return Some(self.left + 1)
"#;

#[test]
fn test_assert_ne_field_less_user_iterable_shows_its_elements() {
    assert_runtime_error(
        &format!("{USER_ITERABLES}\nfn main()\n    assert_ne(Digits(), Digits())\n"),
        "both were Digits({2, 1})",
    );
}

#[test]
fn test_assert_eq_user_iterable_with_fields_shows_its_fields() {
    assert_runtime_error(
        &format!("{USER_ITERABLES}\nfn main()\n    assert_eq(Countdown(1), Countdown(2))\n"),
        "expected Countdown(start=2), got Countdown(start=1)",
    );
}

/// A map's iterator lends each value it hands out, which a resource cannot
/// be, so an assertion over a map of resources does not walk it, as a `for`
/// loop over it could not walk it either, and the program still builds.
#[test]
fn test_assert_eq_map_of_resources_still_builds() {
    assert_builds(
        r#"
use system.testing

class Res implements Equatable
    var id int
    fn init(id int)
        self.id = id
    public fn equals(other Self) bool
        return self.id == other.id
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    assert_eq({"x": Res(1)}, {"x": Res(2)})
"#,
    );
}
