// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Tests for variable-bound `forall` loops.
// The range end can be a runtime Int expression (not just a literal).

use super::device::{assert_gpu_runs_with_output, gpu_int64_available, require_gpu_int64};
use super::helpers::assert_gpu_wgsl_valid;
use super::utils::{assert_runs_with_output, assert_runtime_error};

/// AC3: WGSL emission produces valid WGSL with uniform binding.
#[test]
fn wgsl_valid_with_runtime_bound() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    let n = 4
    gpu let a = [1, 2, 3, 4]
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in 0..n
        dst[i] = a[i]
";
    assert_gpu_wgsl_valid(source);
}

/// AC4: End-to-end dispatch with runtime Int end.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_int_variable_bound_dispatches_correctly() {
    let source = "
use system.gpu
use system.collections.array

gpu let a = [10, 20, 30, 40]
gpu let b = [1, 2, 3, 4]
gpu var dst = [0, 0, 0, 0]

let n = 4
gpu forall i in 0..n
    dst[i] = a[i] + b[i]

let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_gpu_runs_with_output(source, "11 22 33 44");
}

/// AC4: Runtime end via method call on gpu-resident buffer.
/// e.g., `gpu forall i in 0..g.length()` where g is `gpu let`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_bound_via_gpu_buffer_length() {
    let source = "
use system.gpu
use system.collections.array

gpu let src = [5, 6, 7, 8, 9]
gpu var dst = [0, 0, 0, 0, 0]

gpu forall i in 0..src.length()
    dst[i] = src[i] * 2

let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]} {host[4]}')
";
    assert_gpu_runs_with_output(source, "10 12 14 16 18");
}

/// AC5: Empty range (n=0) is a clean no-op.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn empty_runtime_range_is_noop() {
    let source = "
use system.gpu
use system.collections.array

gpu var dst = [999, 999, 999, 999]
let n = 0
gpu forall i in 0..n
    dst[i] = i + 100
let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_gpu_runs_with_output(source, "999 999 999 999");
}

/// A negative runtime end stops the program before the launch: a `forall`
/// index is never negative.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negative_runtime_range_stops_the_program() {
    let source = "
use system.gpu
use system.collections.array

gpu var dst = [888, 888, 888, 888]
let n = -5
gpu forall i in 0..n
    dst[i] = i + 100
let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    super::utils::assert_runtime_error(source, "MER_RT_023");
}

/// Inclusive runtime range iterates over correct element count.
/// `0..=n` where n=4 should iterate i=0,1,2,3,4 (5 total), not 4.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn inclusive_runtime_range_includes_end() {
    let source = "
use system.gpu
use system.collections.array

gpu var dst = [999, 999, 999, 999, 999]
let n = 4
gpu forall i in 0..=n
    dst[i] = i
let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]} {host[4]}')
";
    assert_gpu_runs_with_output(source, "0 1 2 3 4");
}

/// Over-dispatch guard: with a runtime bound `n` smaller than the captured
/// buffer, the grid rounds up to a full 256-thread block, but threads `i >= n`
/// must not write. `dst[2]` / `dst[3]` stay at their initial sentinel.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_bound_threads_beyond_n_do_not_write() {
    let source = "
use system.gpu
use system.collections.array

gpu let src = [10, 20]
gpu var dst = [999, 999, 999, 999]
let n = 2
gpu forall i in 0..n
    dst[i] = src[i]
let host = dst
println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_gpu_runs_with_output(source, "10 20 999 999");
}

/// The runtime bound is carried in a uniform buffer, which is control data and
/// must NOT be counted as a capture upload. This test mirrors the persistent-buffer
/// telemetry shape with a runtime bound: one `gpu var` binding pays exactly one
/// upload regardless of the two launches. If the uniform were counted, uploads
/// would be 3 (one per launch). Asserting `1` proves the exclusion.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_bound_uniform_is_not_counted_as_upload() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0, 0, 0, 0, 0]
    let n = 8

    gpu forall i in 0..n
        data[i] = i * i

    gpu forall i in 0..n
        data[i] = data[i] * 2

    let host = data
    println(f'{host[7]} {gpu_uploads()} {gpu_launches()} {gpu_readbacks()} {gpu_fences()}')
",
        "98 1 2 1 1",
    );
}

/// A bound outside the device's signed 32-bit `int` is refused: the launch
/// reports why and the program exits cleanly.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn bound_exceeds_the_device_int_range_errors() {
    require_gpu_int64();
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [0, 0, 0, 0]
    let n = 5000000000
    gpu forall i in 0..n
        data[i] = i
";
    assert_runtime_error(source, "outside the device's 32-bit int range");
}

/// A negative end known only at run time stops the program with the
/// negative-bound trap, whatever the start: a `forall` index is never negative.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negative_bound_stops_the_program_with_its_code() {
    require_gpu_int64();
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [999, 999, 999, 999]
    let n = -10
    gpu forall i in 0..n
        data[i] = i
    let host = data
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_runtime_error(source, "MER_RT_023");
}

/// A start at the device `int` minimum is a negative bound: the program
/// stops with the negative-bound trap before any launch length is computed.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_start_at_the_device_int_minimum_stops_as_a_negative_bound() {
    require_gpu_int64();
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [0, 0, 0, 0]
    let s = 0 - 2147483648
    let n = 1
    gpu forall i in s..n
        if i < 4
            data[i] = i + 1
";
    assert_runtime_error(source, "MER_RT_023");
}

/// A runtime end far below zero stops the program before the launch: a
/// `forall` index is never negative, so no launch length is computed from a
/// distance that does not fit an `int`. Runs in the local suite wherever an
/// adapter with 64-bit integers exists, so it does not wait for the hardware
/// job to notice.
#[test]
fn a_runtime_end_far_below_zero_stops_the_program_before_the_launch() {
    if !gpu_int64_available() {
        eprintln!("[skipped: no SHADER_INT64-capable GPU adapter available]");
        return;
    }
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [777, 777]
    let very_negative = -(9223372036854775807)
    gpu forall i in 1000..very_negative
        dst[i] = i
    let host = dst
    println(f'{host[0]} {host[1]}')
";
    super::utils::assert_runtime_error(source, "MER_RT_023");
}
