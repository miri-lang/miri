// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn scope_visibility() {
    assert_runs_with_output(
        r#"

let x = 10
let result = if true
    let y = 20
    x + y
else
    0
println(f"{result}")
        "#,
        "30",
    );

    assert_runs_with_output(
        r#"

let x = 10
if true
    let x = 20
println(f"{x}")
        "#,
        "10",
    );

    assert_compiler_error(
        r#"
if true:
    let x = 10
x
        "#,
        "Undefined variable",
    );
}

/// The message the checker refuses a read of the name `hidden` with, once
/// the block declaring it has ended.
const HIDDEN_UNDEFINED: &str = "Undefined variable: hidden";

/// A binding a block-valued `if` branch declares ends with the block: a read
/// after it is refused by the checker, as a read after an `if` statement's
/// body is.
#[test]
fn a_binding_of_a_block_branch_is_not_visible_after_the_if() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    let b = if true
        let hidden = 5
        hidden
    else
        0
    println(f"{b} {hidden}")
"#,
        "println",
        HIDDEN_UNDEFINED,
    );
}

/// A block branch's `let` shadows an outer binding for the block alone: after
/// it, the name reads the outer binding again, at the outer binding's type.
#[test]
fn a_block_branch_shadows_an_outer_binding_only_inside_the_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    let a = 100
    let v = if true
        let a = "inner"
        a.length()
    else
        2
    println(f"{a + v}")
"#,
        "105",
    );
}

/// A block branch is a scope of its own, as an `if` statement's body is: a
/// `let` in it may shadow an outer `var`, and the outer `var` stays writable
/// after the block.
#[test]
fn a_block_branch_let_may_shadow_an_outer_var() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    var x = 1
    let v = if true
        let x = 100
        x + 1
    else
        2
    x = x + 1
    println(f"{x} {v}")
"#,
        "2 101",
    );
}

/// A `var` in a block branch is declared in the block's own scope, so it may
/// shadow a parameter, and the parameter is read again after the block.
#[test]
fn a_block_branch_var_may_shadow_a_parameter() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

fn grow(xs List<int>) int
    let n = if true
        var xs = List([1])
        xs.push(2)
        xs.length()
    else
        0
    n + xs.length()

fn main()
    let base = List([7])
    println(f"{grow(base)}")
"#,
        "3",
    );
}

#[test]
fn a_binding_of_a_block_branch_in_a_match_arm_ends_with_the_block() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    let n = 3
    match n
        3:
            let b = if true
                let hidden = 5
                hidden
            else
                0
            println(f"{b} {hidden}")
        _: println("other")
"#,
        "println(f\"{b}",
        HIDDEN_UNDEFINED,
    );
}

#[test]
fn a_block_branch_in_a_match_arm_value_shadows_only_inside_the_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    let a = 100
    let n = 3
    let r = match n
        3: if true
            let a = "inner"
            a.length()
        else
            2
        _: 0
    println(f"{a + r}")
"#,
        "105",
    );
}

#[test]
fn a_binding_of_a_nested_block_branch_ends_with_its_own_block() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    let b = if true
        let outer = 2
        let inner_value = if true
            let hidden = 5
            hidden + outer
        else
            0
        println(f"{hidden}")
        inner_value
    else
        0
    println(f"{b}")
"#,
        "println(f\"{hidden}",
        HIDDEN_UNDEFINED,
    );
}

#[test]
fn nested_block_branches_each_shadow_only_inside_their_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    let a = 1
    let v = if true
        let a = 10
        let w = if true
            let a = "inner"
            a.length()
        else
            0
        a + w
    else
        0
    println(f"{a} {v}")
"#,
        "1 15",
    );
}

#[test]
fn a_binding_of_an_else_if_block_branch_ends_with_the_block() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    let c = 2
    let b = if c == 1
        let hidden = 1
        hidden
    else if c == 2
        let second = 2
        second
    else
        3
    println(f"{b} {hidden}")
"#,
        "println",
        HIDDEN_UNDEFINED,
    );
}

#[test]
fn else_if_block_branches_each_shadow_only_inside_their_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn pick(c int) int
    let a = 100
    let v = if c == 1
        let a = "one"
        a.length()
    else if c == 2
        let a = "second"
        a.length()
    else
        0
    a + v

fn main()
    println(f"{pick(1)} {pick(2)} {pick(3)}")
"#,
        "103 106 100",
    );
}

#[test]
fn a_binding_of_a_block_branch_in_a_lambda_ends_with_the_block() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    let f = fn(c bool) int
        let b = if c
            let hidden = 5
            hidden
        else
            0
        b + hidden
    println(f"{f(true)}")
"#,
        "b + hidden",
        HIDDEN_UNDEFINED,
    );
}

#[test]
fn a_block_branch_in_a_lambda_shadows_only_inside_the_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    let a = 100
    let f = fn(c bool) int
        let v = if c
            let a = "inner"
            a.length()
        else
            2
        a + v
    println(f"{f(true)} {f(false)}")
"#,
        "105 102",
    );
}

#[test]
fn a_binding_of_a_block_branch_in_a_forall_body_ends_with_the_block() {
    assert_only_refusal(
        "MER_TYP_034",
        r#"
use system.io

fn main()
    forall i in 0..3
        let v = if i > 0
            let hidden = i * 10
            hidden
        else
            0
        println(f"{v} {hidden}")
"#,
        "println",
        HIDDEN_UNDEFINED,
    );
}

#[test]
fn a_block_branch_in_a_forall_body_shadows_only_inside_the_block() {
    assert_heap_guard_output(
        r#"
use system.io

fn main()
    forall i in 0..1
        let a = 100
        let v = if i == 0
            let a = "inner"
            a.length()
        else
            0
        println(f"{a + v}")
"#,
        "105",
    );
}

/// A `gpu fn` kernel whose body is `body`, launched over 64 threads. Only
/// checked: running it takes a GPU adapter.
fn kernel_with_body(body: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn fill(src Array<int, 64>, dst out Array<int, 64>)
    let i = kernel.global_idx.x
{body}
fn main()
    gpu let src = Array<int, 64>()
    gpu var out = Array<int, 64>()
    fill(src, out out).launch(Dim3(2, 1, 1), Dim3(32, 1, 1))
"
    )
}

#[test]
fn a_binding_of_a_block_branch_in_a_kernel_ends_with_the_block() {
    let program = kernel_with_body(
        "    let v = if i > 0
        let hidden = src[i]
        hidden
    else
        0
    dst[i] = v + hidden
",
    );
    assert_only_refusal("MER_TYP_034", &program, "v + hidden", HIDDEN_UNDEFINED);
}

#[test]
fn a_block_branch_in_a_kernel_shadows_only_inside_the_block() {
    assert_type_checks(&kernel_with_body(
        "    let a = 3
    let v = if i > 0
        let a = 2.5
        (a * 2.0) as int
    else
        0
    dst[i] = a + v
",
    ));
}
