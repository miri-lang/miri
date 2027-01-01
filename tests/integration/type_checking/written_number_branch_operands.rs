// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A conditional or a match whose every branch is a number written in the
//! source (a literal, a `const` or `let` declared without a type, arithmetic
//! of such numbers) is one written number. Used as an operand it takes the
//! other operand's width, as a lone literal does, on the host and in a
//! kernel, so `x * (0.25 if on else 1.0)` with `x f32` computes at `f32`. A
//! branch whose value already has a width keeps it, and a literal the width
//! cannot hold is judged as it would be alone.

use super::super::gpu::device::assert_gpu_runs_with_output;
use super::super::gpu::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::super::utils::*;

#[test]
fn a_conditional_of_fractions_takes_an_f32_operands_width() {
    assert_runs_with_output(
        r#"
use system.io

const SLOW = 0.25

fn literals(x f32, on bool) f32
    x * (0.25 if on else 1.0)

fn first(x f32, on bool) f32
    x * (SLOW if on else 1.0)

fn half(x f32, on bool) f32
    return x + (1.0 if on else 0.0)

fn main()
    println(f"{literals(2.0, true)} {literals(2.0, false)}")
    println(f"{first(2.0, true)} {first(2.0, false)}")
    println(f"{half(2.0, true)} {half(2.0, false)}")
"#,
        "0.5 2.0\n0.5 2.0\n3.0 2.0",
    );
}

/// The operand is computed at `f32`, not at `float` and then rounded: the
/// sum printed is the `f32` sum.
#[test]
fn a_conditional_operand_computes_at_the_narrow_width() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let x f32 = 0.1
    let on = true
    let sum = x + (0.2 if on else 0.0)
    let alone = x + 0.2
    println(f"{sum} {alone} {sum == alone}")
"#,
        "0.3 0.3 true",
    );
}

#[test]
fn a_conditional_operand_on_the_left_takes_the_right_operands_width() {
    assert_runs_with_output(
        r#"
use system.io

fn scale(x f32, on bool) f32
    (0.5 if on else 4.0) * x

fn main()
    println(f"{scale(3.0, true)} {scale(3.0, false)}")
"#,
        "1.5 12.0",
    );
}

#[test]
fn a_nested_conditional_of_written_numbers_takes_the_operands_width() {
    assert_runs_with_output(
        r#"
use system.io

const SLOW = 0.25

fn pick(x f32, a bool, b bool) f32
    x * (0.5 if a else (SLOW if b else 2.0 * 3.0))

fn main()
    println(f"{pick(4.0, true, true)} {pick(4.0, false, true)} {pick(4.0, false, false)}")
"#,
        "2.0 1.0 24.0",
    );
}

#[test]
fn a_match_of_written_numbers_takes_the_operands_width() {
    assert_runs_with_output(
        r#"
use system.io

const SLOW = 0.25

fn inline(x f32, k int) f32
    x * (match k: 0: 0.5, 1: SLOW, _: -2.0)

fn main()
    println(f"{inline(4.0, 0)} {inline(4.0, 1)} {inline(4.0, 2)}")
"#,
        "2.0 1.0 -8.0",
    );
}

#[test]
fn a_conditional_of_whole_numbers_takes_an_i32_operands_width() {
    assert_runs_with_output(
        r#"
use system.io

fn step(n i32, c bool) i32
    n + (1 if c else 2)

fn main()
    println(f"{step(40, true)} {step(40, false)}")
"#,
        "41 42",
    );
}

/// At `u8` the sum is a `u8` sum, so it overflows as `b + 10` would.
#[test]
fn a_conditional_of_whole_numbers_overflows_at_the_u8_operands_width() {
    assert_runtime_error(
        r#"
use system.io

fn bump(b u8, c bool) u8
    b + (10 if c else 2)

fn main()
    println(f"{bump(250, false)}")
    println(f"{bump(250, true)}")
"#,
        "overflow",
    );
}

#[test]
fn a_conditional_operand_stores_through_an_out_parameter() {
    assert_runs_with_output(
        r#"
use system.io

fn put(on bool, x f32, r out f32)
    r = x * (1.0 if on else 0.5)

fn add(on bool, r out f32)
    r += (0.25 if on else 1.0)

fn main()
    var got f32 = 0.0
    put(true, 3.0, out got)
    print(f"{got} ")
    put(false, 3.0, out got)
    print(f"{got} ")
    add(true, out got)
    println(f"{got}")
"#,
        "3.0 1.5 1.75",
    );
}

/// A match arm that is a conditional of written numbers is one written
/// number too, so it takes the width the other arm settles.
#[test]
fn a_conditional_arm_takes_the_width_another_arm_settles() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(v f32, k int, c bool) f32
    let y = match k
        0: v
        _: 0.25 if c else 1.0
    y

