// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A loop whose condition never stops it (`while true`, `forever`) and that
//! holds no `break` of its own never finishes: only a `return` leaves it, so
//! a function ending in one needs no value after it. A `break` that leaves it
//! makes the end reachable again, and the missing value is refused.

use super::utils::*;

#[test]
fn a_function_ending_in_while_true_left_by_return_returns_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn first_square_above(limit int) int?
    var n = 0
    while true
        if n * n > limit: return Some(n)
        n += 1

fn main()
    println(f"{first_square_above(10)}")
"#,
        "Some(4)",
    );
}

#[test]
fn a_function_ending_in_forever_left_by_return_returns_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn first_square_above(limit int) int
    var n = 0
    forever
        if n * n > limit: return n
        n += 1

fn main()
    println(f"{first_square_above(30)}")
"#,
        "6",
    );
}

#[test]
fn a_function_ending_in_do_while_true_left_by_return_returns_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn first_square_above(limit int) int
    var n = 0
    do
        if n * n > limit: return n
        n += 1
    while true

fn main()
    println(f"{first_square_above(3)}")
"#,
        "2",
    );
}

#[test]
fn a_break_in_a_nested_loop_does_not_leave_the_endless_loop() {
    assert_runs_with_output(
        r#"
use system.io

fn first_row_over(limit int) int
    var row = 0
    while true
        var total = 0
        for i in 0..10
            if i > row: break
            total += i
        if total > limit: return row
        row += 1

fn main()
    println(f"{first_row_over(20)}")
"#,
        "6",
    );
}

#[test]
fn a_match_arm_ending_in_while_true_needs_no_value() {
    assert_runs_with_output(
        r#"
use system.io

fn first_above(limit int?) int?
    match limit
        None: None
        Some(l)
            var n = 0
            while true
                if n > l: return Some(n)
                n += 1

fn main()
    println(f"{first_above(Some(3))} {first_above(None)}")
"#,
        "Some(4) None",
    );
}

#[test]
fn a_while_true_with_a_break_and_no_value_after_it_is_missing_a_return() {
    assert_compiler_error(
        r#"
fn first_square_above(limit int) int
    var n = 0
    while true
        if n * n > limit: break
        n += 1

fn main()
    first_square_above(10)
"#,
        "Missing return statement",
    );
}

#[test]
fn a_forever_with_a_break_and_no_value_after_it_is_missing_a_return() {
    assert_compiler_error(
        r#"
fn first_square_above(limit int) int
    var n = 0
    forever
        if n * n > limit: break
        n += 1

fn main()
    first_square_above(10)
"#,
        "Missing return statement",
    );
}

#[test]
fn a_break_in_a_match_arm_leaves_the_endless_loop() {
    assert_compiler_error(
        r#"
fn first_some(limit int) int
    var n = 0
    forever
        match n > limit
            true: break
            false: n += 1

fn main()
    first_some(10)
"#,
        "Missing return statement",
    );
}

#[test]
fn a_function_ending_in_while_let_is_missing_a_return() {
    assert_compiler_error(
        r#"
fn next(i int) int?
    if i < 3: return Some(i)
    None

fn first_over_ten() int
    var i = 0
    while let Some(x) = next(i)
        if x > 10: return x
        i += 1

fn main()
    first_over_ten()
"#,
        "Missing return statement",
    );
}

#[test]
fn a_while_true_with_a_break_followed_by_a_value_returns_it() {
    assert_runs_with_output(
        r#"
use system.io

fn first_square_above(limit int) int
    var n = 0
    while true
        if n * n > limit: break
        n += 1
    n

fn main()
    println(f"{first_square_above(10)}")
"#,
        "4",
    );
}

#[test]
fn a_while_on_a_condition_of_its_own_is_missing_a_return() {
    assert_compiler_error(
        r#"
fn first_square_above(limit int) int
    var n = 0
    while n < 100
        if n * n > limit: return n
        n += 1

fn main()
    first_square_above(10)
"#,
        "Missing return statement",
    );
}

#[test]
fn a_diverging_function_may_end_in_an_endless_loop() {
    assert_type_checks(
        r#"
use system.io

@diverges
fn serve()
    while true
        println("waiting")

fn main()
    serve()
"#,
    );
}

#[test]
fn a_diverging_function_ending_in_a_loop_left_by_break_can_finish() {
    assert_compiler_error(
        r#"
@diverges
fn serve()
    forever
        break

fn main()
    serve()
"#,
        "must not finish",
    );
}
