// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A kernel launch the device refuses ends the program the way every other
// runtime fault does: the reason and a registered runtime code on one line of
// stderr, the same code in the `miri run` envelope, and exit status 1 — never
// a signal.

use super::device::require_gpu_int64;
use crate::hook_check_pending::hook_checked_output;
use crate::utils::{miri_cmd, miri_run_with_env};
use std::io::Write;
use tempfile::NamedTempFile;

/// The exit status of `miri run --format json`, with each of `env` set, and
/// the envelope it printed.
fn run_json(source: &str, env: &[(&str, &str)]) -> (Option<i32>, serde_json::Value) {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{}", source).expect("the source is written");
    let path = file.path().to_str().expect("the path is UTF-8");
    let mut command = miri_cmd();
    command.envs(env.iter().copied());
    let output = hook_checked_output(command.arg("run").arg(path).arg("--format").arg("json"));
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let envelope = serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout));
    (output.status.code(), envelope)
}

/// Holds `stderr` to one `Runtime error:` line, which gives `reason` and ends
/// with the launch failure's code: the GPU runtime hands its reason to the
/// trap rather than printing a line of its own beside the trap's.
fn assert_one_coded_line(stderr: &str, reason: &str) {
    let reports: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("Runtime error: "))
        .collect();
    assert_eq!(
        reports.len(),
        1,
        "a failed launch must be reported on one line:\n{stderr}"
    );
    assert!(
        reports[0].contains(reason) && reports[0].ends_with(" (MER_RT_013)"),
        "the line must give the reason `{reason}` and end with the code:\n{stderr}"
    );
}

fn assert_launch_failure(source: &str, reason: &str) {
    assert_launch_failure_with_env(source, reason, &[]);
}

fn assert_launch_failure_with_env(source: &str, reason: &str, env: &[(&str, &str)]) {
    let (status, envelope) = run_json(source, env);
    assert_eq!(
        envelope["ok"], false,
        "the failed launch reported ok: {envelope}"
    );
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_013",
        "the failed launch is not reported as MER_RT_013: {envelope}"
    );
    assert_eq!(status, Some(1), "a failed launch must exit 1: {envelope}");
    let stderr = envelope["stderrTail"].as_str().unwrap_or_default();
    assert_one_coded_line(stderr, reason);
}

/// A launch that needs only a device: four threads over a resident array.
const SMALL_LAUNCH: &str = "
fn main()
    gpu var buf = [0, 0, 0, 0]
    gpu forall i in 0..4
        buf[i] = 1
    let host = buf
    println(f\"{host[0]}\")
";

/// A launch on a machine with no reachable adapter is refused on one line
/// that gives the reason and the code. `WGPU_BACKEND=noop` selects a backend
/// that hands out no adapter on any host, so this needs no GPU.
#[test]
fn a_launch_without_an_adapter_reports_its_reason_and_code_on_one_line() {
    let reason = "GPU launch failed: no compatible GPU adapter found";
    assert_launch_failure_with_env(SMALL_LAUNCH, reason, &[("WGPU_BACKEND", "noop")]);
    let result = miri_run_with_env(SMALL_LAUNCH, "WGPU_BACKEND", "noop");
    assert!(
        !result.success,
        "the failed launch ran: {}",
        result.output()
    );
    assert_one_coded_line(&result.stderr, reason);
}

const OVERSIZED_GRID: &str = "
use system.gpu
use system.collections.array

gpu fn addk(a Array<f32,4>, b Array<f32,4>, c out Array<f32,4>)
    let x = 1

fn main() int:
    gpu let a = [1.0, 2.0, 3.0, 4.0]
    gpu let b = [5.0, 6.0, 7.0, 8.0]
    gpu var c = Array<f32,4>()
    addk(a, b, out c).launch(Dim3(GRID, 1, 1), Dim3(1, 1, 1))
    return 0
";

/// A grid wider than the device allows is refused with its reason and a
/// clean exit.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn oversized_grid_exits_cleanly_with_a_runtime_code() {
    require_gpu_int64();
    assert_launch_failure(
        &OVERSIZED_GRID.replace("GRID", "100000"),
        "grid dimensions exceed device limits",
    );
}

/// A grid dimension past `u32::MAX` is refused rather than wrapped to a
/// different, possibly launchable, grid: `4294967297` would otherwise wrap to
/// a one-workgroup launch that silently succeeds.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn grid_dimension_past_u32_is_refused_not_wrapped() {
    require_gpu_int64();
    assert_launch_failure(
        &OVERSIZED_GRID.replace("GRID", "4294967297"),
        "grid dimensions exceed device limits",
    );
    assert_launch_failure(
        &OVERSIZED_GRID.replace("GRID", "5000000000"),
        "grid dimensions exceed device limits",
    );
}

