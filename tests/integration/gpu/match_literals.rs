// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `match` with one literal arm in a kernel. Its switch has a single target,
// the arm's literal; the kernel takes that arm when the matched value equals
// the literal. Only a `bool` is tested as itself: a number is compared with
// the literal, so a match on `1` does not take the arm for every non-zero
// value.

use super::device::require_gpu_int64;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::*;

/// A program that prints `pick(n)` for `n` in `0..6` on the host, then the
/// same six values computed by a kernel; `pick` is the function `helper`.
fn host_and_kernel(helper: &str) -> String {
    format!(
        "
use system.collections.array

{helper}

fn main()
    println(f\"{{pick(0)}} {{pick(1)}} {{pick(2)}} {{pick(3)}} {{pick(4)}} {{pick(5)}}\")
    gpu var out = Array<int, 6>()
    gpu forall i in 0..6
        out[i] = pick(i)
    let host = out
    println(f\"{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}} {{host[4]}} {{host[5]}}\")
"
    )
}

const ONE_ONLY: &str = "fn pick(n int) int
    match n
        1: 10
        _: 30";

const ONE_THEN_GUARD: &str = "fn pick(n int) int
    match n
        1: 10
        m if m < 4: 20
        _: 30";

const ZERO_ONLY: &str = "fn pick(n int) int
    match n
        0: 10
        _: 30";

const GUARD_THEN_THREE: &str = "fn pick(n int) int
    match n
        m if m < 2: 10
        3: 20
        _: 30";

/// The host's six values twice: the kernel must print what the host does.
fn twice(line: &str) -> String {
    format!("{line}\n{line}")
}

/// The condition of every `if` in the emitted function `function`.
fn conditions_in<'w>(wgsl: &'w str, function: &str) -> Vec<&'w str> {
    let header = format!("fn {function}(");
    wgsl.lines()
        .skip_while(|line| !line.starts_with(&header))
        .take_while(|line| *line != "}")
        .filter_map(|line| line.trim().strip_prefix("if ("))
        .filter_map(|line| line.strip_suffix(") {"))
        .collect()
}

/// The condition of every `if` and `else if` in the emitted function
/// `function`, in order.
fn chained_conditions_in<'w>(wgsl: &'w str, function: &str) -> Vec<&'w str> {
    let header = format!("fn {function}(");
    wgsl.lines()
        .skip_while(|line| !line.starts_with(&header))
        .take_while(|line| *line != "}")
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("if (")
                .or_else(|| line.strip_prefix("} else if ("))
        })
        .filter_map(|line| line.strip_suffix(") {"))
        .collect()
}

/// Whether `condition` compares a local with the literal `value`.
fn compares_with(condition: &str, value: &str) -> bool {
    condition
        .strip_suffix(&format!(" == {value}"))
        .is_some_and(|local| local.starts_with('_'))
}

