// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A block-valued `if` stands wherever an expression may: after `return`, and
//! as the block after a postfix conditional's `else`.

use super::utils::*;

#[test]
fn test_return_takes_a_block_if_whose_branch_holds_statements() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    return if flag
        let a = 1
        a + 1
    else
        3

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "2 3",
    );
}

#[test]
fn test_return_takes_a_block_unless() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    return unless flag
        10
    else
        let b = 20
        b * 2

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "40 10",
    );
}

#[test]
fn test_return_takes_a_block_else_if_chain() {
    assert_runs_with_output(
        r#"
use system.io

fn sign(n int) int
    return if n > 0
        1
    else if n < 0
        let negative = -1
        negative
    else
        0

fn main()
    println(f"{sign(5)} {sign(-5)} {sign(0)}")
"#,
        "1 -1 0",
    );
}

#[test]
fn test_return_keeps_the_postfix_conditional_on_one_line() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    return 1 if flag else 2

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "1 2",
    );
}

#[test]
fn test_return_if_without_a_block_below_still_guards_a_bare_return() {
    assert_runs_with_output(
        r#"
use system.io

fn report(flag bool)
    return if flag
    println("reached")

fn main()
    report(true)
    report(false)
"#,
        "reached",
    );
}

#[test]
fn test_postfix_else_takes_a_block_in_a_binding() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    let value = 3 if flag else
        let a = 1
        a + 1
    return value

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "3 2",
    );
}

#[test]
fn test_postfix_else_takes_a_block_in_an_assignment() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    var value = 0
    value = 3 unless flag else
        let a = 4
        a * 2
    return value

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "8 3",
    );
}

#[test]
fn test_postfix_else_takes_a_block_after_return() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(flag bool) int
    return 3 if flag else
        let a = 5
        a + 1

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "3 6",
    );
}

#[test]
fn test_a_lambda_returns_a_block_if_and_a_postfix_chain_ends_on_a_block() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let pick = fn(c bool) int
        return if c
            let a = 7
            a
        else
            8
    let w = 1 if false else 2 if false else
        let z = 9
        z
    println(f"{pick(true)} {pick(false)} {w}")
"#,
        "7 8 9",
    );
}

#[test]
fn test_return_block_if_with_branches_of_different_types_is_refused() {
    assert_compiler_error(
        r#"
fn pick(flag bool) int
    return if flag
        let a = 1
        a
    else
        "three"

fn main()
    pick(true)
"#,
        "Conditional branches must have the same type",
    );
}

#[test]
fn test_postfix_else_with_nothing_indented_below_is_refused() {
    assert_compiler_error(
        r#"
fn pick(flag bool) int
    let value = 3 if flag else
    return value

fn main()
    pick(true)
"#,
        "Unexpected Token",
    );
}
