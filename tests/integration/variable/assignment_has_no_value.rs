// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An assignment writes its target and has no value. Reading the value of
//! one, plain or compound, is refused at the assignment (MER_TYP_103) with
//! the repair: write the assignment on its own line, then read the target.
//! The rule is the same whatever the target is: a variable, a field, an
//! element, a map entry or an appended string, and wherever the value would
//! be read: an initializer, an argument, an operand, a returned value, a
//! condition, the end of a function, a lambda, a branch or an arm whose value
//! is read. An assignment standing as a statement, or ending a branch, an
//! arm or a lambda whose value nobody reads, is accepted.

use super::utils::*;
use crate::utils::miri_check_json;

const CODE: &str = "MER_TYP_103";

/// Asserts `program` is refused at the line marked `READ` and nowhere else,
/// with a message naming the assignment's target `target` and a repair that
/// writes the assignment on its own line and then reads the target.
fn assert_refused_read(program: &str, target: &str) {
    let help = assert_only_refusal(program, target);
    assert!(
        help.contains("on its own line") && help.contains(&format!("then read `{target}`")),
        "the refusal gives the repair: {help}"
    );
}

/// Asserts `program` is refused once, at the line marked `READ`, naming
/// `target`, and returns the refusal's help.
fn assert_only_refusal(program: &str, target: &str) -> String {
    let diagnostic = assert_refused_at(program, CODE, "READ");
    let spelled = format!("`{target}`");
    assert!(
        diagnostic.message.contains(&spelled) && diagnostic.message.contains("has no value"),
        "the refusal names the target {spelled} and the rule: {diagnostic:#?}"
    );
    let errors: Vec<_> = (miri_check_json(program).diagnostics.into_iter())
        .filter(|d| d.severity == "error")
        .collect();
    assert_eq!(errors.len(), 1, "one refusal, nothing else: {errors:#?}");
    diagnostic.help.unwrap_or_default()
}

#[test]
fn binding_the_value_of_a_compound_assignment_is_refused() {
    assert_refused_read(
        r#"
fn main()
    var x = 5
    let y = (x += 2) // READ
    println(f"{y}")
"#,
        "x",
    );
}

#[test]
fn binding_the_value_of_a_plain_assignment_is_refused() {
    assert_refused_read(
        r#"
fn main()
    var x = 5
    let y = (x = 3) // READ
    println(f"{y}")
"#,
        "x",
    );
}

#[test]
fn binding_the_value_of_a_map_entry_assignment_is_refused() {
    assert_refused_read(
        r#"
use system.collections.map

fn main()
    var m = {1: 5}
    let w = (m[1] += 2) // READ
    println(f"{w}")
"#,
        "m[1]",
    );
}

#[test]
fn binding_the_value_of_an_element_assignment_is_refused() {
    assert_refused_read(
        r#"
fn main()
    var a = [5, 6]
    let z = (a[0] += 2) // READ
    println(f"{z}")
"#,
        "a[0]",
    );
}

#[test]
fn binding_the_value_of_a_field_assignment_is_refused() {
    assert_refused_read(
        r#"
class Counter
    var n int

fn main()
    var c = Counter(n: 1)
    let v = (c.n = 4) // READ
    println(f"{v}")
"#,
        "c.n",
    );
}

#[test]
fn binding_the_value_of_an_appended_string_is_refused() {
    assert_refused_read(
        r#"
fn main()
    var s = "a"
    let t = (s += "b") // READ
    println(t)
"#,
        "s",
    );
}

#[test]
fn passing_an_assignment_as_an_argument_is_refused() {
    assert_refused_read(
        r#"
fn show(n int)
    println(f"{n}")

fn main()
    var x = 0
    show(x = 3) // READ
"#,
        "x",
    );
}

#[test]
fn an_assignment_as_an_operand_is_refused() {
    assert_refused_read(
        r#"
fn main()
    var x = 0
    let y = (x = 3) + 1 // READ
    println(f"{y}")
"#,
        "x",
    );
}

#[test]
fn returning_an_assignment_is_refused() {
    assert_refused_read(
        r#"
fn reset(x out int) int
    return (x = 0) // READ

fn main()
    var x = 4
    println(f"{reset(out x)}")
"#,
        "x",
    );
}

#[test]
fn a_function_ending_on_a_compound_assignment_is_refused() {
    assert_refused_read(
        r#"
fn f(a int) int
    var b = a
    b += 2 // READ

fn main()
    println(f"{f(10)}")
"#,
        "b",
    );
}

