// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A loop that sits wholly inside one branch of an `if` in a kernel. The
// statements after the `if` run on every path, whichever branch holds the
// loop, so every thread writes its element.

use super::device::require_gpu_int64;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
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

const SHAPES: [Shape; 12] = [
    Shape {
        name: "a loop in the else branch",
        functions: "",
        body: "
        if i == 0
            v = 10
        else
            for k in 0..3: v += k
        out[i] = v + 1",
        expected: "11 4 4 4 4 4 4 4",
    },
    Shape {
        name: "a loop in an if without else",
        functions: "",
        body: "
        if i > 0
            for k in 0..3: v += k
        out[i] = v",
        expected: "0 3 3 3 3 3 3 3",
    },
    Shape {
        name: "a loop in the then branch",
        functions: "",
        body: "
        if i > 0
            for k in 0..3: v += k
        else
            v = 10
        out[i] = v",
        expected: "10 3 3 3 3 3 3 3",
    },
    Shape {
        name: "a statement after the if",
        functions: "",
        body: "
        if i == 0
            v = 10
        else
            for k in 0..3: v += k
        v = v * 2
        out[i] = v",
        expected: "20 6 6 6 6 6 6 6",
    },
    Shape {
        name: "another if after the if",
        functions: "",
        body: "
        if i == 0
            v = 10
        else
            for k in 0..3: v += k
        if v > 5
            v = v + 100
        out[i] = v",
        expected: "110 3 3 3 3 3 3 3",
    },
    Shape {
        name: "a loop in both branches",
        functions: "",
        body: "
        if i % 2 == 0
            for k in 0..3: v += k
        else
            for k in 0..2: v += 10
        out[i] = v",
        expected: "3 20 3 20 3 20 3 20",
    },
    Shape {
        name: "a while in the last branch of an else-if chain",
        functions: "",
        body: "
        if i == 0
            v = 1
        else if i == 1
            v = 2
        else
            var k = 0
            while k < i
                v += 2
                k += 1
        out[i] = v",
        expected: "1 2 4 6 8 10 12 14",
    },
    Shape {
        name: "a helper function holding the shape",
        functions: "
fn shape(i int) int
    var v = 0
    if i == 0
        v = 10
    else
        for k in 0..3: v += k
    return v + 1
",
        body: "
        out[i] = shape(i) + v",
        expected: "11 4 4 4 4 4 4 4",
    },
    Shape {
        name: "a loop around an if holding a loop",
        functions: "",
        body: "
        for j in 0..2
            if i % 2 == 0
                for k in 0..3: v += k
        out[i] = v",
        expected: "6 0 6 0 6 0 6 0",
    },
    Shape {
        name: "a short-circuit while whose body holds a loop",
        functions: "",
        body: "
        var k = 0
        while k < 2 and i > 0
            for m in 0..3: v += 1
            k += 1
        out[i] = v",
        expected: "0 6 6 6 6 6 6 6",
    },
    Shape {
        name: "a break in one branch and a loop in the other",
        functions: "",
        body: "
        for k in 0..5
            if k == i
                break
            else
                for m in 0..2: v += 1
        out[i] = v",
        expected: "0 2 4 6 8 10 10 10",
    },
    Shape {
        name: "a helper returning from an if nested in the then branch",
        functions: "
fn pick(i int) int
    var v = 0
    if i > 0
        if i == 1
            return 50
        v = 2
    return v + 1
",
        body: "
        out[i] = pick(i) + v",
        expected: "1 50 3 3 3 3 3 3",
    },
];

/// The program running `shape` over eight threads into `out`, declared with
/// `residency` (`gpu ` or nothing), and printing every element. `out` starts
/// at -1, so an element no thread wrote shows.
fn program(shape: &Shape, residency: &str) -> String {
    format!(
        "
use system.io
use system.collections.array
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

/// Every shape writes every element on the device, the CPU's answer.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn every_thread_runs_the_statements_after_an_if_holding_a_loop_on_the_device() {
    require_gpu_int64();
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, "gpu "), shape.expected);
    }
}

/// The same shapes on the CPU give the answers the device is held to.
#[test]
fn every_thread_runs_the_statements_after_an_if_holding_a_loop_on_the_cpu() {
    for shape in &SHAPES {
        eprintln!("shape: {}", shape.name);
        assert_runs_with_output(&program(shape, ""), shape.expected);
    }
}

/// The lines of `wgsl` that store into `out`, each with its nesting depth.
fn stores_into_out(wgsl: &str) -> Vec<(usize, &str)> {
    wgsl.lines()
        .filter(|line| line.trim_start().starts_with("out["))
        .map(|line| ((line.len() - line.trim_start().len()) / 4, line.trim()))
        .collect()
}

/// The kernel stores into `out` once, at the depth of the `forall` body
/// inside its bounds guard, never inside the branch that holds no loop.
#[test]
fn the_store_after_an_if_holding_a_loop_is_emitted_once_after_the_if() {
    for shape in &SHAPES {
        let source = program(shape, "gpu ");
        let wgsl = compile_to_wgsl(&source);
        let stores = stores_into_out(&wgsl);
        assert!(
            stores.len() == 1 && stores[0].0 == 2,
            "{}: expected one store into `out` at the forall body's depth, got {stores:?} in:\n{wgsl}",
            shape.name
        );
        assert_gpu_wgsl_valid(&source);
    }
}

/// A helper holding the shape returns its value once, at the end of its body,
/// rather than from inside the branch without the loop.
#[test]
fn a_helper_with_a_loop_in_one_branch_returns_after_the_if() {
    let shape = SHAPES
        .iter()
        .find(|shape| !shape.functions.is_empty())
        .expect("a shape with a helper function");
    let wgsl = compile_to_wgsl(&program(shape, "gpu "));
    let returns: Vec<usize> = wgsl
        .lines()
        .filter(|line| line.trim_start().starts_with("return _0;"))
        .map(|line| (line.len() - line.trim_start().len()) / 4)
        .collect();
    assert_eq!(
        returns,
        vec![1],
        "expected one `return _0;` at the helper body's depth in:\n{wgsl}"
    );
}

/// An `if` nested in the `then` branch whose own `then` returns: the branch
/// that falls through stops at the end of the outer `if`, so the store after
/// it is emitted once, outside both, and runs for the threads that skip the
/// outer `if` too.
#[test]
fn the_store_after_an_if_whose_nested_if_returns_is_emitted_once_after_the_if() {
    let source = "
use system.collections.array

fn main()
    gpu var out = [-1, -1, -1, -1, -1, -1, -1, -1]
    forall i in 0..8
        var v = 0
        if i > 0
            if i == 1
                return
            v = 2
        out[i] = v + 1
";
    let wgsl = compile_to_wgsl(source);
    let stores = stores_into_out(&wgsl);
    assert!(
        stores.len() == 1 && stores[0].0 == 2,
        "expected one store into `out` at the forall body's depth, got {stores:?} in:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(source);
}
