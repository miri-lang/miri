// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Persistent device buffer per `gpu`-resident binding. A `gpu var` binding's
// device buffer is allocated and uploaded once, then reused across every kernel
// launch that captures it; only a cross-residency readback (`let h = g`) fences
// and copies back. The residency cost counters in `src/runtime/gpu/` make this
// observable from source, so these tests assert the exact upload / launch /
// readback / fence / release budget end-to-end through native dispatch. A
// binding's buffer is freed once, at the binding's last use.

use super::device::require_gpu_int64;
use super::utils::*;

/// Persistent buffer test: the two-stage pipeline pays exactly one upload, two
/// launches, and one readback (one fence). `host[7] = (7*7)*2 = 98`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn two_stage_pipeline_reuses_one_device_buffer() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0, 0, 0, 0, 0]

    gpu forall i in 0..8
        data[i] = i * i

    gpu forall i in 0..8
        data[i] = data[i] * 2

    let host = data
    println(f'{host[7]} {gpu_uploads()} {gpu_launches()} {gpu_readbacks()} {gpu_fences()}')
",
        "98 1 2 1 1",
    );
}

/// Adding a third `forall` block that captures the same binding adds one
/// launch and zero uploads.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn third_capture_adds_launch_not_upload() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0, 0, 0, 0, 0]

    gpu forall i in 0..8
        data[i] = i * i

    gpu forall i in 0..8
        data[i] = data[i] * 2

    gpu forall i in 0..8
        data[i] = data[i] + 1

    let host = data
    println(f'{host[7]} {gpu_uploads()} {gpu_launches()}')
",
        "99 1 3",
    );
}

/// A `gpu` binding declared inside a function called more than once must
/// start each runtime lifetime fresh: the second call re-uploads its host
/// bytes instead of reusing the first call's stale device buffer, and each
/// call releases the buffer it uploaded. The kernel reads `data[i]` on the
/// RHS, so a stale buffer would corrupt the result.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn redeclared_binding_in_repeated_call_reuploads() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn run() int
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..4
        data[i] = data[i] + 5
    let host = data
    return host[3]

fn main()
    gpu_reset_telemetry()
    let a = run()
    let b = run()
    println(f'{a} {b} {gpu_uploads()} {gpu_launches()} {gpu_releases()}')
",
        "5 5 2 2 2",
    );
}

/// A `gpu`-resident binding survives being read twice, and each read produces
/// the device's results. With no launch between them, the second read finds
/// the host array current and needs no readback of its own. The persistent
/// buffer means a single upload still covers both stages.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_second_read_with_no_launch_between_needs_no_second_readback() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var arr = [0, 0, 0, 0]
    gpu forall i in 0..4
        arr[i] = i * i

    let h = arr
    let h2 = arr
    println(f'{h[3]} {h2[3]} {gpu_uploads()} {gpu_readbacks()}')
",
        "9 9 1 1",
    );
}

/// Assigning a host array to a gpu-resident binding performs a real upload.
/// The kernel reads the assigned values, proving the upload is not a silent
/// host-side copy that skips device transfer.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_var_assignment_from_host_array_uploads() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [1, 1, 1, 1]
    gpu forall i in 0..4
        data[i] = data[i] + 10

    let host1 = data
    println(f'{host1[0]} {host1[1]} {host1[2]} {host1[3]}')

    data = [2, 2, 2, 2]

    gpu forall i in 0..4
        data[i] = data[i] + 20

    let host2 = data
    println(f'{host2[0]} {host2[1]} {host2[2]} {host2[3]} {gpu_uploads()}')
",
        "11 11 11 11\n22 22 22 22 2",
    );
}

/// A `gpu`-to-`gpu` move (`gpu var b = a`) transfers the source's persistent
/// device buffer to the target instead of allocating a fresh one. `b` reuses
/// the buffer `a` already uploaded and launched into, so the second stage adds
/// a launch with zero extra uploads and observes the device-side results of the
/// first stage. `a[0] = 1 + 10 = 11` on the device, then `b[0] = 11 + 100 = 111`.
/// The one buffer is released once, after `b`'s last use: `a` is left holding
/// none, so its end frees nothing.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_to_gpu_move_transfers_device_buffer() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var a = [1, 1, 1, 1]
    gpu forall i in 0..4
        a[i] = a[i] + 10

    gpu var b = a
    gpu forall i in 0..4
        b[i] = b[i] + 100

    let host = b
    println(f'{host[0]} {gpu_uploads()} {gpu_launches()} {gpu_releases()}')
