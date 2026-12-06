// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::super::utils::*;

/// Acceptance criterion: basic non-capturing lambda compiles and runs.
#[test]
fn test_lambda_basic() {
    assert_runs_with_output(
        r#"

fn main()
    let f = fn(x int) int: x * x
    println(f"{f(5)}")
    "#,
        "25",
    );
}

/// Lambda assigned to variable and called multiple times.
#[test]
fn test_lambda_called_multiple_times() {
    assert_runs_with_output(
        r#"

fn main()
    let double = fn(x int) int: x * 2
    println(f"{double(3)}")
    println(f"{double(7)}")
    "#,
        "6",
    );
}

/// Lambda with multiple parameters.
#[test]
fn test_lambda_multiple_params() {
    assert_runs_with_output(
        r#"

fn main()
    let add = fn(a int, b int) int: a + b
    println(f"{add(3, 4)}")
    "#,
        "7",
    );
}

/// Lambda passed as a function argument.
#[test]
fn test_lambda_passed_as_argument() {
    assert_runs_with_output(
        r#"

fn apply(f fn(x int) int, n int) int
    f(n)

fn main()
    let square = fn(x int) int: x * x
    println(f"{apply(square, 6)}")
    "#,
        "36",
    );
}

/// A closure whose signature ends in a colon takes the indented block below it
/// as its body when it is a call argument, as it does in a `let`.
#[test]
fn test_a_colon_closure_argument_runs_its_block_body() {
    assert_runs_with_output(
        r#"
fn apply(f fn(int) int, n int) int
    f(n)

fn main()
    let x = apply(fn(n int) int:
        let doubled = n * 2
        doubled + 1
    , 20)
    println(f"{x}")
"#,
        "41",
    );
}

/// A refused anonymous function is reported at its own signature, not at the
/// start of the file.
#[test]
fn a_refused_lambda_argument_is_reported_at_its_signature() {
    assert_compiler_error(
        r#"
fn ap(f fn(x int) int) int
    return f(1)

fn main()
    let s = ap(fn(x String) String: x)
    println(f"{s}")
"#,
        "let s = ap(fn(x String) String: x)\n   |                ^^^^^^^^^^^^^^^^^^^ Type mismatch",
    );
}
