// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Tests for `forall` loops whose range *start* is a runtime Int expression
// (`a..n` with runtime `a`), not just a compile-time literal. The start is
// carried into the kernel via a second uniform scalar and the per-thread index
// is computed as `i = thread + start_uniform`.

use super::device::{assert_gpu_runs_with_output, require_gpu_int64};
use super::helpers::assert_gpu_wgsl_valid;

/// A runtime range start type-checks and emits valid WGSL with a uniform-bound
/// binding for the start scalar.
#[test]
fn wgsl_valid_with_runtime_start() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    let a = 1
    let n = 4
    gpu var dst = [0, 0, 0, 0]
    gpu forall i in a..n
        dst[i] = i * 10
";
    assert_gpu_wgsl_valid(source);
}

/// End-to-end: a runtime start writes only the `[start, end)` sub-range,
/// leaving elements below `start` untouched at their sentinel.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_writes_sub_range() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [7, 7, 7, 7]
    let a = 1
    let n = 4
    gpu forall i in a..n
        dst[i] = i * 10
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    // i = 1,2,3 written to 10,20,30; index 0 stays sentinel 7.
    assert_gpu_runs_with_output(source, "7 10 20 30");
}

/// Both start and end are runtime expressions.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_and_runtime_end() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [10, 20, 30, 40, 50]
    gpu var dst = [0, 0, 0, 0, 0]
    let a = 2
    let n = 5
    gpu forall i in a..n
        dst[i] = src[i]
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {host[4]}')
";
    // Only indices 2,3,4 are written; 0,1 stay 0.
    assert_gpu_runs_with_output(source, "0 0 30 40 50");
}

/// A runtime start equal to the end is an empty range: no writes.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_equal_to_end_is_noop() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [5, 5, 5, 5]
    let a = 4
    let n = 4
    gpu forall i in a..n
        dst[i] = 99
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_gpu_runs_with_output(source, "5 5 5 5");
}

/// A runtime start greater than the end is an empty range: no writes.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_greater_than_end_is_noop() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [5, 5, 5, 5]
    let a = 3
    let n = 1
    gpu forall i in a..n
        dst[i] = 99
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";
    assert_gpu_runs_with_output(source, "5 5 5 5");
}

/// Inclusive runtime range with a runtime start includes the end element.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_inclusive_range_includes_end() {
    let source = "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = [0, 0, 0, 0, 0]
    let a = 1
    let n = 3
    gpu forall i in a..=n
        dst[i] = i
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {host[4]}')
";
    // i = 1,2,3 (inclusive); indices 0,4 stay 0.
    assert_gpu_runs_with_output(source, "0 1 2 3 0");
}

/// The start uniform is control data, not a capture upload: two launches over
/// one `gpu var` binding pay exactly one upload.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_uniform_is_not_counted_as_upload() {
    require_gpu_int64();
    use super::utils::assert_runs_with_output;
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0, 0, 0, 0, 0]
    let a = 2
    let n = 8

    gpu forall i in a..n
        data[i] = i * i

    gpu forall i in a..n
        data[i] = data[i] * 2

    let host = data
    println(f'{host[7]} {gpu_uploads()} {gpu_launches()} {gpu_readbacks()} {gpu_fences()}')
",
        "98 1 2 1 1",
    );
}

/// The range start and end reach the kernel as signed 32-bit uniforms, so a
/// negative runtime bound keeps its sign on the device.
#[test]
fn runtime_start_and_bound_uniforms_are_signed() {
    let wgsl = super::helpers::compile_to_wgsl(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    let s = 0 - 3
    let e = 5
    forall i in s..e
        dst[i + 3] = i
",
    );
    assert!(
        wgsl.contains("var<uniform> _bound_x: i32;")
            && wgsl.contains("var<uniform> _start_x: i32;"),
        "expected signed loop-bound and range-start uniforms:\n{wgsl}"
    );
}

/// A negative runtime start visits every index from the start, exactly as
/// the host loop does.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negative_runtime_start_matches_the_host_loop() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    let s = 0 - 3
    let e = 5
    forall i in s..e
        dst[i + 3] = i
    let h = dst
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {h[4]} {h[5]} {h[6]} {h[7]}')
    var c = Array<int, 8>()
    forall i in s..e
        c[i + 3] = i
    println(f'{c[0]} {c[1]} {c[2]} {c[3]} {c[4]} {c[5]} {c[6]} {c[7]}')
",
        "-3 -2 -1 0 1 2 3 4\n-3 -2 -1 0 1 2 3 4",
    );
}

/// A range whose start and runtime end are both negative covers exactly the
/// indices between them.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negative_start_and_negative_runtime_end() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.collections.array

fn main()
    gpu var dst = Array<int, 400>()
    let e = 0 - 1
    forall i in -300..e
        dst[i + 300] = i
    let h = dst
    println(f'{h[0]} {h[298]} {h[299]} {h[300]} {h[399]}')
",
        "-300 -2 0 0 0",
    );
}

