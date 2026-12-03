// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop iterates over any expression: the iterable is not limited to
//! a range or a name, so a fallback, a conditional or a `match` stands there
//! without parentheses.

use super::utils::*;

#[test]
fn test_a_for_loop_iterates_over_a_fallback() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn total(maybe [int]?) int
    var sum = 0
    for item in maybe ?? List<int>()
        sum += item
    sum

fn main()
    println(f"{total(Some(List([1, 2])))} {total(None)}")
"#,
        "3 0",
    );
}

#[test]
fn test_a_for_loop_iterates_over_a_map_lookup_with_a_fallback() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list
use system.collections.map

fn main()
    var graph = Map<int, [int]>()
    graph.set(1, List([2, 3]))
    var seen = 0
    for n in graph.get(1) ?? List<int>()
        seen += n
    for n in graph.get(7) ?? List<int>()
        seen += 100
    println(f"seen {seen}")
"#,
        "seen 5",
    );
}

#[test]
fn test_a_for_loop_iterates_over_a_conditional() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    let short = List([1, 2])
    let long = List([1, 2, 3, 4])
    var sum = 0
    let wide = true
    for x in long if wide else short
        sum += x
    println(f"sum {sum}")
"#,
        "sum 10",
    );
}

#[test]
fn test_a_for_loop_over_a_range_still_counts() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var sum = 0
    for i in 0..4
        sum += i
    for i in 1..=3
        sum += i
    println(f"sum {sum}")
"#,
        "sum 12",
    );
}
