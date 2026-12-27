// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The ownership checks walk a block-valued branch as the scope it is.
//!
//! `let v = if c` with an indented block of statements ending on a value is
//! a scope of its own, as an `if` statement's body is. A binding the block
//! declares shadows an outer one for the block alone, so moving it leaves
//! the outer binding as it was; a resource it leaves unconsumed is warned
//! about when the block ends; and a linear value is consumed exactly once
//! on every path, as in the statement form of the same program.

use super::super::utils::*;
use crate::utils::miri_check_json;

const RESOURCE: &str = r#"
use system.io
class R
    var id int
    fn drop(self)
        println(f"drop {self.id}")
"#;

const LINEAR_TAKER: &str = r#"
fn take(x Linear<int>) int
    return 1
"#;

/// Each diagnostic checking `source` reports: its severity, code, line and
/// message.
fn diagnostics_of(source: &str) -> Vec<(String, String, usize, String)> {
    (miri_check_json(source).diagnostics.into_iter())
        .map(|d| {
            let code = d.code.unwrap_or_default();
            (d.severity, code, d.line.unwrap_or_default(), d.message)
        })
        .collect()
}

/// The line of the first line of `source` containing `marker`.
fn line_of(source: &str, marker: &str) -> usize {
    (source.lines().position(|line| line.contains(marker)))
        .map(|index| index + 1)
        .unwrap_or_else(|| panic!("'{marker}' is in the program:\n{source}"))
}

/// What checking `source` reports, without the lines: the severity, code
/// and message of each diagnostic, for comparing two layouts of a program.
fn findings_of(source: &str) -> Vec<(String, String, String)> {
    (diagnostics_of(source).into_iter())
        .map(|(severity, code, _, message)| (severity, code, message))
        .collect()
}

/// Asserts checking `source` reports exactly `expected`, each a code with
/// the marker of the line it points at.
fn assert_reports_exactly(source: &str, expected: &[(&str, &str)]) {
    let reported: Vec<(String, usize)> = (diagnostics_of(source).into_iter())
        .map(|(_, code, line, _)| (code, line))
        .collect();
    let expected: Vec<(String, usize)> = (expected.iter())
        .map(|&(code, marker)| (code.to_string(), line_of(source, marker)))
        .collect();
    assert_eq!(reported, expected, "{source}");
}

#[test]
fn a_move_of_a_shadowing_binding_in_a_block_branch_leaves_the_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let a = R(1)
    let v = if true
        let a = R(2)
        let moved = a
        moved.id
    else
        0
    println(f"{a.id} {v}")
"#
    );
    assert_heap_guard_output(&source, "drop 2\n1 2\ndrop 1");
}

#[test]
fn a_move_of_the_outer_binding_in_a_block_branch_is_refused_after_the_if() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let a = R(1)
    let v = if true
        let moved = a
        moved.id
    else
        0
    println(f"{a.id} {v}")
"#
    );
    let expected = [
        ("MER_OWN_001", "let moved = a"),
        ("MER_OWN_003", "println(f\"{a.id}"),
    ];
    assert_reports_exactly(&source, &expected);
}

#[test]
fn a_resource_left_unconsumed_in_a_block_branch_is_warned_as_in_an_if_statement() {
    let expression = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let v = if true
        let r = R(2)
        r.id + 3
    else
        0
    println(f"{v}")
"#
    );
    let statement = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    var v = 0
    if true
        let r = R(2)
        v = r.id + 3
    else
        v = 0
    println(f"{v}")
"#
    );
    assert_reports_exactly(&expression, &[("MER_OWN_001", "let r = R(2)")]);
    assert_reports_exactly(&statement, &[("MER_OWN_001", "let r = R(2)")]);
    assert_heap_guard_output(&expression, "drop 2\n5");
}

#[test]
fn a_resource_a_block_branch_ends_on_is_stored_without_a_warning() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let kept = if true
        let r = R(2)
        r
    else
        R(3)
    println(f"{kept.id}")
"#
    );
    assert_reports_exactly(&source, &[("MER_OWN_001", "let kept")]);
    assert_heap_guard_output(&source, "2\ndrop 2");
}