",
        "111 1 2 1",
    );
}

/// Assigning a new value to a binding moved out of (`a = ...` after
/// `gpu var b = a`) gives it storage of its own. Its upload must not land in the
/// device buffer `b` took over, which holds `b`'s launch results.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn reassigning_a_moved_from_gpu_var_leaves_the_move_target_intact() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var a = [0, 0, 0, 0]
    gpu var b = a
    gpu forall i in 0..4
        b[i] = i * 5
    a = [9, 9, 9, 9]
    let z = b
    let y = a
    println(f'{z[2]} {y[2]}')
",
        "10 9",
    );
}

/// The same hand-over repeated on every turn of a loop: each turn's `b` takes
/// the buffer `a` holds, launches on it, and `a` is then refilled.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_move_and_reassignment_on_every_loop_turn_keep_both_values() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var a = [0, 0, 0, 0]
    var k = 0
    var sum = 0
    while k < 3
        gpu var b = a
        gpu forall i in 0..4
            b[i] = b[i] + i * 5 + k
        a = [k, k, k, k]
        let z = b
        sum = sum + z[2]
        k = k + 1
    let y = a
    println(f'{sum} {y[2]} {gpu_launches()} {gpu_releases()}')
",
        "34 2 3 3",
    );
}

/// A `gpu`-resident binding's persistent device buffer is freed before its
/// function returns. `use_gpu` declares `data`, uploads it on the launch,
/// reads it back and returns; the readback is `data`'s last use and releases
/// the buffer. Observed from `main` after the call returns: exactly one
/// release, one upload, one launch.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn resident_buffer_released_when_binding_leaves_scope() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn use_gpu() int
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..4
        data[i] = i * i
    let host = data
    return host[3]

fn main()
    gpu_reset_telemetry()
    let value = use_gpu()
    println(f'{value} {gpu_uploads()} {gpu_launches()} {gpu_releases()}')
",
        "9 1 1 1",
    );
}

/// Simpler test: upload without a launch on host-only system.
/// Since no GPU adapter exists, this just tests the structure is correct.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_var_assignment_uploads_count() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [1, 1, 1, 1]
    gpu forall i in 0..4
        data[i] = data[i] * 2

    println(f'after first launch: {gpu_uploads()}')

    data = [3, 3, 3, 3]
    println(f'after assignment: {gpu_uploads()}')

    gpu forall i in 0..4
        data[i] = data[i] + 1

    let host = data
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {gpu_uploads()}')
",
        "after first launch: 1\nafter assignment: 2\n4 4 4 4 2",
    );
}

/// A binding's buffer is released at the binding's last use, not when its
/// scope ends: by the time `main` reads the counters, the readback into `host`
/// was `data`'s last use and its buffer is already freed.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_is_released_at_its_last_use_not_at_scope_end() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..4
        data[i] = i * i
    let host = data
    println(f'{host[3]} {gpu_releases()}')
",
        "9 1",
    );
}

/// A binding declared before a loop and last used inside it keeps its buffer
/// for every turn: no turn frees it, one upload covers all three launches, and
/// it is released once, after the loop.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_last_used_in_a_loop_is_released_once_after_it() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn main()
    gpu_reset_telemetry()
    gpu var data = [0, 0, 0, 0]
    var k = 0
    var during = 0
    while k < 3
        gpu forall i in 0..4
            data[i] = data[i] + 1
        during = during + gpu_releases()
        k = k + 1
    println(f'{during} {gpu_releases()} {gpu_uploads()} {gpu_launches()}')
",
        "0 1 1 3",
    );
}

/// A binding used on one branch only is released on both: the branch that
/// launches frees its buffer after reading it back, the other closes the
/// binding without a buffer to free, and a later call starts balanced.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_used_on_one_branch_is_released_on_both() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.gpu

fn run(flag bool) int
    gpu var data = [1, 1, 1, 1]
    if flag
        gpu forall i in 0..4
            data[i] = data[i] + 1
        let host = data
        return host[0]
    return 0

fn main()
    gpu_reset_telemetry()
    let a = run(true)
    let b = run(false)
    let c = run(true)
    println(f'{a} {b} {c} {gpu_uploads()} {gpu_releases()}')
",
        "2 0 2 2 2",
    );
}
