// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A function whose `forall` runs atomics on a parameter: the caller decides
//! where the buffer lives, so a gpu-resident argument runs the loop on the
//! GPU and a host buffer runs it on the host. A function handing its buffer
//! on to such a function, or a loop handing it to a function running the
//! atomic, behaves the same.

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
    count(out hits)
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
fn a_host_buffer_passed_to_a_function_running_atomics_on_it_runs_the_loop_on_the_host() {
    assert_runs_with_output(
        &program(
            "
fn main()
    var on_host = Array<Atomic<u32>, 1>()
    count(out on_host)
    let h = on_host
    println(f\"<{h[0]}>\")
",
        ),
        "<6>",
    );
}

#[test]
fn a_gpu_resident_and_a_host_argument_of_one_atomic_forall_build_in_one_program() {
    assert_builds(&program(
        "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count(out hits)
    var on_host = Array<Atomic<u32>, 1>()
    count(out on_host)
    let h = hits
    let o = on_host
    println(f\"<{h[0]} {o[0]}>\")
",
    ));
}

#[test]
fn a_function_running_atomics_on_its_own_host_buffer_runs_them() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn count() u32
    var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        atomic_add(hits, 0, 1 as u32)
    let h = hits
    return h[0]

fn main()
    println(f\"<{count()}>\")
",
        "<3>",
    );
}

#[test]
fn an_atomic_forall_over_a_host_buffer_in_main_runs_on_the_host() {
    assert_runs_with_output(
        "
use system.io
use system.gpu.atomic
use system.collections.array

fn main()
    var hits = Array<Atomic<u32>, 1>()
    forall x in 0..3
        atomic_add(hits, 0, 1 as u32)
    let h = hits
    println(f\"<{h[0]}>\")
",
        "<3>",
    );
}

#[test]
fn a_function_running_atomics_on_its_parameter_is_a_host_value() {
    assert_runs_with_output(
        &program(
            "
fn main()
    let run = count
    var on_host = Array<Atomic<u32>, 1>()
    run(out on_host)
    let h = on_host
    println(f\"<{h[0]}>\")
",
        ),
        "<6>",
    );
}

/// `COUNT` and a function handing its buffer on to `count`, then `main`.
fn wrapped(main: &str) -> String {
    program(&format!(
        "
fn count_via(hits out Array<Atomic<u32>, 1>)
    count(out hits)
{main}"
    ))
}

const WRAPPER_GPU_CALLER: &str = "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count_via(out hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
fn an_atomic_forall_reached_through_a_function_handing_its_buffer_on_builds() {
    assert_builds(&wrapped(WRAPPER_GPU_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_atomic_forall_reached_through_a_function_handing_its_buffer_on_runs_on_it() {
    assert_runs_with_output(&wrapped(WRAPPER_GPU_CALLER), "<6>");
}

/// Two functions deep: each hands its buffer to the next, the last runs the
/// loop.
const DEEP_WRAPPER_GPU_CALLER: &str = "
fn count_far(hits out Array<Atomic<u32>, 1>)
    count_via(out hits)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count_far(out hits)
    count_via(out hits)
    let h = hits
    println(f\"<{h[0]}>\")
";

#[test]
fn an_atomic_forall_reached_through_a_chain_of_functions_builds() {
    assert_builds(&wrapped(DEEP_WRAPPER_GPU_CALLER));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_atomic_forall_reached_through_a_chain_of_functions_runs_each_loop() {
    assert_runs_with_output(&wrapped(DEEP_WRAPPER_GPU_CALLER), "<12>");
}

#[test]
fn a_host_buffer_passed_to_a_function_handing_it_on_to_an_atomic_forall_runs_on_the_host() {
    assert_runs_with_output(
        &wrapped(
            "
fn main()
    var on_host = Array<Atomic<u32>, 1>()
    count_via(out on_host)
    let h = on_host
    println(f\"<{h[0]}>\")
",
        ),
        "<6>",
    );
}

/// A loop whose threads hand the buffer to a function running the atomic.
const LOOP_HANDING_ON: &str = "
fn bump(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)

fn count_each(hits out Array<Atomic<u32>, 1>)
    forall x in 0..3
        bump(hits)
";

#[test]
fn a_forall_handing_its_buffer_to_a_function_running_an_atomic_builds() {
    assert_builds(&program(&format!(
        "{LOOP_HANDING_ON}\n{}",
        "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count_each(out hits)
    let h = hits
    println(f\"<{h[0]}>\")
"
    )));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_forall_handing_its_buffer_to_a_function_running_an_atomic_runs_on_its_argument() {
    let code = program(&format!(
        "{LOOP_HANDING_ON}\n{}",
        "
fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count_each(out hits)
    let h = hits
    println(f\"<{h[0]}>\")
"
    ));
    assert_runs_with_output(&code, "<3>");
}

#[test]
fn a_host_buffer_passed_to_a_forall_handing_it_to_an_atomic_runs_on_the_host() {
    let code = program(&format!(
        "{LOOP_HANDING_ON}\n{}",
        "
fn main()
    var on_host = Array<Atomic<u32>, 1>()
    count_each(out on_host)
    let h = on_host
    println(f\"<{h[0]}>\")
"
    ));
    assert_runs_with_output(&code, "<3>");
}