fn main()
    println(f"{pick(2.0, 0, true)} {pick(2.0, 1, true)} {pick(2.0, 1, false)}")
"#,
        "2.0 0.25 1.0",
    );
}

/// A comparison takes the other operand's width as it does for a lone
/// literal, so `x == (0.1 if on else 0.2)` compares as `x == 0.1` does.
#[test]
fn a_conditional_compared_with_an_f32_compares_as_a_lone_literal_does() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let x f32 = 0.1
    let on = true
    println(f"{x == 0.1} {x == (0.1 if on else 0.2)} {x < (0.2 if on else 0.0)}")
"#,
        "true true true",
    );
}

#[test]
fn a_kernel_operand_takes_the_width_of_a_conditional_with_a_const_branch() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const GONE = -1.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        let a f32 = 2.0
        let c = i < 1
        r[i] = a + (0.25 if c else GONE)
",
    );
}

#[test]
fn a_kernel_binds_a_conditional_of_untyped_consts_at_f32() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const SLOW = 0.25
const GONE = -1.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        let a f32 = 2.0
        let t = SLOW if i < 1 else GONE
        let u = match i
            0: SLOW
            _: 0.5
        r[i] = a * t + u
",
    );
}

#[test]
fn a_kernel_function_writes_a_conditional_operand_through_out() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const GONE = -1.0

fn put(x f32, on bool, r out f32)
    r = x * (0.5 if on else GONE)

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        var got f32 = 0.0
        put(2.0, i < 1, out got)
        r[i] = got
",
    );
}

/// The kernel computes each branch at `f32`: no `f64` and no cast from one
/// is left in the shader.
#[test]
fn a_kernel_conditional_operand_holds_no_wider_float() {
    let wgsl = compile_to_wgsl(
        "
use system.collections.array

const GONE = -1.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        let a f32 = 2.0
        r[i] = a + (0.25 if i < 1 else GONE)
",
    );
    assert!(!wgsl.contains("f64"), "no f64 in the shader:\n{wgsl}");
    assert!(
        wgsl.contains("0.25"),
        "the branch constant is emitted:\n{wgsl}"
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_computes_conditional_operands_as_the_host_does() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

const SLOW = 0.25
const GONE = -1.0

fn put(x f32, on bool, r out f32)
    r = x * (0.5 if on else GONE)

fn main()
    gpu var r = Array<f32, 4>()
    gpu forall i in 0..4
        let a f32 = 2.0
        let t = SLOW if i < 2 else GONE
        var got f32 = 0.0
        put(a, i < 3, out got)
        r[i] = a + (0.25 if i < 1 else GONE) + a * t + got
    let host = r
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
",
        "3.75 2.5 0.0 -3.0",
    );
}

#[test]
fn a_float_variable_branch_does_not_take_the_operands_width() {
    assert_compiler_error(
        r#"
use system.io

fn wide(x f32, on bool) f32
    let v float = 0.5
    x * (v if on else 1.0)

fn main()
    println(f"{wide(2.0, true)}")
"#,
        "expected f32, got float",
    );
}

#[test]
fn a_typed_const_branch_does_not_make_the_conditional_a_written_number() {
    assert_compiler_error(
        r#"
use system.io

const WIDE float = 0.5

fn wide(x f32, on bool) f32
    x * (WIDE if on else 1.0)

fn main()
    println(f"{wide(2.0, true)}")
"#,
        "expected f32, got float",
    );
}

/// A fraction past the largest `f32` is refused as a branch as it is alone.
#[test]
fn a_fraction_past_f32_is_refused_as_a_branch_as_it_is_alone() {
    assert_compiler_error(
        r#"
use system.io

fn huge(x f32, on bool) float
    x + (1e300 if on else 0.0)

fn main()
    println(f"{huge(1.0, true)}")
"#,
        "Float literal 1e300 is out of range for f32",
    );
}

/// A whole number `u8` cannot hold keeps `int` as a branch as it does alone,
/// so the sum is an `int` sum.
#[test]
fn a_whole_number_past_u8_keeps_int_as_a_branch_as_it_does_alone() {
    assert_runs_with_output(
        r#"
use system.io

fn over(b u8, c bool) int
    b + (300 if c else 1)

fn alone(b u8) int
    b + 300

fn main()
    println(f"{over(3, true)} {over(3, false)} {alone(3)}")
"#,
        "303 4 303",
    );
}

#[test]
fn whole_and_fraction_branches_are_still_refused() {
    assert_compiler_error(
        r#"
use system.io

fn mixed(x f32, on bool) float
    x + (1 if on else 2.0)

fn main()
    println(f"{mixed(1.0, true)}")
"#,
        "Conditional branches must have the same type",
    );
}
