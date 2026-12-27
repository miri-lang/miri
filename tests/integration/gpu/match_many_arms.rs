// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `match` in a kernel whose switch has no literal target (its first arm is
// a guarded `_`), several, several leading to one arm (`1 | 2:`), or a `true:`
// and a `false:` arm on a `bool`. Each lowers to an `if` chain on the device,
// for the native and the web target, and computes what the host computes.

use std::sync::atomic::{AtomicU64, Ordering};

use miri::codegen::backend::BuildTarget;
use miri::pipeline::{BuildOptions, Pipeline};

use super::device::require_gpu_int64;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::*;

/// The elements a program prints, the length of both its arrays.
const LENGTH: usize = 8;

/// A program that runs `body` for `i` in `0..threads` twice, by a host loop
/// over `cpu` and by a kernel over `out`, then prints each array on a line.
/// `body` writes `out`; the host runs it writing `cpu`. `helper` is the
/// functions `body` calls.
fn host_and_kernel(helper: &str, threads: usize, body: &str) -> String {
    let host_body = body.replace("out[", "cpu[");
    let elements = |array: &str| -> String {
        (0..LENGTH)
            .map(|k| format!("{{{array}[{k}]}}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "
use system.collections.array

{helper}

fn main()
    var cpu = Array<int, {LENGTH}>()
    for i in 0..{threads}
{host_body}    println(f\"{cpu}\")
    gpu var out = Array<int, {LENGTH}>()
    gpu forall i in 0..{threads}
{body}    let host = out
    println(f\"{host}\")
",
        cpu = elements("cpu"),
        host = elements("host"),
    )
}

/// The line the host prints, then the same line from the kernel.
fn twice(line: &str) -> String {
    format!("{line}\n{line}")
}

/// Builds `source` for the web target, whose bundle carries the kernel's
/// WGSL, and fails the test if the build fails.
fn assert_builds_for_the_web(source: &str) {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let out = std::env::temp_dir()
        .join("miri_match_many_arms")
        .join(format!("b_{}_{}", std::process::id(), sequence));
    std::fs::create_dir_all(&out).expect("a directory for the bundle");
    let options = BuildOptions {
        target: BuildTarget::WebGpu,
        out_path: Some(out),
        release: false,
        opt_level: 0,
        preserve_frame_pointers: false,
        cpu_backend: Default::default(),
        emit_native_host: false,
        emit: Vec::new(),
    };
    if let Err(error) = Pipeline::new().build(source, &options) {
        panic!("the web build fails: {error:?}\n{source}");
    }
}

/// The kernel's WGSL is valid, and the web target builds the program too.
fn assert_lowers_on_every_target(source: &str) {
    assert_gpu_wgsl_valid(source);
    assert_builds_for_the_web(source);
}

const THREE_ARMS: &str = "        match i
            0: out[i] = 1
            1: out[i] = 2
            _: out[i] = 3
";

const LITERAL_ON_A_CONSTANT: &str = "        var k = i
        match 3
            3: k = i + 1
            _: k = i + 2
        out[k] = i
";

const GUARDED_DEFAULT_FIRST: &str = "        match i
            _ if i == 0: out[i] = 7
            _: out[i] = 1
";

const TIER: &str = "fn tier(drones int) int
    match drones
        _ if drones < 100: 1
        _ if drones < 1000: 2
        _: 3";

const TIER_CALL: &str = "        out[i] = tier(i * 400)
";

const GUARDS_ONLY: &str = "        let drones = i * 400
        match drones
            _ if drones < 100: out[i] = 1
            _ if drones < 1000: out[i] = 2
            _: out[i] = 3
";

const TWO_LITERALS: &str = "        match i
            1: out[i] = 10
            2: out[i] = 20
            _: out[i] = 30
";

const ALTERNATIVES: &str = "        match i
            1 | 2: out[i] = 10
            _: out[i] = 30
";

const GUARDED_LITERAL_FIRST: &str = "        var v = 0
        match i % 4
            1 if i > 4: v = 7
            3: v = 3
            _: v = i
        out[i] = v
";

const GUARDED_LITERAL_SECOND: &str = "        var v = 0
        match i % 4
            3: v = 3
            1 if i > 4: v = 7
            _: v = i
        out[i] = v
";

const FLAG: &str = "fn flag(b bool) int
    match b
        true: 10
        false: 30";

const FLAG_CALL: &str = "        out[i] = flag(i < 2)
";

#[test]
fn a_match_of_three_arms_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, THREE_ARMS));
}

/// The three arms are one chain: the second literal is tested only where
/// the first does not hold, and the `_` arm takes what both leave.
#[test]
fn a_match_of_three_arms_is_one_if_chain() {
    let wgsl = compile_to_wgsl(&host_and_kernel("", 4, THREE_ARMS));
    let chain: Vec<&str> = wgsl
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("if (") || line.starts_with("} else"))
        .skip_while(|line| !line.ends_with(" == 0) {"))
        .take(3)
        .collect();
    assert!(
        matches!(
            chain.as_slice(),
            [first, second, "} else {"]
                if first.starts_with("if (_")
                    && second.starts_with("} else if (_") && second.ends_with(" == 1) {")
        ),
        "{chain:?}\n{wgsl}"
    );
}

