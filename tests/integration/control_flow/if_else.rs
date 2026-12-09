// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_if_else_inline() {
    assert_operation_outputs(&[("if true: 1 else: 0", "1"), ("if false: 1 else: 0", "0")]);
}

#[test]
fn test_if_else_block() {
    assert_runs_with_output(
        r#"

let x = 10
let y = if x > 5
    x * 2
else
    x
print(f"{y}")
        "#,
        "20",
    );
}

#[test]
fn test_if_else_if_else() {
    assert_runs_with_output(
        r#"
let x = 5
let y = if x > 10
    100
else if x > 3
    50
else
    0
print(f"{y}")
    "#,
        "50",
    );
}

#[test]
fn test_nested_if() {
    assert_runs_with_output(
        r#"
let x = 15
let y = if x > 10
    if x > 20
        3
    else
        2
else
    1
print(f"{y}")
        "#,
        "2",
    );
}

#[test]
fn test_comparison_operators() {
    assert_operation_outputs(&[
        ("if 5 > 3: 1 else: 0", "1"),
        ("if 5 < 3: 1 else: 0", "0"),
        ("if 5 >= 5: 1 else: 0", "1"),
        ("if 5 <= 5: 1 else: 0", "1"),
        ("if 5 == 5: 1 else: 0", "1"),
        ("if 5 != 5: 1 else: 0", "0"),
    ]);
}

#[test]
fn test_logical_and() {
    assert_operation_outputs(&[
        ("if true and true: 1 else: 0", "1"),
        ("if true and false: 1 else: 0", "0"),
        ("if false and true: 1 else: 0", "0"),
        ("if false and false: 1 else: 0", "0"),
    ]);
}

#[test]
fn test_logical_or() {
    assert_operation_outputs(&[
        ("if true or true: 1 else: 0", "1"),
        ("if true or false: 1 else: 0", "1"),
        ("if false or true: 1 else: 0", "1"),
        ("if false or false: 1 else: 0", "0"),
    ]);
}

/// Runs `binding` (a declaration or assignment of `value` from a multi-line
/// if/else) followed by `guard`, an `if` statement on the next line, and checks
/// the guard sees the binding and runs on its own.
fn assert_if_after_block_if_value(binding: &str, guard: &str) {
    let program = format!(
        "
fn pick(flag bool) int
{binding}
{guard}
    value

fn main()
    println(f\"{{pick(true)}} {{pick(false)}}\")
"
    );
    assert_runs_with_output(&program, "0 2");
}

const LET_VALUE: &str = "    let value = if flag
        3
    else
        2";
const VAR_VALUE: &str = "    var value = if flag
        3
    else
        2";
const ASSIGNED_VALUE: &str = "    var value = 0
    value = if flag
        3
    else
        2";
const ONE_LINE_GUARD: &str = "    if value > 2: return 0";
const BLOCK_GUARD: &str = "    if value > 2
        return 0";

#[test]
fn test_one_line_if_after_let_bound_to_block_if_is_a_statement() {
    assert_if_after_block_if_value(LET_VALUE, ONE_LINE_GUARD);
}

#[test]
fn test_block_if_after_let_bound_to_block_if_is_a_statement() {
    assert_if_after_block_if_value(LET_VALUE, BLOCK_GUARD);
}

#[test]
fn test_one_line_if_after_var_bound_to_block_if_is_a_statement() {
    assert_if_after_block_if_value(VAR_VALUE, ONE_LINE_GUARD);
}

#[test]
fn test_block_if_after_var_bound_to_block_if_is_a_statement() {
    assert_if_after_block_if_value(VAR_VALUE, BLOCK_GUARD);
}

#[test]
fn test_one_line_if_after_assignment_of_block_if_is_a_statement() {
    assert_if_after_block_if_value(ASSIGNED_VALUE, ONE_LINE_GUARD);
}

#[test]
fn test_block_if_after_assignment_of_block_if_is_a_statement() {
    assert_if_after_block_if_value(ASSIGNED_VALUE, BLOCK_GUARD);
}

#[test]
fn test_unless_after_let_bound_to_block_if_is_a_statement() {
    assert_if_after_block_if_value(LET_VALUE, "    unless value < 3: return 0");
}

#[test]
fn test_if_after_let_bound_to_block_lambda_is_a_statement() {
    assert_runs_with_output(
        r#"
fn main()
    let next = fn(x int) int
        x + 1
    if next(1) > 1: println("guarded")
    println(f"{next(2)}")
"#,
        "guarded\n3",
    );
}
