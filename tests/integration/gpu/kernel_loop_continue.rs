// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A `continue` inside a loop in a kernel body. Every `continue` and the end of
// the loop body reach the loop header through one latch block, which is the
// shape the WGSL structurizer lowers to a `loop { ... continuing { ... } }`.
// A `return` in the body ends the thread's body, wherever it is written.

use super::device::require_gpu_int64;
use super::utils::*;

/// A `while` whose body `continue`s past some iterations counts only the rest:
/// element `i` holds the number of odd values in `0..i`.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn while_with_continue_in_a_forall_body_skips_iterations() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0, 0, 0]
    forall i in 0..6
        var k = 0
        var odd = 0
        while k < i
            k = k + 1
            if (k - 1) % 2 == 0
                continue
            odd = odd + 1
        data[i] = odd
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]} {host[4]} {host[5]}\")
",
        "0 0 1 1 2 2",
    );
}

/// A `while` loop mixing `continue` and `break`: iterations equal to `i` are
/// skipped and the loop leaves early once the running total passes 6.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn while_with_continue_and_break_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    forall i in 0..4
        var k = 0
        var total = 0
        while k < 5
            k = k + 1
            if k == i
                continue
            total = total + k
            if total > 6
                break
        data[i] = total
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "10 9 8 7",
    );
}

/// A `for` mixing `continue` and `break`: each controls the `for`, and the
/// thread goes on after it.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn for_with_continue_and_break_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    gpu forall i in 0..4
        var total = 0
        for k in 0..9
            if k == i
                continue
            if k > 3
                break
            total = total + k
        data[i] = total + 20
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "26 25 24 23",
    );
}

/// The same loops on the CPU keep their meaning.
#[test]
fn while_and_forever_with_continue_on_the_cpu() {
    assert_runs_with_output(
        "
use system.io

fn main()
    var k = 0
    var odd = 0
    while k < 5
        k = k + 1
        if (k - 1) % 2 == 0
            continue
        odd = odd + 1
    var n = 0
    var total = 0
    forever
        n = n + 1
        if n > 5
            break
        if n == 2
            continue
        total = total + n
    println(f\"{odd} {total}\")
",
        "2 13",
    );
}

/// A `forever` loop whose body opens with its exit test: element `i` counts up
/// to `i`. The test at the top of the body is a branch inside the loop, not the
/// loop's own condition.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn forever_with_break_first_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    forall i in 0..4
        var k = 0
        forever
            if k == i: break
            k = k + 1
        data[i] = k
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "0 1 2 3",
    );
}

/// A `forever` loop mixing `continue` and `break`: values equal to `i` are
/// skipped and the loop leaves once the counter passes 4.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn forever_with_continue_and_break_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    forall i in 0..4
        var n = 0
        var total = 0
        forever
            n = n + 1
            if n > 4
                break
            if n == i
                continue
            total = total + n
        data[i] = total
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "10 9 8 7",
    );
}

/// An `until` loop in a kernel body runs while its condition is false.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn until_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    forall i in 0..4
        var k = 0
        until k == i
            k = k + 1
        data[i] = k * 10
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "0 10 20 30",
    );
}

/// The same `until` and `forever` shapes on the CPU keep their meaning.
#[test]
fn until_and_forever_with_break_first_on_the_cpu() {
    assert_runs_with_output(
        "
use system.io

fn main()
    var k = 0
    until k == 3
        k = k + 1
    var n = 0
    forever
        if n == 4: break
        n = n + 1
    println(f\"{k} {n}\")
",
        "3 4",
    );
}

/// A `do … while` and a `do … until` in a kernel body run their body once
/// before the first test.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn do_while_and_do_until_in_a_forall_body() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var data = [0, 0, 0, 0]
    forall i in 0..4
        var k = 0
        do
            k = k + 1
        while k < i
        var m = 0
        do
            m = m + 1
        until m >= i
        data[i] = k * 10 + m
    let host = data
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "11 11 22 33",
    );
}

/// A `return` in a kernel body, at the position `body` spells it, ends that
/// thread's body and no other: element `i` is 1 where thread `i` returned and
/// 2 where it ran the rest of its body.
fn assert_kernel_return_ends_its_thread(body: &str, expected: &str) {
    assert_runs_with_output(
        &format!(
            "
use system.io

fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
{body}
        out[i] = 2
    let host = out
    println(f\"{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}\")
"
        ),
        expected,
    );
}

/// A `return` in a `gpu forall` body in `main` ends one thread, in a plain
/// `if`, an `else if` branch, a `match` arm and a loop of the body alike.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_return_in_a_forall_body_in_main_ends_only_its_thread() {
    require_gpu_int64();
    let shapes = [
        (
            "        if i == 2\n            out[i] = 1\n            return\n",
            "2 2 1 2",
        ),
        (
            "        if i == 0\n            out[i] = 3\n        else if i == 2\n            out[i] = 1\n            return\n",
            "2 2 1 2",
        ),
        (
            "        match i\n            1\n                out[i] = 1\n                return\n            _\n                out[i] = 3\n",
            "2 1 2 2",
        ),
        (
            "        for k in 0..3\n            if i == 3 and k == 1\n                out[i] = 1\n                return\n",
            "2 2 2 1",
        ),
    ];
    for (body, expected) in shapes {
        assert_kernel_return_ends_its_thread(body, expected);
    }
}

/// In a function returning a value, a bare `return` in a `gpu forall` body
/// ends the thread, not the function.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_return_in_a_forall_body_of_a_function_returning_a_value_ends_its_thread() {
    require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn total() int
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        if i == 1
            return
        out[i] = i + 1
    let host = out
    return host[0] + host[1] + host[2] + host[3]

fn main()
    println(f\"{total()}\")
",
        "8",
    );
}

/// A kernel body produces no value, so a `return` there carries none.
#[test]
fn a_return_with_a_value_in_a_gpu_forall_body_is_refused() {
    let source = "
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        if i == 2
            return 5
        out[i] = 2
";
    assert_only_refusal(
        "MER_TAR_005",
        source,
        "return 5",
        "'return' in a 'forall' body takes no value: it ends this index's pass, \
         and a 'forall' body produces no value",
    );
}
