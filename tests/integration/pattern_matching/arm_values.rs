// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A match arm written as a block has the value of the statement it ends on:
//! an expression, or an `if` with an `else`, whose value is the value of the
//! branch that runs, as the same `if` ending a function body is.

use super::utils::*;

#[test]
fn test_an_arm_ending_in_an_if_else_has_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(candidate int?, bound int) int
    match candidate
        None: 0
        Some(value)
            if value < bound: 1
            else: 2

fn main()
    println(f"{pick(Some(3), 5)} {pick(Some(9), 5)} {pick(None, 5)}")
"#,
        "1 2 0",
    );
}

#[test]
fn test_an_arm_ending_in_an_else_if_chain_has_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn sign(candidate int?) String
    match candidate
        None: "none"
        Some(value)
            let doubled = value * 2
            if doubled < 0
                "negative"
            else if doubled == 0
                "zero"
            else
                "positive"

fn main()
    println(f"{sign(Some(-4))} {sign(Some(0))} {sign(Some(7))} {sign(None)}")
"#,
        "negative zero positive none",
    );
}

#[test]
fn test_an_arm_ending_in_an_if_else_holding_a_match_has_its_value() {
    assert_runs_with_output(
        r#"
use system.io

fn depth(outer int?, inner int?) int
    match outer
        None: 0
        Some(o)
            if o > 0
                match inner
                    Some(i): o + i
                    None: o
            else: -1

fn main()
    println(f"{depth(Some(2), Some(3))} {depth(Some(2), None)} {depth(Some(0), None)} {depth(None, None)}")
"#,
        "5 2 -1 0",
    );
}

#[test]
fn test_a_recursive_insert_over_an_enum_ends_its_arm_in_an_if_else() {
    assert_runs_with_output(
        r#"
use system.io

enum Tree
    Leaf
    Node(Tree, int, Tree)

fn insert(tree Tree, value int) Tree
    match tree
        Tree.Leaf: Tree.Node(Tree.Leaf, value, Tree.Leaf)
        Tree.Node(left, key, right)
            if value < key: Tree.Node(insert(left, value), key, right)
            else: Tree.Node(left, key, insert(right, value))

fn walk(tree Tree) String
    match tree
        Tree.Leaf: ""
        Tree.Node(left, key, right): f"{walk(left)}{key} {walk(right)}"

fn main()
    var tree = Tree.Leaf
    for v in [5, 2, 8, 1]
        tree = insert(tree, v)
    println(walk(tree))
"#,
        "1 2 5 8 ",
    );
}

#[test]
fn test_an_arm_ending_in_an_if_else_with_one_returning_branch_has_the_other_value() {
    assert_runs_with_output(
        r#"
use system.io

fn guarded(candidate int?) int
    match candidate
        None: 0
        Some(value)
            if value < 0
                return -100
            else
                value + 1

fn main()
    println(f"{guarded(Some(-1))} {guarded(Some(4))}")
"#,
        "-100 5",
    );
}

#[test]
fn test_a_statement_match_may_end_an_arm_in_an_if_else_of_writes() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    var small = 0
    var label = ""
    match Some(3)
        Some(v)
            if v < 5: small = v
            else: label = "big"
        None: label = "none"
    println(f"{small} [{label}]")
"#,
        "3 []",
    );
}

#[test]
fn test_branches_of_an_arm_if_that_disagree_are_refused_at_the_branch() {
    let code = r#"
use system.io

fn pick(candidate int?) int
    match candidate
        None: 0
        Some(value)
            if value < 3: 1
            else: "two"

fn main()
    println(f"{pick(Some(1))}")
"#;
    assert_refused_at(code, "MER_TYP_002", "else: \"two\"");
}

#[test]
fn test_an_arm_ending_in_an_if_without_an_else_is_refused_at_the_if() {
    let code = r#"
use system.io

fn pick(candidate int?) int
    match candidate
        None: 0
        Some(value)
            let doubled = value * 2
            if doubled < 3: println("small")

fn main()
    println(f"{pick(Some(1))}")
"#;
    assert_first_error_on_line(code, "if doubled < 3");
}

/// Asserts the first error `code` is refused with is reported on the line
/// holding `marker`, never at the start of the file.
fn assert_first_error_on_line(code: &str, marker: &str) {
    let line = (code.lines().position(|line| line.contains(marker)))
        .map(|index| index + 1)
        .unwrap_or_else(|| panic!("'{marker}' is in the program:\n{code}"));
    let envelope = crate::utils::miri_check_json(code);
    let first = (envelope.diagnostics.iter())
        .find(|d| d.severity == "error")
        .unwrap_or_else(|| panic!("the program is refused:\n{code}"));
    assert_eq!(first.line, Some(line), "the refusal: {first:#?}");
}
