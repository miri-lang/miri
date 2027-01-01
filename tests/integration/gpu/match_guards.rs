// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `match` in a kernel whose arm guard can fail. A failing guard goes on to
// the next arm that can still match, so that arm's block is reached both from
// the switch and from the guard: the kernel runs it on both paths, as the CPU
// does, and every thread writes its element.

use super::device::require_gpu_int64;
use super::helpers::assert_gpu_wgsl_valid;
use super::utils::*;

/// One kernel body shape: the functions it calls, the statements after
/// `var v = 0` (each indented for the `forall` body) and what every thread
/// writes, which is the CPU's answer.
struct Shape {
    name: &'static str,
    functions: &'static str,
    body: &'static str,
    expected: &'static str,
}

const SHAPES: [Shape; 9] = [
    Shape {
        name: "a guard on a literal arm before the default arm",
        functions: "",
        body: "
        match i % 4
            1 if i > 4: v = 7
            _: v = i
        out[i] = v",
        expected: "0 1 2 3 4 7 6 7",
    },
    Shape {
        name: "a guarded literal arm and a guarded name before the default arm",
        functions: "",
        body: "
        match i % 4
            1 if i > 4: v = 7
            m if m == 2 and i < 4: v = 5
            _: v = i
        out[i] = v",
        expected: "0 1 5 3 4 7 6 7",
    },
    Shape {
        name: "a guard of an and on a literal arm",
        functions: "",
        body: "
        match i % 4
            1 if i > 0 and i < 4: v = 7
            _: v = i
        out[i] = v",
        expected: "0 7 2 3 4 5 6 7",
    },
    Shape {
        name: "a guard of an or, and an if of an and in the default arm",
        functions: "",
        body: "
        match i % 4
            1 if i > 4 or i == 1: v = 7
            _:
                if i > 2 and i < 6
                    v = 3
                else
                    v = 4
        out[i] = v",
        expected: "4 7 4 3 3 7 4 4",
    },
    Shape {
        name: "a guarded match nested in a guarded arm",
        functions: "",
        body: "
        match i % 2
            0 if i > 2:
                match i % 3
                    0 if i > 4: v = 40
                    _: v = 1
            _: v = 2
        out[i] = v",
        expected: "2 2 2 2 1 2 40 2",
    },
    Shape {
        name: "a guarded arm that breaks out of a loop",
        functions: "",
        body: "
        for k in 0..4
            match k
                1 if i > 3: break
                _: v += 1
        out[i] = v",
        expected: "4 4 4 4 1 1 1 1",
    },
    Shape {
        name: "a guarded arm that continues a loop",
        functions: "",
        body: "
        for k in 0..4
            match k
                1 if i > 3: continue
                _: v += 1
        out[i] = v",
        expected: "4 4 4 4 3 3 3 3",
    },
    Shape {
        name: "a guarded arm that returns early from a helper function",
        functions: "
fn pick(n int) int
    var w = 0
    match n % 4
        1 if n > 4:
            return 7
        _: w = n
    return w
",
        body: "
        out[i] = pick(i) + v",
        expected: "0 1 2 3 4 7 6 7",
    },
    Shape {
        name: "a helper function holding the guarded match",
        functions: "
fn pick(n int) int
    match n % 4
        1 if n > 4: 7
        _: n
",
        body: "
        out[i] = pick(i) + v",
        expected: "0 1 2 3 4 7 6 7",
    },
];

/// The program running `shape` over eight threads into `out`, declared with
/// `residency` (`gpu ` or nothing), and printing every element. `out` starts
/// at -1, so an element no thread wrote shows.
fn program(shape: &Shape, residency: &str) -> String {
    format!(
        "
{functions}
fn main()
    {residency}var out = [-1, -1, -1, -1, -1, -1, -1, -1]
    forall i in 0..8
        var v = 0{body}
    let host = out
    println(f\"{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}} {{host[4]}} {{host[5]}} {{host[6]}} {{host[7]}}\")
",
        functions = shape.functions,
        body = shape.body,
    )
}

/// Every shape runs the arm a failing guard goes on to, on the device as on
/// the CPU.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn every_thread_runs_the_arm_a_failing_guard_goes_on_to_on_the_device() {
    require_gpu_int64();
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, "gpu "), shape.expected);
    }
}

/// The same shapes on the CPU give the answers the device is held to.
#[test]
fn every_thread_runs_the_arm_a_failing_guard_goes_on_to_on_the_cpu() {
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, ""), shape.expected);
    }
}

/// Every shape compiles to WGSL the validator accepts.
#[test]
fn a_match_whose_guard_can_fail_compiles_to_valid_wgsl() {
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_gpu_wgsl_valid(&program(shape, "gpu "));
    }
}

/// A launched `gpu fn` whose literal arm's guard fails for all but one of the
/// threads the literal matches.
const LAUNCHED: &str = "
use system.collections.array

gpu fn fill(dst out Array<int, 8>)
    let i = kernel.thread_idx.x
    match i % 4
        1 if i > 4: dst[i] = 7
        _: dst[i] = 1

fn main()
    gpu var out = Array<int, 8>()
    fill(out out).launch(Dim3(1, 1, 1), Dim3(8, 1, 1))
    let host = out
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]} {host[6]} {host[7]}\")
";

#[test]
fn a_gpu_fn_whose_guard_can_fail_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LAUNCHED);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_gpu_fn_runs_the_default_arm_where_its_guard_fails_on_the_device() {
    require_gpu_int64();
    assert_runs_with_output(LAUNCHED, "1 1 1 1 1 7 1 1");
}