/// A captured scalar known only at run time that does not fit its 32-bit
/// device lane is refused before the launch through the same clean exit: the
/// value on stderr, MER_RT_013 in the envelope, exit status 1.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn out_of_range_capture_exits_cleanly_with_a_runtime_code() {
    require_gpu_int64();
    assert_launch_failure(
        "
use system.gpu

fn big() int
    return 5000000000

fn main()
    gpu var buf = [0, 0, 0, 0]
    let k = big()
    gpu forall i in 0..4
        buf[i] = k
    let host = buf
    println(f\"{host[3]}\")
",
        "exceeds i32 range",
    );
}

/// A runtime `forall` bound past the device's signed 32-bit `int` is refused
/// with its reason and a clean exit, rather than clamped or wrapped into a
/// different range: `2147483645..2147483649` would otherwise run two of its
/// four iterations.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_loop_bound_past_the_device_int_range_exits_cleanly() {
    assert_launch_failure(
        "
use system.io
use system.collections.array

fn start() int:
    return 2147483645

fn main() int:
    gpu var dst = Array<int, 4>()
    let s = start()
    forall i in s..s + 4
        dst[i - s] = 1
    let h = dst
    println(f'{h[0]} {h[3]}')
    return 0
",
        "outside the device's 32-bit int range",
    );
}

/// A negative runtime start below the device's `int` range never reaches the
/// launch: it is a negative bound, so the program stops with that trap's code
/// and exits 1.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn runtime_range_start_below_the_device_int_range_stops_as_a_negative_bound() {
    let (status, envelope) = run_json(
        "
use system.io
use system.collections.array

fn main() int:
    gpu var dst = Array<int, 4>()
    let s = 0 - 2147483650
    forall i in s..s + 4
        dst[i] = 1
    return 0
",
        &[],
    );
    assert_eq!(envelope["ok"], false, "the negative bound ran: {envelope}");
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_023",
        "the negative bound is not reported as MER_RT_023: {envelope}"
    );
    assert_eq!(status, Some(1), "a negative bound must exit 1: {envelope}");
}

/// A buffer element that does not fit its 32-bit device lane, assigned to a
/// resident binding after its first launch, is refused through the same clean
/// exit as the element a launch uploads: the value on one line with
/// MER_RT_013, exit status 1, and never a run that goes on with the device
/// buffer holding its old values.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_element_past_its_lane_in_an_upload_exits_cleanly_with_a_runtime_code() {
    require_gpu_int64();
    assert_launch_failure(
        "
fn big() int
    return 5000000000

fn main()
    gpu var buf = [0, 0, 0, 0]
    gpu forall i in 0..4
        buf[i] = 1
    var h = [1, 2, 3, big()]
    buf = h
    gpu forall i in 0..4
        buf[i] = buf[i] + 1
    let back = buf
    println(f\"{back[3]}\")
",
        "element 3: value 5000000000 exceeds i32 range",
    );
}

/// An upload into a resident binding and its readback, with no launch between
/// them, under a backend that hands out no adapter.
const UPLOAD_WITHOUT_A_LAUNCH: &str = "
fn main()
    gpu var buf = [0, 0, 0, 0]
    var h = [1, 2, 3, 4]
    buf = h
    let back = buf
    println(f\"{back[3]}\")
";

/// An upload and a readback that no launch has given a device buffer need no
/// device: the host array is the authoritative copy, so they run on a machine
/// with no adapter rather than trapping. Asking for the device first would
/// refuse every program that declares a gpu binding and never launches.
#[test]
fn an_upload_no_launch_has_backed_needs_no_device() {
    let result = miri_run_with_env(UPLOAD_WITHOUT_A_LAUNCH, "WGPU_BACKEND", "noop");
    assert!(
        result.success,
        "the upload asked for a device: {}",
        result.output()
    );
    assert_eq!(result.stdout.trim(), "4", "{}", result.output());
}

/// An upload ahead of a launch on a machine with no adapter is reported once,
/// by the launch that needs the device, on the same one coded line as any
/// refused launch: the upload neither fails silently nor adds a line of its
/// own.
#[test]
fn an_upload_before_a_refused_launch_is_reported_on_one_coded_line() {
    let source = "
fn main()
    gpu var buf = [0, 0, 0, 0]
    var h = [1, 2, 3, 4]
    buf = h
    gpu forall i in 0..4
        buf[i] = buf[i] + 1
    let back = buf
    println(f\"{back[3]}\")
";
    let reason = "GPU launch failed: no compatible GPU adapter found";
    assert_launch_failure_with_env(source, reason, &[("WGPU_BACKEND", "noop")]);
}
