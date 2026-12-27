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

/// The iterable is evaluated outside the loop, so a name in it means the
/// binding the loop is written beside, even where the element or the index
/// shadows it: walked by position, a list and a string; walked through an
/// iterator, a set and a map; and a destructured element.
#[test]
fn a_for_iterable_names_the_binding_outside_the_loop() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn pairs_of(n int) [(int, int)]
    var out = List<(int, int)>()
    for k in 0..n
        out.push((k, k * 10))
    out

fn main()
    print("<")
    let y = List([4, 5])
    for y in y
        print(f"{y} ")
    print("|")
    let x = List([7, 8, 9])
    for x, i in x
        print(f"{x}@{i} ")
    print("|")
    let idx = List([5, 6])
    for e, idx in idx
        print(f"{e}@{idx} ")
    print("|")
    let s = List(["a", "b"])
    for s, t in s
        print(f"{s}{t} ")
    print("|")
    let w = "ab"
    for w in w
        print(f"{w} ")
    print("|")
    let z = {3}
    for z in z
        print(f"{z} ")
    print("|")
    let m = {1: 10}
    for m, v in m
        print(f"{m}:{v} ")
    print("|")
    let u = {2: 20}
    for key, u in u
        print(f"{key}:{u} ")
    print("|")
    let p = 2
    for (p, q) in pairs_of(p)
        print(f"{p}:{q} ")
    println(">")
"#,
        "<4 5 |7@0 8@1 9@2 |5@0 6@1 |a0 b1 |a b |3 |1:10 |2:20 |0:0 1:10 >",
    );
}
