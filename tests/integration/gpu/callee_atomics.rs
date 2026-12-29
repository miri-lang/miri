// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function a kernel calls that runs an atomic on the buffer the kernel
//! hands it.
//!
//! The function runs on the device, on the buffer of the kernel calling it,
//! so its atomic runs where atomics run. The call writes that buffer: a
//! `gpu frame` pass whose only write is such a call writes a gpu buffer. A
//! host call of the function is still refused where it is written, since an
//! atomic cannot run on a host buffer.

use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use super::utils::*;

/// The function the tests call: it adds one to the first element of the
/// buffer it is handed.
const BUMP: &str = "
use system.io
use system.gpu.atomic
use system.collections.array

fn bump(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)
";

/// `BUMP` followed by `main`.
fn program(main: &str) -> String {
    format!("{BUMP}\n{main}")
}

/// A kernel of three threads, each calling `bump` on the kernel's buffer.
const KERNEL_CALLER: &str = "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

/// A `gpu frame` pass whose only write is a call of `bump`.
const FRAME_CALLER: &str = "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu frame
        forall x in 0..3
            bump(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
fn a_kernel_calling_a_function_running_an_atomic_on_its_buffer_builds() {
    assert_builds(&program(KERNEL_CALLER));
}

#[test]
fn a_kernel_calling_a_function_running_an_atomic_on_its_buffer_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(&program(KERNEL_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_calling_a_function_running_an_atomic_on_its_buffer_runs_it_per_thread() {
    assert_gpu_runs_with_output(&program(KERNEL_CALLER), "<3>");
}

#[test]
fn a_function_running_an_atomic_on_its_buffer_may_call_another_that_does() {
    assert_builds(&program(
        "
fn bump_twice(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)
    bump(hits)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump_twice(hits)
    let h = hits
    println(f\"<{h[0]}>\")
",
    ));
}

#[test]
fn a_frame_pass_calling_a_function_running_an_atomic_on_its_buffer_writes_it() {
    assert_type_checks(&program(FRAME_CALLER));
}

#[test]
fn a_frame_pass_calling_a_function_declared_after_it_sees_its_atomic() {
    let code = "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu frame
        forall x in 0..3
            bump(hits)
    let h = hits
    println(f\"<{h[0]}>\")

fn bump(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)
";
    assert_type_checks(code);
}

#[test]
fn a_frame_pass_handing_its_buffer_to_a_function_writing_nothing_writes_nothing() {
    let code = "
use system.io
use system.gpu.atomic
use system.collections.array

fn peek(hits Array<Atomic<u32>, 1>) int
    return 0

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu frame
        forall x in 0..3
            let p = peek(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";
    let refusal = assert_refused_at(code, "MER_TAR_005", "forall x in 0..3");
    assert_eq!(
        refusal.message,
        "'gpu frame' pass must write at least one gpu buffer"
    );
}

#[test]
fn a_host_call_of_a_function_running_an_atomic_on_its_buffer_is_refused_at_the_call() {
    let code = program(
        "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump(hits)
    var on_host = Array<Atomic<u32>, 1>()
    bump(on_host)
    let h = hits
    println(f\"<{h[0]}>\")
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_006", "bump(on_host)");
    assert_eq!(
        refusal.message,
        "`bump` runs `atomic_add` on its parameter `hits`, and atomics run on the GPU only, \
         so `bump` cannot run on a host buffer"
    );
}
