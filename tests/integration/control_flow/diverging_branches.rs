// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A branch that never finishes (a call to a `@diverges` function such as
//! `panic`) beside a branch yielding a value: the whole expression is the
//! other branch's value, and the diverging branch stores nothing into it.

use super::utils::*;

#[test]
fn an_inline_if_holds_an_optional_beside_a_panic() {
    assert_heap_guard_output(
        r#"
fn step(n int) int?
    Some(n + 1) if n < 3 else panic("too far")

fn main()
    println(f"{step(1) ?? 0}")
"#,
        "2",
    );
}

#[test]
fn the_panic_branch_of_an_inline_if_stops_the_program() {
    assert_runtime_error(
        r#"
fn step(n int) int?
    Some(n + 1) if n < 3 else panic("too far")

fn main()
    println(f"{step(5) ?? 0}")
"#,
        "too far",
    );
}

#[test]
fn an_inline_if_starting_with_a_panic_holds_the_value_after_it() {
    assert_heap_guard_output(
        r#"
struct Point
    x int
    y int

fn none_below(n int) int?
    panic("negative") if n < 0 else None

fn point(n int) Point
    panic("negative") if n < 0 else Point(x: n, y: n * 2)

fn main()
    let p = point(3)
    println(f"{none_below(1) ?? 7} {p.x} {p.y}")
"#,
        "7 3 6",
    );
}

#[test]
fn a_match_holds_an_optional_or_a_struct_beside_a_panic_arm() {
    assert_heap_guard_output(
        r#"
struct Point
    x int
    y int

fn next(n int) int?
    match n < 3
        true: Some(n + 1)
        false: panic("too far")

fn point(n int) Point
    let p = match n
        0: panic("zero")
        _: Point(x: n, y: -n)
    p

fn main()
    let p = point(4)
    println(f"{next(2) ?? 0} {p.x} {p.y}")
"#,
        "3 4 -4",
    );
}

#[test]
fn a_bound_inline_if_holds_a_counted_value_beside_a_panic() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct Named
    name String
    count int

fn named(n int) Named?
    let r = Some(Named(name: f"n{n}", count: n)) if n < 3 else panic("too far")
    r

fn listed(n int) [int]
    let xs = List([n, n + 1]) if n < 3 else panic("too far")
    xs

fn main()
    let found = named(2)
    let label = match found
        Some(v): f"{v.name}/{v.count}"
        None: "none"
    println(f"{label} {listed(1).length()}")
"#,
        "n2/2 2",
    );
}

const DECLARED_DIVERGING: &str = r#"
struct Point
    x int
    y int

@diverges
fn fail(message String)
    panic(f"failed: {message}")

fn arm(n int) Point?
    match n
        0:
            if n == 0
                Some(Point(x: 1, y: 2))
            else
                panic("never")
        _: None

fn moved(n int) Point
    let why = f"bad {n}"
    Point(x: n, y: n) if n > 0 else panic(why)

fn nested(n int) int?
    Some(1) if n == 1 else (Some(2) if n == 2 else fail("nested"))
"#;

#[test]
fn a_declared_diverging_call_a_nested_if_or_a_block_arm_holds_the_other_value() {
    let program = format!(
        "{DECLARED_DIVERGING}
fn main()
    let a = arm(0)
    let m = moved(5)
    println(f\"{{(a ?? Point(x: 0, y: 0)).y}} {{m.x}} {{nested(1) ?? 0}} {{nested(2) ?? 0}}\")
"
    );
    assert_heap_guard_output(&program, "2 5 1 2");
}

#[test]
fn a_declared_diverging_call_in_a_nested_if_stops_the_program() {
    let program = format!(
        "{DECLARED_DIVERGING}
fn main()
    println(f\"{{nested(3) ?? 0}}\")
"
    );
    assert_runtime_error(&program, "failed: nested");
}

#[test]
fn a_panic_branch_given_a_built_message_stops_with_it() {
    let program = format!(
        "{DECLARED_DIVERGING}
fn main()
    println(f\"{{moved(-1).x}}\")
"
    );
    assert_runtime_error(&program, "bad -1");
}
