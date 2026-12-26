// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The branches of an `if` or a `match` read into a place that declares a
//! number width each take that width when they are numbers written in the
//! source (a literal, a `const` declared without a type, arithmetic of such
//! numbers), as each would stored there alone. The branches then agree at
//! the declared width whichever comes first, on the host and in a kernel,
//! where a fraction alone is an `f32` and an untyped `const` is not. A branch
//! whose value already has another width is still refused.

use super::super::gpu::device::assert_gpu_runs_with_output;
use super::super::gpu::helpers::assert_gpu_wgsl_valid;
use super::super::utils::*;

#[test]
fn a_kernel_element_takes_a_const_branch_after_a_fraction() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const GONE = -1.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu var s = Array<f32, 2>()
    gpu forall i in 0..2
        r[i] = 0.5 if i < 1 else GONE
        s[i] = GONE if i < 1 else 0.5
",
    );
}

#[test]
fn a_kernel_variable_takes_a_const_branch_after_a_fraction() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const GONE = -1.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        let a f32 = 0.5 if i < 1 else GONE
        r[i] = a
",
    );
}

#[test]
fn a_kernel_argument_takes_a_const_branch_after_a_fraction() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const GONE = -1.0

fn twice(x f32) f32
    x * 2.0

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        r[i] = twice(0.5 if i < 1 else GONE)
",
    );
}

/// The branches settled at the declared width compute the same values on a
/// device as they read in the source, in either order.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reads_const_and_fraction_branches_at_f32() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

const GONE = -1.0

fn twice(x f32) f32
    x * 2.0

fn main()
    gpu var r = Array<f32, 4>()
    gpu forall i in 0..4
        let a f32 = 0.5 if i < 1 else GONE
        let b f32 = GONE if i < 2 else 0.25
        r[i] = a + b + twice(0.5 if i < 3 else GONE)
    let host = r
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
",
        "0.5 -1.0 0.25 -2.75",
    );
}

#[test]
fn a_fraction_beside_a_typed_const_takes_the_declared_width() {
    assert_runs_with_output(
        r#"
use system.io

const GONE f32 = -1.0

fn main()
    let on = true
    let a f32 = 0.5 if on else GONE
    let b f32 = 0.5 if not on else GONE
    let c f32 = GONE if on else 0.5
    println(f"{a} {b} {c}")
"#,
        "0.5 -1.0 -1.0",
    );
}

#[test]
fn match_arms_of_written_numbers_take_the_declared_float_width() {
    assert_runs_with_output(
        r#"
use system.io

const GONE = -1.0

fn main()
    let on = false
    let a f32 = match on
        true: 0.5
        false: GONE
    let b f32 = match on
        true: 0.5
        false: -1.0
    let c f32 = match on
        true: GONE
        false: 0.25
    println(f"{a} {b} {c}")
"#,
        "-1.0 -1.0 0.25",
    );
}

#[test]
fn match_arms_of_written_numbers_take_the_declared_integer_width() {
    assert_runs_with_output(
        r#"
use system.io

const N = 3

fn main()
    let on = false
    let a i32 = match on
        true: 5
        false: N
    let b i32 = match on
        true: N
        false: 5
    println(f"{a} {b}")
"#,
        "3 5",
    );
}

#[test]
fn an_assigned_const_branch_beside_an_f32_value_takes_the_declared_width() {
    assert_runs_with_output(
        r#"
use system.io

const SLOW = 0.25

fn beside(x f32, on bool) f32
    var y f32 = 0.0
    y = SLOW if on else x * 2.0
    y

fn main()
    println(f"{beside(2.0, true)} {beside(2.0, false)}")
"#,
        "0.25 4.0",
    );
}

/// A `let` declared without a type and bound to a fraction names that
/// fraction, so a branch reading it takes the declared width as `return d`
/// alone does, in either order.
#[test]
fn an_untyped_let_of_a_fraction_takes_the_declared_width_as_a_branch() {
    assert_runs_with_output(
        r#"
use system.io

fn pick(c bool) f32
    let f f32 = 1.5
    let d = 2.25
    let first f32 = f if c else d
    let second f32 = d if c else f
    return first + second

fn main()
    println(f"{pick(true)} {pick(false)}")
"#,
        "3.75 3.75",
    );
}

#[test]
fn a_float_value_branch_is_still_refused_where_f32_is_declared() {
    assert_compiler_error(
        r#"
use system.io

fn main()
    let wide float = -1.0
    let on = true
    let a f32 = 0.5 if on else wide
    println(f"{a}")
"#,
        "expected f32, got float",
    );
}

#[test]
fn a_const_past_f32_is_still_refused_as_a_branch_where_f32_is_declared() {
    assert_compiler_error(
        r#"
use system.io

const HUGE = 1.0e300

fn main()
    let on = true
    let a f32 = match on
        true: 0.5
        false: HUGE
    println(f"{a}")
"#,
        "expected f32, got float",
    );
}