/// A runtime end below a negative start is an empty range: no thread writes.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negative_runtime_range_ending_before_its_start_is_empty() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.collections.array

fn main()
    gpu var dst = [5, 5, 5, 5]
    let s = 0 - 2
    let e = 0 - 6
    forall i in s..e
        dst[i + 6] = 99
    let h = dst
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
",
        "5 5 5 5",
    );
}

/// A runtime start just below the device `int`'s maximum: the threads the
/// rounded-up workgroup dispatches past the end would wrap the loop variable
/// negative, and must still be masked off.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_near_the_device_int_maximum_masks_wrapped_threads() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    gpu var hits = Array<Atomic<u32>, 2>()
    let s = 2147483640
    forall i in s..s + 7
        if i < 0
            atomic_max(hits, 0, 1 as u32)
        else
            atomic_max(hits, 1, 1 as u32)
    let h = hits
    println(f'{h[0]} {h[1]}')
",
        "0 1",
    );
}

/// The literal-range analogue: the compiler sees the wrap is possible and
/// guards the start too.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn literal_start_near_the_device_int_maximum_masks_wrapped_threads() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    gpu var hits = Array<Atomic<u32>, 2>()
    forall i in 2147483640..2147483647
        if i < 0
            atomic_max(hits, 0, 1 as u32)
        else
            atomic_max(hits, 1, 1 as u32)
    let h = hits
    println(f'{h[0]} {h[1]}')
",
        "0 1",
    );
}

/// An ordinary literal range cannot wrap, so its kernel keeps the single
/// `< end` guard.
#[test]
fn literal_range_far_from_the_int_maximum_guards_only_its_end() {
    let wgsl = super::helpers::compile_to_wgsl(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    forall i in 0..8
        dst[i] = i
",
    );
    assert!(!wgsl.contains(">="), "unexpected start guard:\n{wgsl}");
}

/// A runtime start with a literal end: the grid is computed at run time, and
/// the end reaches the kernel as the loop's limit, one past it for `..=`.
const RUNTIME_START_LITERAL_END: &str = "
use system.io
use system.gpu

fn main()
    gpu var result = [0, 0, 0, 0]
    let k = 1
    gpu forall j in k..=2
        result[j] = result[j] + 10
    let host = result
    println(f'<{host[0]} {host[1]} {host[2]} {host[3]}>')
";

#[test]
fn wgsl_valid_with_runtime_start_and_literal_end() {
    assert_gpu_wgsl_valid(RUNTIME_START_LITERAL_END);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_start_with_literal_end_writes_sub_range() {
    assert_gpu_runs_with_output(RUNTIME_START_LITERAL_END, "<0 10 10 0>");
}

/// A 2-D loop whose second axis runs from a runtime start to a literal end,
/// beside an axis of two literals.
const RUNTIME_START_LITERAL_END_2D: &str = "
use system.io
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    let k = 1
    gpu forall x, y in 0..4, k..2
        dst[y * 4 + x] = x + y * 10
    let host = dst
    println(f'<{host[0]} {host[3]} {host[4]} {host[7]}>')
";

#[test]
fn wgsl_valid_with_a_2d_runtime_start_and_literal_end() {
    assert_gpu_wgsl_valid(RUNTIME_START_LITERAL_END_2D);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_2d_runtime_start_with_literal_end_writes_its_rows() {
    assert_gpu_runs_with_output(RUNTIME_START_LITERAL_END_2D, "<0 0 10 13>");
}

/// A 3-D loop whose last axis runs from a runtime start to a literal end and
/// whose first runs from a literal start to a runtime end.
const MIXED_BOUNDS_3D: &str = "
use system.io
use system.gpu
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    let k = 1
    let n = 2
    gpu forall x, y, z in 0..n, 0..2, k..=1
        dst[z * 4 + y * 2 + x] = 1 + x + y * 10
    let host = dst
    println(f'<{host[0]} {host[3]} {host[4]} {host[7]}>')
";

#[test]
fn wgsl_valid_with_mixed_3d_bounds() {
    assert_gpu_wgsl_valid(MIXED_BOUNDS_3D);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn mixed_3d_bounds_write_their_plane() {
    assert_gpu_runs_with_output(MIXED_BOUNDS_3D, "<0 0 1 12>");
}

/// A range's start is evaluated before its end, as `for` and the host
/// `forall` evaluate them: here through a loop a call passing a gpu-resident
/// buffer sends to the device, whose bounds the type checker checks as host
/// code.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_runtime_start_is_evaluated_before_the_end() {
    assert_gpu_runs_with_output(
        "
use system.io
use system.collections.array

fn lo() int
    println('start')
    return 1

fn hi() int
    println('end')
    return 3

fn run(result out Array<int, 4>)
    forall j in lo()..hi()
        result[j] = j

fn main()
    gpu var result = Array<int, 4>()
    run(result)
    let host = result
    println(f'<{host[1]} {host[2]} {host[3]}>')
",
        "start\nend\n<1 2 0>",
    );
}
