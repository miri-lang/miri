// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A fault a kernel recorded that nothing read back is reported when the
//! program ends, however it ends. The runtime ends every program through one
//! shutdown routine, in a stated order: output is flushed, a pending device
//! fault is reported, the profile is written, then the statistics and the
//! leak reports run. A return from `main` and a call to `exit` both go
//! through it, so neither a leak nor an early `exit` hides the fault, and the
//! fault does not hide the leak.

use crate::utils::miri_run;

const INDEX_OUT_OF_BOUNDS: &str = "index out of bounds (MER_RT_011)";
const OVERFLOW: &str = "integer overflow: the result does not fit its type";
const LEAK: &str = "MIRI_LEAK_CHECK: leaked 1 inline block(s)";

/// A program that leaks one block and launches a kernel whose overflow
/// nothing reads back, doing `first` and then `second`.
fn leak_and_fault_program(first: &str, second: &str) -> String {
    format!(
        "
use system.testing

fn main()
{first}
{second}
    println(\"done\")
"
    )
}

const LEAK_STATEMENT: &str = "    simulate_closure_leak()";

const OVERFLOWING_LAUNCH: &str = "    gpu var buf = [2147483647, 2147483647]
    gpu forall i in 0..2
        buf[i] = buf[i] + 1";

/// Asserts the run of `program` failed and reported both the device fault
/// and the leak, the fault first.
fn assert_fault_then_leak(program: &str) {
    let result = miri_run(program);
    let output = result.output();
    assert!(!result.success, "the run must fail:\n{output}");
    let fault = output.find(OVERFLOW);
    let leak = output.find(LEAK);
    assert!(
        fault.is_some(),
        "the device fault is not reported:\n{output}"
    );
    assert!(leak.is_some(), "the leak is not reported:\n{output}");
    assert!(
        fault < leak,
        "the fault is reported after the leak:\n{output}"
    );
}

/// The leak happens before the kernel is launched.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_a_leak_before_a_faulting_launch_reports_both() {
    assert_fault_then_leak(&leak_and_fault_program(LEAK_STATEMENT, OVERFLOWING_LAUNCH));
}

/// The kernel is launched before the leak happens.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_a_faulting_launch_before_a_leak_reports_both() {
    assert_fault_then_leak(&leak_and_fault_program(OVERFLOWING_LAUNCH, LEAK_STATEMENT));
}

/// `exit(0)` after a kernel indexed past the end of its buffer, with nothing
/// read back, still reports the fault and fails the run.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_exit_after_a_kernel_bounds_fault_reports_the_fault() {
    let result = miri_run(
        "
use system.process

fn main()
    gpu var buf = [7, 7]
    gpu let src = [7, 7]
    gpu var d = [0, 5]
    gpu forall i in 0..2
        buf[i] = src[d[i]]
    println(\"before exit\")
    exit(0)
",
    );
    let output = result.output();
    assert!(!result.success, "the run must fail:\n{output}");
    assert!(output.contains("before exit"), "output was lost:\n{output}");
    assert!(
        output.contains(INDEX_OUT_OF_BOUNDS),
        "the device fault is not reported:\n{output}"
    );
}
