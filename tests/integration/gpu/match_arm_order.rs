// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `match` in a kernel runs the first arm whose pattern matches and whose
// guard holds, as on the CPU: a literal arm after a binding or a guarded arm
// is reached only by a value those arms leave, and an arm turning a value
// down passes it on to the next arm, in order, that takes it.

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

const SIZE: &str = "
fn size(piece int) int
    match piece
        n: n
        5: 50

fn size2(piece int) int
    match piece
        n if n > 3: 1
        5: 50
        _: 0
";

const SHAPES: [Shape; 6] = [
    Shape {
        name: "a literal arm after a binding and after a guarded binding, in helpers",
        functions: SIZE,
        body: "
        out[i] = size(i) * 100 + size2(i) + v",
        expected: "0 100 200 300 401 501 601 701",
    },
    Shape {
        name: "a literal arm after a guarded binding in the forall body",
        functions: "",
        body: "
        match i
            n if n > 3: v = 1
            5: v = 50
            _: v = 0
        out[i] = v",
        expected: "0 0 0 0 1 1 1 1",
    },
    Shape {
        name: "a failing guard on a binding going on to a later literal arm",
        functions: "",
        body: "
        match i
            n if n > 6: v = 1
            5: v = 50
            _: v = 0
        out[i] = v",
        expected: "0 0 0 0 0 50 0 1",
    },
    Shape {
        name: "a guarded alternative passing its value on to the arm naming it",
        functions: "",
        body: "
        match i % 4
            1 | 2 if i > 5: v = 9
            2: v = 20
            1: v = 10
            _: v = i
        out[i] = v",
        expected: "0 10 20 3 4 10 9 7",
    },
    Shape {
        name: "a bool literal arm after a guarded binding",
        functions: "",
        body: "
        match i < 4
            x if i == 5: v = 7
            true: v = 1
            false: v = 2
        out[i] = v",
        expected: "1 1 1 1 2 7 2 2",
    },
    Shape {
        name: "a literal arm between two guarded arms",
        functions: "",
        body: "
        match i
            n if n > 6: v = 1
            7: v = 70
            5: v = 50
            n if n > 2: v = 2
            3: v = 30
            _: v = 0
        out[i] = v",
        expected: "0 0 0 2 2 50 2 1",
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

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_match_takes_the_first_arm_that_matches_on_the_device() {
    require_gpu_int64();
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, "gpu "), shape.expected);
    }
}

/// The same shapes on the CPU give the answers the device is held to.
#[test]
fn a_kernel_match_takes_the_first_arm_that_matches_on_the_cpu() {
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, ""), shape.expected);
    }
}

/// Every shape compiles to WGSL the validator accepts.
#[test]
fn a_kernel_match_with_arms_in_any_order_compiles_to_valid_wgsl() {
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_gpu_wgsl_valid(&program(shape, "gpu "));
    }
}