/// The helper's switch on `n` against `1` is a comparison with `1`, not a
/// test of `n` as a boolean, which holds for every number but zero.
#[test]
fn a_match_on_a_number_with_one_literal_arm_compares_with_the_literal() {
    let source = host_and_kernel(ONE_ONLY);
    let wgsl = compile_to_wgsl(&source);
    let conditions = conditions_in(&wgsl, "pick");
    assert!(
        matches!(conditions.as_slice(), [only] if compares_with(only, "1")),
        "the arm is taken when n equals 1, not whenever n is not 0: {conditions:?}\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// A literal `0` as the only arm is compared with zero too.
#[test]
fn a_match_on_a_number_with_a_zero_arm_compares_with_zero() {
    let source = host_and_kernel(ZERO_ONLY);
    let wgsl = compile_to_wgsl(&source);
    let conditions = conditions_in(&wgsl, "pick");
    assert!(
        matches!(conditions.as_slice(), [only] if compares_with(only, "0")),
        "the arm is taken when n equals 0: {conditions:?}\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// A guarded name before the literal arm leaves the switch on `3` alone in
/// its block; it is compared with `3` and emitted like any other.
#[test]
fn a_literal_arm_after_a_guard_compares_with_the_literal() {
    let source = host_and_kernel(GUARD_THEN_THREE);
    let wgsl = compile_to_wgsl(&source);
    let conditions = conditions_in(&wgsl, "pick");
    assert!(
        conditions
            .iter()
            .any(|condition| compares_with(condition, "3")),
        "the arm is taken when n equals 3: {conditions:?}\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// A match on a `bool` keeps testing the value itself: `true:` takes its arm
/// when it holds, `false:` when it does not.
#[test]
fn a_match_on_a_bool_tests_the_value_itself() {
    let source = "
use system.collections.array

fn flag(b bool) int
    match b
        true: 10
        _: 30

fn unflag(c bool) int
    match c
        false: 30
        _: 10

fn main()
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = flag(i < 2) + unflag(i == 3)
";
    let wgsl = compile_to_wgsl(source);
    let flag = conditions_in(&wgsl, "flag");
    assert!(
        matches!(flag.as_slice(), [only] if only.starts_with("bool(_")),
        "a `true` arm tests b: {flag:?}\n{wgsl}"
    );
    let unflag = conditions_in(&wgsl, "unflag");
    assert!(
        matches!(unflag.as_slice(), [only] if only.starts_with("!bool(_")),
        "a `false` arm tests not c: {unflag:?}\n{wgsl}"
    );
    assert_gpu_wgsl_valid(source);
}

/// The reported program: the kernel takes the `1` arm for one value only.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_one_arm_only_for_one() {
    require_gpu_int64();
    assert_runs_with_output(&host_and_kernel(ONE_ONLY), &twice("30 10 30 30 30 30"));
}

/// A guarded name after the `1` arm takes the values the `1` arm leaves.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reaches_a_guard_after_a_one_arm() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel(ONE_THEN_GUARD),
        &twice("20 10 20 20 30 30"),
    );
}

/// The same arms written in the `forall` body rather than a helper.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_match_in_the_forall_body_takes_a_one_arm_only_for_one() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var out = Array<int, 6>()
    gpu forall i in 0..6
        match i
            1: out[i] = 10
            m if m < 4: out[i] = 20
            _: out[i] = 30
    let host = out
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]}\")
",
        "20 10 20 20 30 30",
    );
}

/// A literal `0` as the only arm.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_zero_arm_only_for_zero() {
    require_gpu_int64();
    assert_runs_with_output(&host_and_kernel(ZERO_ONLY), &twice("10 30 30 30 30 30"));
}

/// A guarded name first, then the literal `3`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_literal_arm_after_a_guard() {
    require_gpu_int64();
    assert_runs_with_output(
        &host_and_kernel(GUARD_THEN_THREE),
        &twice("10 10 30 20 30 30"),
    );
}

/// A `true:` and a `false:` arm on a real `bool`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_matches_a_bool_on_true_and_on_false() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.collections.array

fn flag(b bool) int
    match b
        true: 10
        _: 30

fn unflag(c bool) int
    match c
        false: 30
        _: 10

fn main()
    println(f\"{flag(true) + unflag(false)} {flag(false) + unflag(false)} {flag(false) + unflag(true)}\")
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        out[i] = flag(i < 2) + unflag(i == 3)
    let host = out
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "40 60 40\n40 40 60 40",
    );
}

const CONSTANT_ARMS: &str = "const CELL = 1
const TUBE = 3

fn pick(n int) int
    match n
        CELL: 10
        TUBE: 20
        _: 30";

/// An arm naming a constant in a function the kernel calls compares with the
/// constant's value, as the literal it holds would.
#[test]
fn a_constant_arm_in_a_kernel_compares_with_the_constant() {
    let source = host_and_kernel(CONSTANT_ARMS);
    let wgsl = compile_to_wgsl(&source);
    let conditions = chained_conditions_in(&wgsl, "pick");
    assert!(
        matches!(conditions.as_slice(), [cell, tube]
            if compares_with(cell, "1") && compares_with(tube, "3")),
        "the CELL arm is taken when n equals 1, the TUBE arm when it equals 3: \
         {conditions:?}\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// The same arms written in the `forall` body compile to a valid kernel.
#[test]
fn a_constant_arm_in_a_forall_body_builds_a_valid_kernel() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

const CELL = 1

fn main()
    gpu var out = Array<int, 6>()
    gpu forall i in 0..6
        match i
            CELL: out[i] = 10
            _: out[i] = 30
",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_takes_a_constant_arm_only_for_its_value() {
    require_gpu_int64();
    assert_runs_with_output(&host_and_kernel(CONSTANT_ARMS), &twice("30 10 30 20 30 30"));
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_constant_arm_in_the_forall_body_is_taken_only_for_its_value() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.collections.array

const CELL = 1

fn main()
    gpu var out = Array<int, 6>()
    gpu forall i in 0..6
        match i
            CELL: out[i] = 10
            _: out[i] = 30
    let host = out
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]}\")
",
        "30 10 30 30 30 30",
    );
}
