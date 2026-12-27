// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The smallest `i32` a program writes reaches a built-in function in a
//! kernel as a value read at run time, never as the literal `-2147483648`.
//!
//! A shader compiler may write that literal into its target as a wider type,
//! because `2147483648` fits no 32-bit `int`: WebKit writes it into Metal as
//! a `long`, and a built-in given an `int` and a `long` matches no overload,
//! so the pipeline fails to build. A comparison promotes its operands and
//! keeps the literal.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, calls_passing_smallest_i32, compile_to_wgsl};

/// A kernel passing the smallest `i32` to each integer built-in, nested, and
/// through a named constant, printing what the device computes and then what
/// the host does.
const BUILTIN_OPERANDS: &str = "
use system.collections.array
use system.math

const LOWEST i32 = -2147483648

fn mixed(x i32) i32
    max(min(x, 9 as i32), max(LOWEST, min(x, -2147483648)))

fn main()
    let values = [5 as i32, -7 as i32, 20 as i32]
    gpu let a = values
    gpu var dst = Array<i32, 3>()
    gpu var low = Array<i32, 3>()
    gpu forall i in 0..3
        dst[i] = abs(a[i]) + min(a[i], -2147483648)
        low[i] = mixed(a[i])
    let d = dst
    let l = low
    println(f\"{d[0]} {d[1]} {d[2]} {l[0]} {l[1]} {l[2]}\")
    var host = Array<i32, 3>()
    var host_low = Array<i32, 3>()
    for k in 0..3
        host[k] = abs(values[k]) + min(values[k], -2147483648)
        host_low[k] = mixed(values[k])
    println(f\"{host[0]} {host[1]} {host[2]} {host_low[0]} {host_low[1]} {host_low[2]}\")
";

/// No built-in in the kernel or the function it calls takes the literal,
/// whether written in place, nested in another built-in's argument, or named
/// by a constant; the module still validates.
#[test]
fn test_wgsl_no_builtin_takes_a_written_smallest_i32_literal() {
    let wgsl = compile_to_wgsl(BUILTIN_OPERANDS);
    for call in ["abs(", "min(", "max("] {
        assert!(wgsl.contains(call), "{call}\n{wgsl}");
    }
    let calls = calls_passing_smallest_i32(&wgsl);
    assert!(calls.is_empty(), "{calls:?}\n{wgsl}");
    assert_gpu_wgsl_valid(BUILTIN_OPERANDS);
}

/// The value the built-ins receive is the smallest `i32` on the device, as on
/// the host.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_builtins_given_the_smallest_i32_compute_as_the_host_does() {
    assert_gpu_runs_with_output(
        BUILTIN_OPERANDS,
        "-2147483643 -2147483641 -2147483628 5 -7 9\n\
         -2147483643 -2147483641 -2147483628 5 -7 9",
    );
}

/// An atomic built-in takes the smallest `i32` as the value it combines and
/// as the value a compare-exchange expects, through the helper.
#[test]
fn test_wgsl_no_atomic_takes_the_smallest_i32_literal() {
    let source = "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var low = Array<Atomic<i32>, 1>()
    gpu forall i in 0..4
        atomic_min(low, 0, -2147483648)
        atomic_compare_exchange(low, 0, -2147483648, i as i32)
";
    let wgsl = compile_to_wgsl(source);
    assert!(wgsl.contains("atomicMin("), "{wgsl}");
    assert!(wgsl.contains("atomicCompareExchangeWeak("), "{wgsl}");
    let calls = calls_passing_smallest_i32(&wgsl);
    assert!(calls.is_empty(), "{calls:?}\n{wgsl}");
    assert_gpu_wgsl_valid(source);
}

/// A vector of `i32` built in a kernel takes the smallest `i32` as a
/// component through the helper.
#[test]
fn test_wgsl_no_vector_constructor_takes_the_smallest_i32_literal() {
    let source = "
use system.gpu.vector
use system.collections.array

fn main()
    gpu var dst = Array<i32, 2>()
    gpu forall i in 0..2
        let v = Vec2<i32>(-2147483648, i as i32)
        dst[i] = v.x
";
    let wgsl = compile_to_wgsl(source);
    assert!(wgsl.contains("vec2<i32>("), "{wgsl}");
    let calls = calls_passing_smallest_i32(&wgsl);
    assert!(calls.is_empty(), "{calls:?}\n{wgsl}");
    assert_gpu_wgsl_valid(source);
}
