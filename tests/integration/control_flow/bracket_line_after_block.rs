// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A line that starts with `(` or `[`, written after an expression that ended
//! by closing an indented block, is a statement of its own. The block's dedent
//! ends the expression, so the bracket never calls or indexes it. A bracket on
//! the same line as the token before it still continues that expression.

use crate::integration::utils::*;

#[test]
fn test_parenthesised_line_after_a_block_if_value_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let base = if which == 0
        3
    else
        4
    (base + 1) * 2

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "8 10");
}

#[test]
fn test_parenthesised_line_after_a_block_match_value_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let base = match which
        0: 3
        _: 4
    (base + 1) * 2

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "8 10");
}

#[test]
fn test_parenthesised_line_after_a_block_lambda_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let shift = fn(x int) int
        let moved = x + which
        return moved
    (shift(1) + 1) * 2

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "4 6");
}

#[test]
fn test_parenthesised_line_after_a_block_match_statement_is_its_own_statement() {
    let code = "
fn pick(x int?) int
    match x
        Some(v): return v
        None: println(\"none\")
    (1 + 2) * 2

fn main()
    println(f\"{pick(Some(5))} {pick(None)}\")
";
    assert_runs_with_output(code, "none\n5 6");
}

#[test]
fn test_list_line_after_a_block_if_value_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let base = if which == 0
        3
    else
        4
    [1, 2].length() + base

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "5 6");
}

#[test]
fn test_list_line_after_a_block_match_value_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let base = match which
        0: 3
        _: 4
    [1, 2].length() + base

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "5 6");
}

#[test]
fn test_list_line_after_a_block_lambda_is_its_own_statement() {
    let code = "
fn pick(which int) int
    let shift = fn(x int) int
        let moved = x + which
        return moved
    [1, 2].length() + shift(1)

fn main()
    println(f\"{pick(0)} {pick(1)}\")
";
    assert_runs_with_output(code, "3 4");
}

#[test]
fn test_call_after_the_closer_of_a_multi_line_call_still_calls_its_result() {
    let code = "
fn keep(f fn(int) int) fn(int) int
    f

fn main()
    let doubled = keep(fn(x int) int
        let twice = x * 2
        return twice
    )(5)
    println(f\"{doubled}\")
";
    assert_runs_with_output(code, "10");
}

#[test]
fn test_index_after_the_closer_of_a_multi_line_call_still_indexes_its_result() {
    let code = "
use system.collections.list

fn table(f fn(int) int) [int]
    List([f(1), f(2), f(3)])

fn main()
    let second = table(fn(x int) int
        let twice = x * 2
        return twice
    )[1]
    println(f\"{second}\")
";
    assert_runs_with_output(code, "4");
}

#[test]
fn test_call_on_the_same_line_as_a_one_line_if_else_takes_the_else_value() {
    let code = "
fn triple(x int) int
    x * 3

fn main()
    let flag = false
    let picked = if flag: 0 else: triple(4)
    let indexed = if flag: 0 else: [7, 8, 9][2]
    println(f\"{picked} {indexed}\")
";
    assert_runs_with_output(code, "12 9");
}

#[test]
fn test_parenthesised_line_after_a_one_line_if_else_is_its_own_statement() {
    let code = "
fn pick(flag bool) int
    let base = if flag: 3 else: 4
    (base + 1) * 2

fn main()
    println(f\"{pick(true)} {pick(false)}\")
";
    assert_runs_with_output(code, "8 10");
}

#[test]
fn test_method_chain_after_the_closer_of_a_multi_line_call_still_applies_to_its_result() {
    let code = "
use system.collections.list

fn table(f fn(int) int) [int]
    List([f(1), f(2), f(3)])

fn main()
    let count = table(fn(x int) int
        let twice = x * 2
        return twice
    ).length()
    let last = table(fn(x int) int
        let twice = x * 2
        return twice
    )
        .get(2)
    println(f\"{count} {last}\")
";
    assert_runs_with_output(code, "3 6");
}
