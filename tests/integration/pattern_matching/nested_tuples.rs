// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A tuple pattern written inside another pattern's payload binds each of its
//! names to the element at its position: `Some((low, high))`,
//! `Wrap.One((a, b))`, `((a, b), c)`. It can not fail, so it is no test; it
//! only reads the payload it destructures.

use super::utils::*;

#[test]
fn test_a_tuple_nested_in_some_binds_each_element() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let bound = Some((7, 8))
    match bound
        Some((low, high)): println(f"range {low} {high}")
        None: println("none")
"#,
        "range 7 8",
    );
}

#[test]
fn test_a_tuple_nested_in_a_user_variant_binds_each_element() {
    assert_runs_with_output(
        r#"
use system.io

enum Wrap
    One((int, int))
    Two((int, int), String)

fn show(w Wrap) String
    match w
        Wrap.One((a, b)): f"one {a} {b}"
        Wrap.Two((a, b), s): f"two {a} {b} {s}"

fn main()
    println(show(Wrap.One((5, 6))))
    println(show(Wrap.Two((1, 2), "x" + "y")))
"#,
        "one 5 6\ntwo 1 2 xy",
    );
}

#[test]
fn test_a_tuple_of_an_int_and_a_string_nested_in_some_binds_both() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let word = "thr" + "ee"
    let maybe (int, String)? = Some((3, word))
    match maybe
        Some((n, s)): println(f"mixed {n} {s} {s.length()}")
        None: println("none")
"#,
        "mixed 3 three 5",
    );
}

#[test]
fn test_a_three_element_tuple_nested_in_ok_binds_each_element() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let r Result<(int, int, int), String> = Result.Ok((1, 2, 3))
    match r
        Result.Ok((p, q, w)): println(f"ok {p} {q} {w}")
        Result.Err(e): println(e)
"#,
        "ok 1 2 3",
    );
}

#[test]
fn test_a_tuple_nested_in_a_tuple_binds_each_element() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    match ((1, 2), 3)
        ((a, b), c): println(f"tt {a} {b} {c}")
    let deep = Some(((4, 5), 6))
    match deep
        Some(((d, e), f)): println(f"deep {d} {e} {f}")
        None: println("none")
"#,
        "tt 1 2 3\ndeep 4 5 6",
    );
}

#[test]
fn test_a_nested_tuple_with_a_discard_binds_the_named_element() {
    assert_runs_with_output(
        r#"
use system.io

fn first(o (int, int)?) int
    match o
        Some((0, y)): y
        Some((x, _)): x
        None: -1

fn main()
    println(f"{first(Some((0, 9)))} {first(Some((3, 9)))} {first(None)}")
"#,
        "9 3 -1",
    );
}

#[test]
fn test_a_nested_tuple_in_alternatives_binds_from_the_one_that_matched() {
    assert_runs_with_output(
        r#"
use system.io

enum Edge
    Open((int, int))
    Closed((int, int))

fn width(e Edge) int
    match e
        Edge.Open((lo, hi)) | Edge.Closed((lo, hi)): hi - lo

fn main()
    println(f"{width(Edge.Open((2, 7)))} {width(Edge.Closed((1, 10)))}")
"#,
        "5 9",
    );
}

#[test]
fn test_ranges_popped_off_a_stack_of_tuples_drive_a_loop() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    var pending = List<(int, int)>()
    pending.push((0, 4))
    pending.push((5, 9))
    var total = 0
    var going = true
    while going
        match pending.pop()
            Some((low, high)): total = total + high - low
            None: going = false
    println(f"total {total}")
"#,
        "total 8",
    );
}
