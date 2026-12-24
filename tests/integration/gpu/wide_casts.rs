// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A cast in device code to a 64-bit integer whose 32-bit device lane cannot
//! hold the value stops the program, as an integer overflow does.
//!
//! The device holds `int` and `u64` in 32-bit lanes. A `u32` of `2^31` or more
//! cast to `int` keeps its number on the host, and a negative `int` cast to
//! `u64` keeps its bits in 64 of them; neither result fits the lane the device
//! holds it in. Such a cast is spelled as a checked helper that records the
//! overflow fault, so the program stops instead of reading a wrong number. A
//! cast to a type of 32 bits or fewer keeps its bits, as on the host, and a
//! cast every value of whose source fits stays a plain conversion, as does the
//! compiler's own widening of a thread index.

use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::{assert_runs_with_output, assert_runtime_error};

const OVERFLOW: &str = "integer overflow: the result does not fit its type";

const FAULT_DECLARATION: &str =
    "@group(1) @binding(0) var<storage, read_write> miri_fault: atomic<u32>;";

/// A `forall` casting each element of a two-element `gpu` buffer of `source`
/// seeded with `seed` and `0` to `target`, then printing the first result.
fn cast_program(source: &str, seed: &str, target: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [({seed}) as {source}, (0) as {source}]
    gpu var dst = Array<{target}, 2>()
    gpu forall i in 0..2
        dst[i] = src[i] as {target}
    let device = dst
    println(f\"{{device[0]}}\")
"
    )
}

/// A `forall` passing each element of a `gpu` buffer of `source` seeded with
/// `seed` and `0` to a function that casts it to `u64`.
fn widening_function_program(source: &str, seed: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

fn widen(n {source}) u64
    n as u64

fn main()
    gpu let src = [({seed}) as {source}, (0) as {source}]
    gpu var dst = Array<u64, 2>()
    gpu forall i in 0..2
        dst[i] = widen(src[i])
    let device = dst
    println(f\"{{device[0]}}\")
"
    )
}

#[test]
fn test_wgsl_unsigned_cast_to_int_calls_a_checked_helper() {
    for source in ["u32", "u64"] {
        let wgsl = compile_to_wgsl(&cast_program(source, "7", "int"));
        assert!(
            wgsl.contains("_checked_cast__u32_i32(src["),
            "{source}: {wgsl}"
        );
        assert!(
            wgsl.contains("fn _checked_cast__u32_i32(a: u32) -> i32 {"),
            "{source}: {wgsl}"
        );
        assert!(wgsl.contains("if (a > 2147483647u) {"), "{source}: {wgsl}");
        assert!(wgsl.contains("    return i32(a);\n}"), "{source}: {wgsl}");
        assert!(wgsl.contains(FAULT_DECLARATION), "{source}: {wgsl}");
    }
}

#[test]
fn test_wgsl_signed_cast_to_u64_calls_a_checked_helper() {
    for source in ["int", "i32", "i16", "i8"] {
        let wgsl = compile_to_wgsl(&widening_function_program(source, "7"));
        assert!(wgsl.contains("_checked_cast__i32_u32("), "{source}: {wgsl}");
        assert!(
            wgsl.contains("fn _checked_cast__i32_u32(a: i32) -> u32 {"),
            "{source}: {wgsl}"
        );
        assert!(wgsl.contains("if (a < 0) {"), "{source}: {wgsl}");
        assert!(wgsl.contains("    return u32(a);\n}"), "{source}: {wgsl}");
    }
}

/// A cast to 32 bits or fewer keeps its bits, and one whose every source
/// value fits its target lane cannot overflow: neither calls a helper.
#[test]
fn test_wgsl_casts_that_cannot_overflow_stay_plain() {
    for (source, target) in [
        ("u32", "i32"),
        ("int", "u32"),
        ("u64", "i32"),
        ("u64", "u32"),
        ("u8", "int"),
        ("u16", "int"),
        ("i8", "int"),
        ("i32", "int"),
        ("int", "int"),
    ] {
        let wgsl = compile_to_wgsl(&cast_program(source, "7", target));
        assert!(
            !wgsl.contains("_checked_cast"),
            "{source} as {target}: {wgsl}"
        );
    }
    for source in ["u8", "u16", "u32"] {
        let wgsl = compile_to_wgsl(&widening_function_program(source, "7"));
        assert!(!wgsl.contains("_checked_cast"), "{source} as u64: {wgsl}");
    }
}

/// The thread index a `forall` computes widens launch coordinates the launch
/// keeps below `2^31`, so its conversions stay plain, in a loop over one grid
/// axis and in one whose workgroups spill into the second.
#[test]
fn test_wgsl_thread_index_widening_is_not_checked() {
    for length in ["2", "17000000"] {
        let wgsl = compile_to_wgsl(&format!(
            "
use system.gpu
use system.collections.array

fn main()
    gpu var data = Array<i32, {length}>()
    gpu forall i in 0..{length}
        data[i] = 1
"
        ));
        assert!(!wgsl.contains("_checked_cast"), "{length}: {wgsl}");
    }
}

