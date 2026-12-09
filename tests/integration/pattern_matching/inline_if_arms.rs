// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A match arm whose body, written after the colon, is an inline `if` or
//! `unless`: the arm holds whatever statement an inline `if` body may hold,
//! as it does when the `if` sits on the line below the arm.

use super::utils::*;

#[test]
fn test_an_inline_if_arm_may_return_from_the_function() {
    assert_runs_with_output(
        r#"
fn f(x int?) int
    match x
        Some(v): if v > 0: return 1
        None: return 0
    2

fn main()
    println(f"{f(Some(5))} {f(Some(-1))} {f(None)}")
"#,
        "1 2 0",
    );
}

#[test]
fn test_an_inline_if_arm_may_assign_to_a_variable() {
    assert_runs_with_output(
        r#"
fn f(x int?)
    var total = 0
    match x
        Some(v): if v > 0: total = v
        None: total = 1
    println(f"{total}")

fn main()
    f(Some(5))
    f(Some(-1))
    f(None)
"#,
        "5\n0\n1",
    );
}

#[test]
fn test_an_inline_if_arm_may_compound_assign() {
    assert_runs_with_output(
        r#"
fn main()
    var total = 0
    for x in [Some(3), None, Some(-2), Some(4)]
        match x
            Some(v): if v > 0: total += v
            None: total -= 100
    println(f"{total}")
"#,
        "-93",
    );
}

#[test]
fn test_inline_if_arms_may_continue_and_break_the_loop() {
    assert_runs_with_output(
        r#"
fn main()
    var seen = 0
    for x in [Some(1), Some(-1), Some(2), None, Some(5)]
        match x
            Some(v): if v < 0: continue
            None: if seen > 0: break
        seen += 1
    println(f"{seen}")
"#,
        "2",
    );
}

#[test]
fn test_an_inline_unless_arm_may_return_from_the_function() {
    assert_runs_with_output(
        r#"
fn f(x int?) int
    match x
        Some(v): unless v > 0: return 1
        None: return 0
    2

fn main()
    println(f"{f(Some(5))} {f(Some(-1))} {f(None)}")
"#,
        "2 1 0",
    );
}

#[test]
fn test_an_inline_if_arm_with_an_else_may_return_from_either_branch() {
    assert_runs_with_output(
        r#"
fn f(x int?) int
    match x
        Some(v): if v > 0: return 1 else: return -1
        None: return 0

fn main()
    println(f"{f(Some(5))} {f(Some(-1))} {f(None)}")
"#,
        "1 -1 0",
    );
}

/// In an inline match an arm ends at the comma, so an `if` there is a
/// conditional value whose branches are values.
#[test]
fn test_an_inline_if_else_arm_in_an_inline_match_supplies_its_value() {
    assert_runs_with_output(
        r#"
fn f(x int?) int
    match x: Some(v): if v > 0: 1 else: 2, None: 0

fn main()
    println(f"{f(Some(5))} {f(Some(-1))} {f(None)}")
"#,
        "1 2 0",
    );
}

#[test]
fn test_an_inline_if_else_arm_still_supplies_the_match_value() {
    assert_runs_with_output(
        r#"
fn f(x int?) int
    let r = match x
        Some(v): if v > 0: 10 else: 20
        None: 0
    r

fn main()
    println(f"{f(Some(5))} {f(Some(-1))} {f(None)}")
"#,
        "10 20 0",
    );
}

#[test]
fn test_an_inline_if_arm_without_else_cannot_supply_the_match_value() {
    assert_compiler_error(
        r#"
fn f(x int?) int
    let r = match x
        Some(v): if v > 0: 10
        None: 0
    r

fn main()
    println(f"{f(None)}")
"#,
        "this expression produces no value",
    );
}
