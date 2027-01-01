// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `match` whose value nobody reads may end its arms in values of different
//! types, as the same arms written as `if`/`else` may; one whose value is read
//! still needs every arm to agree.

use crate::integration::utils::*;

#[test]
fn match_statement_with_arms_of_different_types_runs() {
    let code = r#"
use system.collections.list

fn main()
    var items = List([1, 2])
    match items.length() > 1
        true: items.remove(1)
        false: items.remove_at(0)
    println(f"{items.length()}")
"#;
    assert_runs_with_output(code, "1");
}

#[test]
fn match_statement_takes_the_arm_that_matches_when_its_value_is_unread() {
    let code = r#"
use system.collections.list

fn main()
    var items = List([1, 2, 3])
    match items.length() > 5
        true: items.remove(1)
        false: items.remove_at(0)
    println(f"{items.length()} {items[0]}")
"#;
    assert_runs_with_output(code, "2 2");
}

#[test]
fn match_statement_in_a_while_body_of_a_function_returning_a_value_runs() {
    let code = r#"
use system.collections.list

fn drain(items out List<String>) int
    var removed = 0
    while items.length() > 0
        match removed % 2 == 0
            true: items.remove_at(0)
            false: items.remove("b")
        removed += 1
    removed

fn main()
    var items = List(["a", "b", "c"])
    println(f"{drain(out items)}")
"#;
    assert_runs_with_output(code, "3");
}

#[test]
fn if_let_else_statement_with_branches_of_different_types_runs() {
    let code = r#"
use system.collections.list

fn main()
    var items = List(["x", "y"])
    var rounds = 0
    while rounds < 3
        if let Some(first) = items.remove_at(0)
            first
        else
            rounds
        rounds += 1
    println(f"{items.length()} {rounds}")
"#;
    assert_runs_with_output(code, "0 3");
}

#[test]
fn match_statement_value_of_a_must_use_type_is_still_refused() {
    let code = r#"
use system.result

fn check(n int) Result<int, String>
    if n < 0
        return Result.Err("negative")
    Result.Ok(n)

fn main()
    let n = 3
    match n > 1
        true: check(n)
        false: n
    println("done")
"#;
    let refusal = assert_refused_at(code, "MER_OWN_004", "true: check(n)");
    assert!(
        refusal.message.contains("Unused value of type 'Result'"),
        "{refusal:#?}"
    );
}

#[test]
fn match_bound_by_let_with_arms_of_different_types_is_refused() {
    let code = r#"
fn main()
    let c = true
    let x = match c
        true: 1
        false: "one"
    println(f"{x}")
"#;
    assert_compiler_error(
        code,
        "Match branch types mismatch: expected int, got String",
    );
}

#[test]
fn match_returned_with_arms_of_different_types_is_refused() {
    let code = r#"
fn pick(c bool) int
    return match c
        true: 1
        false: "one"

fn main()
    println(f"{pick(true)}")
"#;
    assert_compiler_error(
        code,
        "Match branch types mismatch: expected int, got String",
    );
}

#[test]
fn match_ending_a_function_that_returns_a_value_with_arms_of_different_types_is_refused() {
    let code = r#"
fn pick(c bool) int
    println("picking")
    match c
        true: 1
        false: "one"

fn main()
    println(f"{pick(true)}")
"#;
    assert_compiler_error(
        code,
        "Match branch types mismatch: expected int, got String",
    );
}

#[test]
fn match_ending_an_arm_whose_value_is_read_with_arms_of_different_types_is_refused() {
    let code = r#"
fn main()
    let c = true
    let x = match c
        true:
            println("inner")
            match c
                true: 1
                false: "one"
        false: 2
    println(f"{x}")
"#;
    assert_compiler_error(
        code,
        "Match branch types mismatch: expected int, got String",
    );
}

#[test]
fn match_ending_an_if_branch_that_ends_an_arm_whose_value_is_read_is_refused() {
    let code = r#"
fn main()
    let c = true
    let d = true
    let x = match c
        true:
            if d
                match c
                    true: 1
                    false: "one"
            else
                2
        false: 3
    println(f"{x}")
"#;
    assert_compiler_error(
        code,
        "Match branch types mismatch: expected int, got String",
    );
}

#[test]
fn match_ending_an_if_branch_in_a_loop_body_with_arms_of_different_types_runs() {
    let code = r#"
use system.collections.list

fn main()
    var items = List([1, 2, 3])
    var turn = 0
    while items.length() > 0
        if turn % 2 == 0
            match items.length() > 1
                true: items.remove(items[0])
                false: items.remove_at(0)
        else
            items.remove_at(0)
        turn += 1
    println(f"{turn}")
"#;
    assert_runs_with_output(code, "3");
}

#[test]
fn match_statement_with_an_assignment_arm_beside_a_list_value_arm_runs() {
    let code = r#"
use system.collections.list

fn main()
    var i = 0
    for n in 0..2
        match n
            0: i = 1
            _: List([1, 2, 3])
    println(f"{i}")
"#;
    assert_runs_with_output(code, "1");
}

#[test]
fn match_statement_with_an_assignment_arm_beside_a_string_value_arm_runs() {
    let code = r#"
fn main()
    var s = "hello"
    for n in 0..2
        match n
            0: 42
            _: s = f"{s} world"
    println(s)
"#;
    assert_runs_with_output(code, "hello world");
}

#[test]
fn match_statement_with_a_value_arm_beside_an_if_of_assignments_runs() {
    let code = r#"
use system.collections.list

fn main()
    var a = 0
    var xs = List(["p", "q"])
    for x in 0..3
        match x
            1: xs[0]
            _:
                if x > 1
                    a = 1
                else
                    a = 2
    println(f"{a} {xs.length()}")
"#;
    assert_runs_with_output(code, "1 2");
}

#[test]
fn match_ending_an_arm_of_a_match_statement_with_arms_of_different_types_runs() {
    let code = r#"
use system.collections.map

fn unlink(newest out Map<int, int>, next int?, previous int?, count int)
    match next
        Some(n): println(f"next {n}")
        None
            match previous
                Some(p): newest[count] = p
                None: newest.remove(count)

fn main()
    var newest = Map({1: 10, 2: 20})
    unlink(out newest, None, None, 1)
    unlink(out newest, None, Some(7), 2)
    unlink(out newest, Some(3), None, 2)
    println(f"{newest.length()} {newest[2]}")
"#;
    assert_runs_with_output(code, "next 3\n1 7");
}

#[test]
fn if_ending_an_arm_of_a_match_statement_with_branches_of_different_types_runs() {
    let code = r#"
use system.collections.list

fn main()
    var items = List([4, 5, 6])
    for n in 0..2
        match n
            0
                if items.length() > 2
                    items.remove(4)
                else
                    items.length()
            _: items.remove_at(0)
    println(f"{items.length()} {items[0]}")
"#;
    assert_runs_with_output(code, "1 6");
}

#[test]
fn match_statement_arm_discarding_a_value_device_code_cannot_produce_is_refused() {
    let code = r#"
use system.gpu

gpu fn f(x int)
    match x
        1: "one"
        _: x

fn main()
    println("ok")
"#;
    let refusal = assert_refused_at(code, "MER_TAR_008", "1: \"one\"");
    assert!(
        refusal.message.contains("Discarded value of type 'String'"),
        "{refusal:#?}"
    );
}
