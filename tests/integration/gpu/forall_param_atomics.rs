// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function whose `forall` runs atomics on a parameter: the caller decides
//! where the buffer lives, so a gpu-resident argument runs the loop on the
//! GPU, a host buffer is refused where it is passed, and a function no host
//! code calls is never compiled for the host.

use super::utils::*;

/// The function the tests call: its loop adds one per thread into `hits`,
/// over ranges whose bounds are known only at run time.
const COUNT: &str = "
use system.io
use system.gpu.atomic
use system.collections.array

fn a() int: return 0
fn b() int: return 2
fn c() int: return 0
fn d() int: return 3

fn count(hits out Array<Atomic<u32>, 1>)
    forall x, y in a()..b(), c()..d()
        atomic_add(hits, 0, 1 as u32)
";

/// `COUNT` followed by `main`.
fn program(main: &str) -> String {
    format!("{COUNT}\n{main}")
}

const GPU_CALLER: &str = "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count(hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_atomic_forall_in_a_function_runs_on_its_gpu_resident_argument() {
    assert_runs_with_output(&program(GPU_CALLER), "<6>");
}

#[test]
fn an_atomic_forall_in_a_function_called_with_a_gpu_resident_argument_builds() {
    assert_builds(&program(GPU_CALLER));
}

#[test]
fn a_function_running_atomics_on_its_parameter_builds_when_nothing_calls_it() {
    assert_builds(&program(
        "
fn main()
    println(\"<0>\")
",
    ));
}

#[test]
fn a_host_buffer_passed_to_a_function_running_atomics_on_it_is_refused_at_the_call() {
    let code = program(
        "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count(hits)
    var on_host = Array<Atomic<u32>, 1>()
    count(on_host)
    let h = hits
    println(f\"<{h[0]}>\")
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_006", "count(on_host)");
    assert_eq!(
        refusal.message,
        "`count` runs `atomic_add` on its parameter `hits`, and atomics run on the GPU only, \
         so `count` cannot run on a host buffer"
    );
    assert_eq!(
        refusal.help.as_deref(),
        Some("declare the buffer passed as `hits` with `gpu var`, so `count` runs on the GPU")
    );
}

#[test]
fn a_function_running_atomics_on_its_own_host_buffer_is_refused_though_nothing_calls_it() {
    let code = "
use system.gpu.atomic
use system.collections.array

fn count()
    var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        atomic_add(hits, 0, 1 as u32)

fn main()
    println(\"<0>\")
";
    let refusal = assert_refused_at(code, "MER_TAR_006", "atomic_add(hits");
    assert_eq!(
        refusal.message,
        "`atomic_add` runs on the GPU only, but `hits` is a host buffer"
    );
}

#[test]
fn an_atomic_forall_over_a_host_buffer_in_main_is_refused_at_the_atomic() {
    let code = "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        atomic_add(hits, 0, 1 as u32)
    let h = hits
    println(f\"<{h[0]}>\")
";
    let refusal = assert_refused_at(code, "MER_TAR_006", "atomic_add(hits");
    assert_eq!(
        refusal.help.as_deref(),
        Some("declare `hits` with `gpu var`, so the code that touches it runs on the GPU")
    );
}

#[test]
fn a_function_running_atomics_on_its_parameter_is_refused_as_a_host_value() {
    let code = program(
        "
fn main()
    let run = count
    println(\"<0>\")
",
    );
    let refusal = assert_refused_at(&code, "MER_TAR_006", "let run = count");
    assert_eq!(
        refusal.message,
        "`count` runs `atomic_add` on its parameter `hits`, and atomics run on the GPU only, \
         so `count` cannot run on a host buffer"
    );
}
