// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A lambda that declares its return type and whose block ends on an `if`
//! statement returns what that statement's branches end on, as a named
//! function's body does: each branch value is held at the declared type, and
//! one the declared type cannot hold is refused at that branch.

use super::super::utils::*;

#[test]
fn a_lambda_ending_on_an_if_returns_its_branch_values() {
    assert_heap_guard_output(
        r#"
fn main()
    let f = fn(c bool) int?
        if c: 1
        else: None
    println(f"{f(true)} {f(false)}")
"#,
        "Some(1) None",
    );
}

#[test]
fn a_lambda_ending_on_nested_ifs_returns_from_every_branch() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 3
    let label = fn(k int) String
        if k < 0
            f"neg{n}"
        else
            if k == 0: "zero"
            else: f"pos{k}"
    println(f"{label(-1)} {label(0)} {label(7)}")
"#,
        "neg3 zero pos7",
    );
}

#[test]
fn a_lambda_ending_on_an_if_whose_branches_return_works_as_a_named_function() {
    assert_heap_guard_output(
        r#"
fn main()
    let pick = fn(c bool) int
        let base = 10
        if c
            return base + 1
        else
            base - 1
    println(f"{pick(true)} {pick(false)}")
"#,
        "11 9",
    );
}

#[test]
fn a_branch_the_declared_type_cannot_hold_is_refused_at_that_branch() {
    let code = r#"
fn main()
    let f = fn(c bool) int
        if c: 1
        else: "two"
    println(f"{f(true)}")
"#;
    let refusal = assert_refused_at(code, "MER_TYP_002", "else: \"two\"");
    assert!(refusal.message.contains("expected int"), "{refusal:#?}");
}