/// Asserts `program` is refused at the line marked `READ` and nowhere else,
/// for an assignment to `target` ending a branch or an arm whose value is
/// read, with the repair of ending it on a value after the assignment.
fn assert_refused_branch(program: &str, target: &str) {
    let help = assert_only_refusal(program, target);
    assert!(
        help.contains("on its own line")
            && help.contains(&format!(
                "end the branch on the value it should yield, such as `{target}`"
            )),
        "the refusal gives the repair: {help}"
    );
}

#[test]
fn an_if_whose_branch_ends_on_an_assignment_bound_by_let_is_refused() {
    assert_refused_branch(
        r#"
fn main()
    var a = 3
    let v = if a > 1
        a = 1 // READ
    else
        2
    println(f"{v}")
"#,
        "a",
    );
}

#[test]
fn each_branch_ending_on_an_assignment_bound_by_let_is_refused() {
    let program = r#"
fn main()
    var a = 3
    let v = if a > 1
        a = 1 // READ
    else
        a = 2 // READ
    println(f"{v}")
"#;
    let errors: Vec<_> = (miri_check_json(program).diagnostics.into_iter())
        .filter(|d| d.severity == "error")
        .collect();
    let lines: Vec<_> = errors.iter().map(|d| (d.code.as_deref(), d.line)).collect();
    assert_eq!(
        lines,
        [(Some(CODE), Some(5)), (Some(CODE), Some(7))],
        "{errors:#?}"
    );
}

#[test]
fn a_match_arm_ending_on_an_assignment_that_is_read_is_refused() {
    assert_refused_branch(
        r#"
fn main()
    var a = 3
    let v = match a
        1: a = 7 // READ
        _: 0
    println(f"{v}")
"#,
        "a",
    );
}

#[test]
fn a_lambda_returning_an_assignment_is_refused() {
    assert_refused_read(
        r#"
fn main()
    let add = fn(n int) int
        var total = 1
        total += n // READ
    println(f"{add(2)}")
"#,
        "total",
    );
}

#[test]
fn a_chained_assignment_is_refused_at_the_inner_one() {
    assert_refused_read(
        r#"
fn main()
    var p = 0
    var q = 0
    p = q = 3 // READ
    println(f"{p} {q}")
"#,
        "q",
    );
}

#[test]
fn an_assignment_as_an_if_condition_is_refused_offering_a_comparison() {
    let help = assert_only_refusal(
        r#"
fn main()
    var done = false
    if done = true // READ
        println("entered")
"#,
        "done",
    );
    assert!(
        help.contains("`==`") && help.contains("on its own line"),
        "the refusal offers the comparison and the assignment: {help}"
    );
}

#[test]
fn an_assignment_as_a_while_condition_is_refused_offering_a_comparison() {
    let help = assert_only_refusal(
        r#"
fn main()
    var going = true
    while going = false // READ
        println("looped")
"#,
        "going",
    );
    assert!(
        help.contains("`==`"),
        "the refusal offers the comparison: {help}"
    );
}

#[test]
fn an_assignment_in_a_conditional_expression_condition_is_refused() {
    let help = assert_only_refusal(
        r#"
fn main()
    var done = false
    let label = "yes" if (done = true) else "no" // READ
    println(label)
"#,
        "done",
    );
    assert!(
        help.contains("`==`"),
        "the refusal offers the comparison: {help}"
    );
}

#[test]
fn the_repairs_compile_and_read_the_target() {
    assert_runs_with_output(
        r#"
use system.collections.map

fn f(a int) int
    var b = a
    b += 2
    b

fn main()
    var x = 5
    x += 2
    let y = x
    var m = {1: 5}
    m[1] += 2
    let w = m[1]
    var s = "a"
    s += "b"
    let t = s
    var p = 0
    var q = 0
    q = 3
    p = q
    var done = false
    if done == true
        println("entered")
    println(f"{y} {w} {t} {p} {q} {f(10)}")
"#,
        "7 7 ab 3 3 12",
    );
}

#[test]
fn assignments_nobody_reads_are_accepted() {
    assert_runs_with_output(
        r#"
fn set(x out int, v int)
    x = v

fn main()
    var a = 0
    var k = 2
    if k > 1
        a = 1
    else
        a = 2
    if k > 5: (a += 10) else: (a += 20)
    match k
        2: a += 100
        _: a = 0
    let note = fn(n int)
        var seen = 0
        seen = n
    note(4)
    set(out k, 9)
    println(f"{a} {k}")
"#,
        "121 9",
    );
}

#[test]
fn branches_nobody_reads_may_mix_an_assignment_and_a_value() {
    assert_runs_with_output(
        r#"
fn settle(k int)
    var a = 0
    match k
        1: a = 1
        _: 5

fn main()
    var a = 0
    let c = true
    (a = 1) if c else 5
    settle(1)
    println(f"{a}")
"#,
        "1",
    );
}
