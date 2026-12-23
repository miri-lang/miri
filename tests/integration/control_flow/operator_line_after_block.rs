// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A line that starts with an operator, written after an expression that ended
//! by closing an indented block, is a statement of its own. The block's dedent
//! ends the expression, so the operator never takes it as its left operand.

use crate::integration::utils::*;

#[test]
fn test_negative_tail_value_after_a_block_match_is_its_own_statement() {
    let code = "
fn f(x int?) int
    match x
        Some(v): return v
        None: return 0
    -1

fn main()
    println(f\"{f(Some(3))} {f(None)}\")
";
    assert_runs_with_output(code, "3 0");
}

#[test]
fn test_minus_line_after_a_match_bound_value_leaves_the_value_unchanged() {
    let code = "
fn main()
    let m = match 1
        1: 5
        _: 6
    -1
    println(f\"{m}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_plus_line_after_a_match_bound_value_leaves_the_value_unchanged() {
    let code = "
fn main()
    let m = match 1
        1: 5
        _: 6
    +1
    println(f\"{m}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_minus_line_after_a_block_if_value_leaves_the_value_unchanged() {
    let code = "
fn main()
    let c = true
    let m = if c
        5
    else
        6
    -1
    println(f\"{m}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_minus_line_after_a_block_bodied_lambda_is_its_own_statement() {
    let code = "
fn main()
    let f = fn(x int) int
        x
    -1
    println(f\"{f(5)}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_star_line_after_a_match_bound_value_is_refused_at_that_line() {
    let code = "
fn main()
    let m = match 1
        1: 5
        _: 6
    * 2
    println(f\"{m}\")
";
    assert_refused_at(code, "MER_PAR_001", "* 2");
}

#[test]
fn test_range_line_after_a_match_bound_value_is_refused_at_that_line() {
    let code = "
fn main()
    let m = match 1
        1: 5
        _: 6
    ..9
    println(f\"{m}\")
";
    assert_refused_at(code, "MER_PAR_001", "..9");
}

#[test]
fn test_operand_led_line_after_a_block_match_is_its_own_statement() {
    let code = "
fn main()
    let m = match 1
        1: 5
        _: 6
    0 - 1
    println(f\"{m}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_operator_before_a_block_match_on_the_same_line_takes_its_value() {
    let code = "
fn main()
    let m = 10 - match 1
        1: 5
        _: 6
    println(f\"{m}\")
";
    assert_runs_with_output(code, "5");
}

#[test]
fn test_arithmetic_over_a_valueless_match_is_reported_at_the_match() {
    let code = "
fn f(x int?) int
    let y = (match x: Some(v): println(\"a\"), None: println(\"b\")) - 1
    y

fn main()
    println(f\"{f(Some(3))}\")
";
    let refusal = assert_refused_at(code, "MER_TYP_002", "let y");
    // Column 14 is the `match` inside the parentheses: the subtraction's left
    // operand is where the expression starts.
    assert_eq!(refusal.column, Some(14), "{refusal:#?}");
}