#[test]
fn a_match_on_a_constant_beside_a_default_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, LITERAL_ON_A_CONSTANT));
}

#[test]
fn a_guarded_default_first_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, GUARDED_DEFAULT_FIRST));
}

#[test]
fn guards_only_in_a_function_a_kernel_calls_lower() {
    assert_lowers_on_every_target(&host_and_kernel(TIER, 4, TIER_CALL));
}

#[test]
fn guards_only_in_the_kernel_body_lower() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, GUARDS_ONLY));
}

#[test]
fn two_literal_arms_lower() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, TWO_LITERALS));
}

#[test]
fn an_arm_of_two_literals_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", 4, ALTERNATIVES));
}

/// `1 | 2` is one arm: its two literals are one condition, so the arm's
/// code is emitted once.
#[test]
fn an_arm_of_two_literals_is_one_condition() {
    let wgsl = compile_to_wgsl(&host_and_kernel("", 4, ALTERNATIVES));
    let tests: Vec<&str> = wgsl
        .lines()
        .map(str::trim)
        .filter(|line| line.contains(" == 1") || line.contains(" == 2"))
        .collect();
    assert!(
        matches!(
            tests.as_slice(),
            [only] if only.starts_with("if ((_") && only.contains(" == 1) || (_")
                && only.ends_with(" == 2)) {")
        ),
        "{tests:?}\n{wgsl}"
    );
}

#[test]
fn a_guarded_literal_before_a_literal_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", LENGTH, GUARDED_LITERAL_FIRST));
}

#[test]
fn a_guarded_literal_after_a_literal_lowers() {
    assert_lowers_on_every_target(&host_and_kernel("", LENGTH, GUARDED_LITERAL_SECOND));
}

#[test]
fn a_match_on_a_bool_with_a_true_and_a_false_arm_lowers() {
    assert_lowers_on_every_target(&host_and_kernel(FLAG, 4, FLAG_CALL));
}

/// The `false` arm takes every value the `true` arm leaves, so the chain
/// ends in a plain `else` rather than a test and an unreachable default.
#[test]
fn a_match_on_a_bool_with_both_arms_is_an_if_and_an_else() {
    let wgsl = compile_to_wgsl(&host_and_kernel(FLAG, 4, FLAG_CALL));
    let function: Vec<&str> = wgsl
        .lines()
        .skip_while(|line| !line.starts_with("fn flag("))
        .take_while(|line| *line != "}")
        .map(str::trim)
        .collect();
    let conditions: Vec<&str> = function
        .iter()
        .copied()
        .filter(|line| line.starts_with("if (") || line.starts_with("} else"))
        .collect();
    assert!(
        matches!(conditions.as_slice(), [test, "} else {"] if test.starts_with("if (bool(_")),
        "{conditions:?}\n{wgsl}"
    );
    assert!(
        !function.contains(&"// unreachable"),
        "{function:?}\n{wgsl}"
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_each_of_three_arms_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, THREE_ARMS),
        &twice("1 2 3 3 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_matches_a_constant_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, LITERAL_ON_A_CONSTANT),
        &twice("0 0 1 2 3 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_guarded_default_first_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, GUARDED_DEFAULT_FIRST),
        &twice("7 1 1 1 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_calls_a_function_of_guards_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel(TIER, 4, TIER_CALL),
        &twice("1 2 2 3 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_guards_only_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, GUARDS_ONLY),
        &twice("1 2 2 3 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_two_literal_arms_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, TWO_LITERALS),
        &twice("30 10 20 30 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_an_arm_of_two_literals_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", 4, ALTERNATIVES),
        &twice("30 10 10 30 0 0 0 0"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_guarded_literal_before_a_literal_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", LENGTH, GUARDED_LITERAL_FIRST),
        &twice("0 1 2 3 4 7 6 3"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_guarded_literal_after_a_literal_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel("", LENGTH, GUARDED_LITERAL_SECOND),
        &twice("0 1 2 3 4 7 6 3"),
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_matches_a_bool_on_true_and_false_as_the_host_does() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel(FLAG, 4, FLAG_CALL),
        &twice("10 10 30 30 0 0 0 0"),
    );
}
