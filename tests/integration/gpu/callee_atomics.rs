// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function a kernel calls that runs an atomic on the buffer the kernel
//! hands it.
//!
//! The function runs on the device, on the buffer of the kernel calling it,
//! so its atomic runs where atomics run. The call writes that buffer: a
//! `gpu frame` pass whose only write is such a call writes a gpu buffer. A
//! host call of the function is still refused where it is written, since an
//! atomic cannot run on a host buffer. A function that only hands its buffer
//! on to such a function, directly or through a chain of others, is one too.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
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

/// `BUMP` and a function handing its buffer on to `bump`, then `main`.
fn wrapped(main: &str) -> String {
    program(&format!(
        "
fn bump_via(hits Array<Atomic<u32>, 1>)
    bump(hits)
{main}"
    ))
}

/// A kernel of three threads, each calling `bump_via` on the kernel's buffer.
const WRAPPER_CALLER: &str = "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump_via(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
fn a_kernel_calling_a_function_handing_its_buffer_on_to_an_atomic_builds() {
    assert_builds(&wrapped(WRAPPER_CALLER));
}

#[test]
fn a_kernel_calling_a_function_handing_its_buffer_on_to_an_atomic_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(&wrapped(WRAPPER_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_calling_a_function_handing_its_buffer_on_to_an_atomic_runs_it_per_thread() {
    assert_gpu_runs_with_output(&wrapped(WRAPPER_CALLER), "<3>");
}

/// Three functions deep: each hands its buffer to the next, the last runs
/// the atomic.
const DEEP_WRAPPER_CALLER: &str = "
fn bump_far(hits Array<Atomic<u32>, 1>)
    bump_near(hits)

fn bump_near(hits Array<Atomic<u32>, 1>)
    bump_via(hits)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump_far(hits)
        bump_near(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
fn a_kernel_calling_a_chain_of_functions_handing_its_buffer_on_builds() {
    assert_builds(&wrapped(DEEP_WRAPPER_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_calling_a_chain_of_functions_handing_its_buffer_on_runs_each_atomic() {
    assert_gpu_runs_with_output(&wrapped(DEEP_WRAPPER_CALLER), "<6>");
}

/// A gpu struct whose field is a buffer of its own: the kernel hands the
/// field to the function handing it on, and a second function hands on a
/// field of the struct it is handed.
const FIELD_WRAPPER_CALLER: &str = "
struct Tally
    hits Array<Atomic<u32>, 1>
    seen Array<f32, 4>

fn bump_field(t Tally)
    bump_via(t.hits)

fn main()
    gpu var t = Tally(hits: Array<Atomic<u32>, 1>(), seen: [1.0, 2.0, 3.0, 4.0])
    gpu forall x in 0..3
        bump_via(t.hits)
        bump_field(t)
    let h = t
    println(f\"<{h.hits[0]}>\")
";

#[test]
fn a_kernel_handing_a_struct_field_through_a_function_to_an_atomic_builds() {
    assert_builds(&wrapped(FIELD_WRAPPER_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_handing_a_struct_field_through_a_function_to_an_atomic_runs_it() {
    assert_gpu_runs_with_output(&wrapped(FIELD_WRAPPER_CALLER), "<6>");
}

#[test]
fn a_frame_pass_calling_a_function_handing_its_buffer_on_to_an_atomic_bundles() {
    let manifest = read_manifest(&build_bundle_to_tempdir(
        "
use system.gpu
use system.gpu.atomic
use system.collections.array

fn bump(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)

fn bump_via(hits Array<Atomic<u32>, 1>)
    bump(hits)

gpu var hits = Array<Atomic<u32>, 1>()

gpu frame
    forall x in 0..3
        bump_via(hits)
",
    ));
    let passes = (manifest["framePasses"].as_array()).expect("framePasses is an array");
    validate_wgsl(passes[0]["wgsl"].as_str().expect("wgsl is a string"));
    let bindings = (passes[0]["bindings"].as_array()).expect("bindings is an array");
    let hits = (bindings.iter()).find(|binding| binding["name"] == "hits");
    assert_eq!(
        hits.map(|binding| binding["access"].clone()),
        Some(serde_json::json!("read_write")),
        "{manifest:#}"
    );
}

#[test]
fn a_host_call_of_a_function_handing_its_buffer_on_to_an_atomic_is_refused_at_the_call() {
    let code = wrapped(
        "
fn main()
    var on_host = Array<Atomic<u32>, 1>()
    bump_via(on_host)
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_006", "bump_via(on_host)");
    assert_eq!(
        refusal.message,
        "`bump_via` hands its parameter `hits` on to `bump`, which runs `atomic_add` on it, \
         and atomics run on the GPU only, so `bump_via` cannot run on a host buffer"
    );
    assert_eq!(
        refusal.help.as_deref(),
        Some("declare the buffer passed as `hits` with `gpu var`, so `bump_via` runs on the GPU")
    );
}

#[test]
fn a_host_call_of_a_chain_of_functions_handing_its_buffer_on_names_the_atomic() {
    let code = wrapped(
        "
fn bump_near(hits Array<Atomic<u32>, 1>)
    bump_via(hits)

fn main()
    var on_host = Array<Atomic<u32>, 1>()
    bump_near(on_host)
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_006", "bump_near(on_host)");
    assert_eq!(
        refusal.message,
        "`bump_near` hands its parameter `hits` on to `bump`, which runs `atomic_add` on it, \
         and atomics run on the GPU only, so `bump_near` cannot run on a host buffer"
    );
}

#[test]
fn a_function_handing_a_host_buffer_of_its_own_to_an_atomic_is_refused_at_the_hand_off() {
    let code = program(
        "
fn bump_own()
    var on_host = Array<Atomic<u32>, 1>()
    bump(on_host)

fn main()
    println(\"<0>\")
",
    );
    assert_refused_at(&code, "MER_TAR_006", "bump(on_host)");
}

#[test]
fn a_kernel_calling_a_printing_function_handing_its_buffer_on_is_refused_at_the_call() {
    let code = program(
        "
fn bump_loud(hits Array<Atomic<u32>, 1>)
    println(\"bump\")
    bump(hits)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        bump_loud(hits)
    let h = hits
    println(f\"<{h[0]}>\")
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_008", "bump_loud(hits)");
    assert_eq!(
        refusal.message,
        "Function calls host-only intrinsic which is not GPU-compatible"
    );
}