/// A `forall` casting the first component of a `Vec2<u32>` built from each
/// element of a `gpu` buffer seeded with `seed` and `7` to `int`.
fn vector_component_program(seed: &str) -> String {
    format!(
        "
use system.gpu.vector
use system.collections.array

fn main()
    gpu let src = [({seed}) as u32, 7 as u32]
    gpu var ys = Array<int, 2>()
    gpu forall i in 0..2
        let v = Vec2<u32>(src[i], src[i])
        ys[i] = v.x as int
    let device = ys
    println(f\"{{device[0]}}\")
"
    )
}

#[test]
fn test_wgsl_vector_component_cast_to_int_calls_a_checked_helper() {
    let wgsl = compile_to_wgsl(&vector_component_program("7"));
    assert!(wgsl.contains("_checked_cast__u32_i32("), "{wgsl}");
}

/// A `forall` adding `3000000000` to each element of an `Atomic<u32>`
/// buffer, then casting the element to `int`.
const ATOMIC_CAST_PROGRAM: &str = "
use system.gpu
use system.gpu.atomic
use system.collections.array

fn main()
    gpu var counts = Array<Atomic<u32>, 2>()
    gpu var out = Array<int, 2>()
    gpu forall i in 0..2
        atomic_add(counts, i, 3000000000 as u32)
        out[i] = counts[i] as int
    let host = out
    println(f\"{host[0]}\")
";

/// An element of an `Atomic<u32>` buffer is held in a `u32` lane, and cast
/// to `int` it is checked as any `u32` is.
#[test]
fn test_wgsl_atomic_element_cast_to_int_calls_a_checked_helper() {
    let wgsl = compile_to_wgsl(ATOMIC_CAST_PROGRAM);
    assert!(
        wgsl.contains("_checked_cast__u32_i32(atomicLoad("),
        "{wgsl}"
    );
    assert_gpu_wgsl_valid(ATOMIC_CAST_PROGRAM);
}

/// A host `u32` captured into a kernel and cast to `int` is the program's
/// value, so its cast is checked.
#[test]
fn test_wgsl_captured_unsigned_cast_to_int_calls_a_checked_helper() {
    let wgsl = compile_to_wgsl(
        "
use system.gpu
use system.collections.array

fn main()
    let n = 3000000000 as u32
    gpu var out = Array<int, 2>()
    gpu forall i in 0..2
        out[i] = n as int
    let host = out
    println(f\"{host[0]}\")
",
    );
    assert!(wgsl.contains("_checked_cast__u32_i32("), "{wgsl}");
}

/// The per-axis thread index of a 2-D and a 3-D loop, and the thread index of
/// a reduction, widen launch coordinates the compiler judges elsewhere.
#[test]
fn test_wgsl_multi_axis_and_reduction_thread_indexes_are_not_checked() {
    for source in [
        "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<int, 4>()
    gpu forall x, y in 0..2, 0..2
        out[y * 2 + x] = 1
",
        "
use system.gpu
use system.collections.array

fn main()
    gpu var out = Array<int, 8>()
    gpu forall x, y, z in 0..2, 0..2, 0..2
        out[z * 4 + y * 2 + x] = 1
",
        "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    gpu let sum = data.reduce(0, fn(a int, b int) int: a + b)
    let host = sum
    println(f\"{host}\")
",
    ] {
        let wgsl = compile_to_wgsl(source);
        assert!(!wgsl.contains("_checked_cast"), "{source}: {wgsl}");
    }
}

#[test]
fn test_wgsl_every_checked_cast_validates() {
    assert_gpu_wgsl_valid(&vector_component_program("7"));
    for source in ["u32", "u64"] {
        assert_gpu_wgsl_valid(&cast_program(source, "7", "int"));
    }
    for source in ["int", "i8"] {
        assert_gpu_wgsl_valid(&widening_function_program(source, "7"));
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_gpu_unsigned_past_the_int_lane_cast_to_int_stops_the_program() {
    assert_runtime_error(&cast_program("u32", "3000000000", "int"), OVERFLOW);
    assert_runtime_error(&cast_program("u32", "2147483648", "int"), OVERFLOW);
    assert_runs_with_output(&cast_program("u32", "2147483647", "int"), "2147483647");
    assert_runtime_error(&vector_component_program("3000000000"), OVERFLOW);
    assert_runtime_error(ATOMIC_CAST_PROGRAM, OVERFLOW);
    assert_runs_with_output(&vector_component_program("2147483647"), "2147483647");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_gpu_negative_cast_to_u64_stops_the_program() {
    for source in ["int", "i8"] {
        assert_runtime_error(&widening_function_program(source, "-1"), OVERFLOW);
        assert_runs_with_output(&widening_function_program(source, "5"), "5");
    }
}

/// A cast to 32 bits keeps its bits on the device as on the host.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_gpu_cast_to_thirty_two_bits_keeps_its_bits() {
    assert_runs_with_output(&cast_program("u32", "3000000000", "i32"), "-1294967296");
    assert_runs_with_output(&cast_program("int", "-1", "u32"), "4294967295");
}
