// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A tuple whose elements all order is ordered element by element: the first
//! pair of elements that do not tie decides, and later elements only break
//! ties. The four ordering operators, `compare`, range membership, a bound on
//! `Comparable` and `sort()` all read that one order.

use super::utils::{assert_compiler_error, assert_no_diagnostic, assert_runs_with_output};

#[test]
fn test_tuples_order_by_their_first_element_that_differs() {
    assert_runs_with_output(
        r#"
fn earlier(first (int, int), second (int, int)) bool
    first < second

fn main()
    println(f"{earlier((1, 2), (1, 3))} {earlier((2, 0), (1, 9))} {earlier((1, 3), (1, 3))}")
"#,
        "true false false",
    );
}

#[test]
fn test_every_ordering_operator_reads_the_tuple_order() {
    assert_runs_with_output(
        r#"
fn show(a (int, int), b (int, int))
    println(f"lt={a < b} le={a <= b} gt={a > b} ge={a >= b}")

fn main()
    show((1, 2), (1, 3))
    show((1, 3), (1, 3))
    show((2, 0), (1, 9))
"#,
        "lt=true le=true gt=false ge=false\n\
         lt=false le=true gt=false ge=true\n\
         lt=false le=false gt=true ge=true",
    );
}

#[test]
fn test_mixed_and_nested_tuples_order_each_element_at_its_own_type() {
    // The strings are built at run time, so an order read from their
    // addresses rather than their content would come out the other way.
    assert_runs_with_output(
        r#"
fn main()
    let pear = "PEAR".to_lower()
    let apple = "APPLE".to_lower()
    let a = ((1, pear), 2.5, true)
    let b = ((1, apple), 0.5, false)
    let c = ((1, apple), 0.5, true)
    println(f"{a < b} {b < a} {b < c} {c <= c} {a > c}")
    let small u8 = 200
    let wide = (small, -1)
    let narrow = (small, -2)
    println(f"{narrow < wide}")
"#,
        "false true true true true\ntrue",
    );
}

#[test]
fn test_a_tuple_element_of_a_comparable_class_orders_through_its_compare() {
    assert_runs_with_output(
        r#"
class Weight implements Comparable
    var grams int

    fn init(grams int)
        self.grams = grams

    public fn compare(other Weight) int
        return other.grams - self.grams

fn main()
    let heavy = (1, Weight(500))
    let light = (1, Weight(100))
    println(f"{heavy < light} {light < heavy} {(0, Weight(1)) < heavy}")
"#,
        "true false true",
    );
}

#[test]
fn test_compare_on_a_tuple_answers_minus_one_zero_or_one() {
    assert_runs_with_output(
        r#"
fn main()
    let a = (1, "b")
    let before = a.compare((1, "c"))
    let same = a.compare((1, "b"))
    let after = a.compare((0, "z"))
    println(f"{before} {same} {after}")
"#,
        "-1 0 1",
    );
}

#[test]
fn test_a_tuple_meets_a_comparable_bound() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn smallest<T implements Comparable>(xs [T]) T
    var best = xs[0]
    for x in xs
        if x < best
            best = x
    return best

fn sign<T implements Comparable>(a T, b T) int
    return a.compare(b)

fn main()
    let pairs = List([(3, "c"), (1, "z"), (1, "a"), (2, "b")])
    let (distance, vertex) = smallest(pairs)
    println(f"{distance} {vertex}")
    println(f"{sign((1, 2), (1, 1))} {sign((0, 9), (1, 0))}")
"#,
        "1 a\n1 -1",
    );
}

#[test]
fn test_a_tuple_in_a_range_is_tested_by_the_tuple_order() {
    assert_runs_with_output(
        r#"
fn main()
    let low = (1, 0)
    let high = (2, 0)
    println(f"{(1, 5) in low..high} {(2, 0) in low..high} {(2, 0) in low..=high} {(0, 9) in low..high}")
"#,
        "true false true false",
    );
}

#[test]
fn test_sort_orders_a_list_of_tuples_element_by_element() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var queue = List<(int, String)>()
    queue.push((3, "PEAR".to_lower()))
    queue.push((1, "FIG".to_lower()))
    queue.push((3, "APPLE".to_lower()))
    queue.push((2, "DATE".to_lower()))
    queue.push((1, "BEAN".to_lower()))
    queue.sort()
    for (priority, item) in queue
        println(f"{priority} {item}")
"#,
        "1 bean\n1 fig\n2 date\n3 apple\n3 pear",
    );
}

#[test]
fn test_sort_orders_an_array_of_tuples_element_by_element() {
    assert_runs_with_output(
        r#"
fn main()
    var pairs = [(2, 1.5), (1, 9.0), (2, -0.5), (1, 3.0)]
    pairs.sort()
    for (a, b) in pairs
        println(f"{a} {b}")
"#,
        "1 3.0\n1 9.0\n2 -0.5\n2 1.5",
    );
}

#[test]
fn test_a_generic_sort_takes_a_tuple_through_its_comparable_bound() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn sorted<T implements Comparable>(xs [T]) [T]
    var copy = List<T>()
    for x in xs
        copy.push(x)
    copy.sort()
    return copy

fn main()
    let out = sorted(List([(2, 2), (1, 7), (2, 1), (1, 3)]))
    for (a, b) in out
        println(f"{a}{b}")
"#,
        "13\n17\n21\n22",
    );
}

#[test]
fn test_a_tuple_holding_an_unordered_element_is_refused_naming_that_element() {
    assert_compiler_error(
        r#"
struct Point
    x int

fn main()
    let a = (1, Point(2))
    let b = (1, Point(3))
    println(f"{a < b}")
"#,
        "its element 1, a 'Point', has no ordering",
    );
}

#[test]
fn test_a_tuple_refusal_never_asks_for_comparable_on_the_tuple() {
    assert_compiler_error(
        r#"
struct Point
    x int

fn main()
    let a = (Point(1), 1)
    let b = (Point(2), 1)
    println(f"{a < b}")
"#,
        "compare an element that orders: `a.1 < b.1`",
    );
}

#[test]
fn test_a_generic_tuple_comparison_is_refused_where_its_parameter_has_no_ordering() {
    assert_compiler_error(
        r#"
struct Point
    x int

fn earlier<T>(a (T, int), b (T, int)) bool
    return a < b

fn main()
    println(f"{earlier((Point(1), 1), (Point(2), 1))}")
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_sorting_a_list_of_tuples_with_an_unordered_element_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

struct Point
    x int

fn main()
    var l = List<(Point, int)>()
    l.push((Point(1), 1))
    l.sort()
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_a_tuple_holding_a_value_that_failed_to_check_adds_no_ordering_error() {
    assert_no_diagnostic(
        r#"
fn main()
    let nan = 0.0 / 0.0
    println(f"{(nan, 1) < (nan, 2)}")
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_a_nan_element_ties_and_the_next_element_decides() {
    assert_runs_with_output(
        r#"
fn main()
    let zero = 0.0
    let nan = zero / zero
    println(f"{(nan, 1) < (nan, 2)} {(nan, 2) < (nan, 1)} {(nan, 1).compare((1.0, 1))}")
"#,
        "true false 0",
    );
}
