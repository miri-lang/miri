// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop over a sequence of tuples. Two bare names bind the element
//! and its index whatever the element's type, so a tuple element is bound
//! whole; the names in parentheses, `for (a, b), i in pairs`, destructure it.

use crate::integration::utils::{assert_compiler_error, assert_runs_with_output};

#[test]
fn two_names_over_triples_bind_each_triple_and_its_index() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let triples = List([(1, 2, 3), (4, 5, 6)])
    for triple, index in triples
        println(f\"{triple.0 + index}\")
",
        "1\n5",
    );
}

#[test]
fn two_names_over_pairs_bind_each_pair_and_its_index() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let pairs = List([(10, 20), (30, 40)])
    for pair, index in pairs
        println(f\"{pair.0 + pair.1 + index}\")
",
        "30\n71",
    );
}

#[test]
fn the_second_name_over_pairs_is_the_index_not_the_second_part() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let pairs = List([(10, 20), (30, 40)])
    for first, second in pairs
        println(f\"{first.0} {first.1} {second}\")
",
        "10 20 0\n30 40 1",
    );
}

#[test]
fn parenthesised_names_destructure_each_pair_beside_its_index() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let pairs = List([(10, 20), (30, 40)])
    for (first, second), index in pairs
        println(f\"{first} {second} {index}\")
",
        "10 20 0\n30 40 1",
    );
}

#[test]
fn parenthesised_names_alone_destructure_each_element() {
    assert_runs_with_output(
        "
fn main()
    var total = 0
    for (low, high) in [(1, 2), (3, 4), (5, 6)]
        total = total + high - low
    println(f\"{total}\")
",
        "3",
    );
}

#[test]
fn nested_parentheses_destructure_a_tuple_inside_the_element() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let rows = List([((1, 2), \"a\"), ((3, 4), \"b\")])
    for ((x, y), label), index in rows
        println(f\"{label}{index}: {x * y}\")
",
        "a0: 2\nb1: 12",
    );
}

#[test]
fn an_underscore_part_binds_nothing() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let pairs = List([(10, 20), (30, 40)])
    for (_, second), index in pairs
        println(f\"{second + index}\")
",
        "20\n41",
    );
}

#[test]
fn destructured_strings_and_lists_are_shared_and_released() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let rows = List([(\"ab\", List([1, 2, 3])), (\"cde\", List([4]))])
    for (name, values), index in rows
        println(f\"{name}{index} {name.length() + values.length()}\")
    println(f\"{rows.length()}\")
",
        "ab0 5\ncde1 4\n2",
    );
}

#[test]
fn a_map_value_that_is_a_tuple_destructures_beside_its_key() {
    assert_runs_with_output(
        "
use system.collections.map

fn main()
    var spans = Map<String, (int, int)>()
    spans.set(\"only\", (3, 9))
    for name, (start, end) in spans
        println(f\"{name} {end - start}\")
",
        "only 6",
    );
}

#[test]
fn a_destructured_part_is_captured_by_a_lambda() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    let pairs = List([(2, 3), (4, 5)])
    for (base, step), index in pairs
        let next = fn(k int) int: base + step * k
        println(f\"{next(index + 1)}\")
",
        "5\n14",
    );
}

#[test]
fn parenthesised_names_over_elements_that_are_not_tuples_are_refused() {
    assert_compiler_error(
        "
use system.collections.list

fn main()
    for (a, b), index in List([1, 2])
        println(f\"{a}\")
",
        "`(a, b)` destructures a tuple, but the value it binds is int",
    );
}

#[test]
fn a_map_key_destructured_as_a_pair_is_refused_with_the_key_value_form() {
    assert_compiler_error(
        "
use system.collections.map

fn main()
    let m = Map<int, int>({})
    for (k, v) in m
        println(f\"{k}\")
",
        "for k, v in",
    );
}

#[test]
fn parenthesised_names_of_the_wrong_count_are_refused() {
    assert_compiler_error(
        "
use system.collections.list

fn main()
    for (a, b, c), index in List([(1, 2), (3, 4)])
        println(f\"{a}\")
",
        "`(a, b, c)` destructures a tuple of 3 values, but the value it binds is a tuple of 2",
    );
}

#[test]
fn an_index_destructured_as_a_pair_is_refused() {
    assert_compiler_error(
        "
use system.collections.list

fn main()
    for pair, (i, j) in List([(1, 2)])
        println(f\"{i}\")
",
        "`(i, j)` destructures a tuple, but the value it binds is int",
    );
}

#[test]
fn a_name_bound_twice_across_the_parts_is_refused() {
    assert_compiler_error(
        "
use system.collections.list

fn main()
    for (a, b), a in List([(1, 2)])
        println(f\"{a}\")
",
        "Loop variable 'a' is named twice",
    );
}

#[test]
fn a_name_bound_twice_inside_the_parentheses_is_refused() {
    assert_compiler_error(
        "
use system.collections.list

fn main()
    for (a, a), i in List([(1, 2)])
        println(f\"{a}\")
",
        "Loop variable 'a' is named twice",
    );
}

#[test]
fn assigning_a_destructured_part_writes_the_element() {
    assert_runs_with_output(
        "
use system.collections.list

fn main()
    var pairs = List([(1, 2), (3, 4)])
    for (a, b), i in pairs
        a = 5 + i
    println(f\"{pairs[0].0} {pairs[0].1} {pairs[1].0} {pairs[1].1}\")
",
        "5 2 6 4",
    );
}

#[test]
fn a_forall_does_not_destructure() {
    assert_compiler_error(
        "
fn main()
    forall (i, j) in 0..4
        println(f\"{i}\")
",
        "Expected identifier, but found (",
    );
}