#[test]
fn a_linear_binding_in_a_block_branch_is_refused_as_in_an_if_statement() {
    let expression = r#"
fn f(p Linear<int>) int
    let b = if true
        let l = p
        1
    else
        0
    return b
fn main()
    println("x")
"#;
    let statement = r#"
fn f(p Linear<int>) int
    var b = 0
    if true
        let l = p
        b = 1
    else
        b = 0
    return b
fn main()
    println("x")
"#;
    let reported = diagnostics_of(expression);
    assert_eq!(findings_of(expression), findings_of(statement));
    let codes: Vec<(&str, &str)> = (reported.iter())
        .map(|(severity, code, _, _)| (severity.as_str(), code.as_str()))
        .collect();
    assert_eq!(codes, [("error", "MER_OWN_002"), ("error", "MER_OWN_002")]);
    let unconsumed = &reported[0];
    assert_eq!(
        unconsumed.3,
        "Linear variable 'l' must be consumed exactly once"
    );
    let one_branch = &reported[1];
    assert_eq!(one_branch.2, line_of(expression, "if true"));
    assert!(
        (one_branch.3).starts_with("Linear variable 'p' is consumed in one branch but not"),
        "{reported:#?}"
    );
}

#[test]
fn a_linear_value_consumed_in_every_block_branch_is_accepted() {
    let source = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn f(p Linear<int>) int
    let b = if true
        let l = p
        take(l)
    else
        take(p)
    return b
fn main()
    println("x")
"#
    );
    assert_runs_with_output(&source, "x");
}

/// Each `if` of the chain joins its own two branches: the inner one, whose
/// `else` alone consumes `p`, and the outer one, whose first branch does.
#[test]
fn a_linear_value_consumed_in_some_branches_of_an_else_if_chain_is_refused_at_each_if() {
    let expression = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn f(p Linear<int>, c int) int
    let b = if c == 1
        let l = p
        take(l)
    else if c == 2
        let n = 2
        n
    else
        take(p)
    return b
fn main()
    println("x")
"#
    );
    let statement = format!(
        "{LINEAR_TAKER}{}",
        r#"
fn f(p Linear<int>, c int) int
    var b = 0
    if c == 1
        let l = p
        b = take(l)
    else if c == 2
        let n = 2
        b = n
    else
        b = take(p)
    return b
fn main()
    println("x")
"#
    );
    let inner_then_outer = [
        ("MER_OWN_002", "else if c == 2"),
        ("MER_OWN_002", "if c == 1"),
    ];
    assert_reports_exactly(&expression, &inner_then_outer);
    assert_eq!(findings_of(&expression), findings_of(&statement));
}

#[test]
fn a_move_of_a_shadowing_binding_in_a_several_statement_match_arm_leaves_the_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let a = R(1)
    let n = 3
    let v = match n
        3:
            let a = R(2)
            let moved = a
            moved.id
        _: 0
    println(f"{a.id} {v}")
"#
    );
    assert_heap_guard_output(&source, "drop 2\n1 2\ndrop 1");
}

#[test]
fn a_move_of_a_shadowing_binding_in_a_block_branch_of_a_match_arm_leaves_the_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let a = R(1)
    let n = 3
    let v = match n
        3: if true
            let a = R(2)
            let moved = a
            moved.id
        else
            0
        _: 0
    println(f"{a.id} {v}")
"#
    );
    assert_heap_guard_output(&source, "drop 2\n1 2\ndrop 1");
}

#[test]
fn a_move_of_a_shadowing_binding_in_a_nested_block_branch_leaves_each_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let a = R(1)
    let v = if true
        let a = R(2)
        let w = if true
            let a = R(3)
            let moved = a
            moved.id
        else
            0
        a.id * 10 + w
    else
        0
    println(f"{a.id} {v}")
"#
    );
    assert_heap_guard_output(&source, "drop 3\ndrop 2\n1 23\ndrop 1");
}

#[test]
fn a_move_of_a_shadowing_binding_in_an_else_if_block_branch_leaves_the_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn pick(c int) int
    let a = R(1)
    let v = if c == 1
        0
    else if c == 2
        let a = R(2)
        let moved = a
        moved.id
    else
        5
    return a.id * 10 + v
fn main()
    println(f"{pick(2)}")
"#
    );
    assert_heap_guard_output(&source, "drop 2\ndrop 1\n12");
}

#[test]
fn a_move_of_a_shadowing_binding_in_a_block_branch_of_a_lambda_leaves_the_outer_binding() {
    let source = format!(
        "{RESOURCE}{}",
        r#"
fn main()
    let f = fn(c bool) int
        let a = R(1)
        let v = if c
            let a = R(2)
            let moved = a
            moved.id
        else
            0
        return a.id * 10 + v
    println(f"{f(true)}")
"#
    );
    assert_heap_guard_output(&source, "drop 2\ndrop 1\n12");
}
