// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A kernel keeps no run-time check its values prove can never fail: an
//! index the ranges of its integers keep inside a fixed-size array, and a
//! `+`, `-` or `*` whose result fits the type the device computes it in, are
//! emitted without their checks. A check that can fail stays, and still
//! stops the program.

use super::cast_saturation::bundle_kernels;
use super::helpers::compile_to_wgsl;
use super::utils::{assert_runs_with_output, assert_runtime_error};

const INDEX_OUT_OF_BOUNDS: &str = "index out of bounds (MER_RT_011)";

/// A frame kernel over `count` bodies of four fields each, in a buffer of
/// `length` elements, writing two fields of each body: one read out of a
/// constant table by the body's number, one by a constant index.
fn frame_program(length: u32, count: u32) -> String {
    format!(
        "
use system.gpu
use system.collections.array

const FIELDS = 4
const COUNT = {count}
const SPEED = 2
const WEIGHT = [3, 1, 2, 5]

gpu var bodies = Array<i32, {length}>()

gpu frame
    forall i in 0..COUNT
        let at = i * FIELDS
        bodies[at + SPEED] = WEIGHT[i % 4] as i32
        bodies[at] = WEIGHT[2] as i32
"
    )
}

/// [`frame_program`] launched once from `main`, printing three fields back.
fn launched_program(count: u32) -> String {
    format!(
        "
use system.gpu
use system.collections.array

const FIELDS = 4
const SPEED = 2
const WEIGHT = [3, 1, 2, 5]

fn main()
    gpu var bodies = Array<i32, 1024>()
    gpu forall i in 0..{count}
        let at = i * FIELDS
        bodies[at + SPEED] = WEIGHT[i % 4] as i32
        bodies[at] = WEIGHT[2] as i32
    let host = bodies
    println(f\"{{host[2]}} {{host[1022]}} {{host[1020]}}\")
"
    )
}

/// A kernel over a 64-element buffer whose element `i` is read through
/// `index`, a statement block computing `at` from `i` and `cell`, the
/// element `src[i]` read as an `int`.
fn indexed_program(index: &str) -> String {
    format!(
        "
use system.gpu
use system.math
use system.collections.array

fn main()
    gpu var out = Array<i32, 64>()
    gpu let src = Array<i32, 64>()
    gpu forall i in 0..64
        let cell = src[i] as int
{index}
    let host = out
    println(f\"{{host[0]}}\")
"
    )
}

/// The one frame pass of the web bundle built from `source`, validated.
fn frame_wgsl(source: &str) -> String {
    let kernels = bundle_kernels(source);
    let [wgsl] = kernels.as_slice() else {
        panic!("one kernel: {kernels:?}");
    };
    wgsl.clone()
}

/// The indexes `wgsl` checks: each call of an index check, which always
/// stands inside the brackets of the access it checks.
fn checked_indexes(wgsl: &str) -> usize {
    wgsl.matches("[_checked_index__").count()
}

#[test]
fn test_wgsl_kernel_whose_values_fit_keeps_no_check() {
    let wgsl = frame_wgsl(&frame_program(1024, 256));
    assert!(!wgsl.contains("_checked_"), "{wgsl}");
    assert!(!wgsl.contains("atomicOr(&miri_fault"), "{wgsl}");
}

/// With two elements fewer, the last body's second field lies past the end:
/// that store keeps its check, and the one the buffer still holds does not.
#[test]
fn test_wgsl_index_past_a_shorter_buffer_keeps_its_check() {
    let wgsl = frame_wgsl(&frame_program(1022, 256));
    assert_eq!(checked_indexes(&wgsl), 1, "{wgsl}");
    assert!(wgsl.contains(", 1022u)] = "), "{wgsl}");
}

/// The store under the launch guard indexes by the loop variable, which the
/// guard keeps below the buffer's length.
#[test]
fn test_wgsl_store_by_the_loop_variable_keeps_no_check() {
    let wgsl = compile_to_wgsl(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var a = Array<i32, 1024>()
    gpu forall i in 0..1024
        a[i] = 7
    let host = a
    println(f\"{host[0]}\")
",
    );
    assert_eq!(checked_indexes(&wgsl), 0, "{wgsl}");
}

/// A guard, `clamp`, `min` and `max`, and a counted loop each bound the index
/// they lead to.
#[test]
fn test_wgsl_index_a_guard_a_clamp_or_a_loop_bounds_keeps_no_check() {
    let wgsl = compile_to_wgsl(&indexed_program(
        "        var acc = 0 as i32
        if cell >= 0 and cell < 64
            acc = acc + src[cell]
        acc = acc + src[clamp(cell, 0, 63)]
        acc = acc + src[min(max(cell, 0), 63)]
        for k in 0..8
            acc = acc + src[k * 8 + 7]
        out[i] = acc",
    ));
    assert_eq!(checked_indexes(&wgsl), 0, "{wgsl}");
    assert!(!wgsl.contains("_checked_mul"), "{wgsl}");
}

#[test]
fn test_wgsl_index_that_may_leave_the_buffer_keeps_its_check() {
    for index in ["src[i + 1]", "src[i - 1]", "src[cell]", "src[i * 2]"] {
        let wgsl = compile_to_wgsl(&indexed_program(&format!("        out[i] = {index}")));
        assert_eq!(checked_indexes(&wgsl), 1, "{index}:\n{wgsl}");
    }
}

/// A `clamp` whose bounds cross may run as the target's own clamp, which
/// leaves them undefined, so it bounds the index only by its three operands:
/// here `cell`, which may leave the buffer.
#[test]
fn test_wgsl_index_a_clamp_with_crossing_bounds_keeps_its_check() {
    let wgsl = compile_to_wgsl(&indexed_program(
        "        let lo = 70
        let hi = 0
        out[i] = src[clamp(cell, lo, hi)]",
    ));
    assert_eq!(checked_indexes(&wgsl), 1, "{wgsl}");
}

/// A guard on one side only leaves the other side unbounded.
#[test]
fn test_wgsl_index_a_guard_bounds_on_one_side_keeps_its_check() {
    let wgsl = compile_to_wgsl(&indexed_program(
        "        if cell < 64
            out[i] = src[cell]",
    ));
    assert_eq!(checked_indexes(&wgsl), 1, "{wgsl}");
}

#[test]
fn test_wgsl_product_that_may_overflow_keeps_its_check() {
    let wgsl = compile_to_wgsl(&indexed_program(
        "        out[i] = (i * 100000000 + cell) as i32",
    ));
    assert!(wgsl.contains("_checked_mul__i32("), "{wgsl}");
    assert!(wgsl.contains("_checked_add__i32("), "{wgsl}");
}

/// A product the kernel's values prove fits is emitted as WGSL's plain
/// operator, the same text as the wrapping product a program writes.
#[test]
fn test_wgsl_proven_product_is_the_plain_operator() {
    let proven = compile_to_wgsl(&indexed_program("        out[i] = (i * 4) as i32"));
    let wrapping = compile_to_wgsl(&indexed_program(
        "        out[i] = wrapping_mul(i, 4) as i32",
    ));
    assert!(!proven.contains("_checked_mul"), "{proven}");
    assert_eq!(proven, wrapping);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_gpu_kernel_without_checks_computes_its_values() {
    assert_runs_with_output(&launched_program(256), "3 5 2");
}

/// One body more than the buffer holds writes past its end, which the check
/// the compiler kept reports.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_gpu_kernel_with_one_body_too_many_stops_the_program() {
    assert_runtime_error(&launched_program(257), INDEX_OUT_OF_BOUNDS);
}
