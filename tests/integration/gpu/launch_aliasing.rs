// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A launch never hands a kernel one buffer at a written and at a read
//! position, and a source program never asks it to: each spelling that would
//! is refused where the program is checked, under the code of the rule it
//! breaks, with a repair. One buffer read at two positions is accepted and
//! runs.
//!
//! The MIR verifier's launch-aliasing rule stays as the backstop behind
//! these refusals (`tests/mir/verify/launch_aliasing.rs`).

use super::device::assert_gpu_runs_with_output;
use crate::utils::miri_check;

/// Checks `source` and asserts it is refused under `code`, never as an
/// internal error, with every fragment of `expected` in what was printed.
fn assert_refused(source: &str, code: &str, expected: &[&str]) {
    let result = miri_check(source);
    let output = result.output();
    assert!(!result.success, "the program must be refused:\n{output}");
    assert!(
        output.contains(&format!("[{code}]")),
        "expected the refusal under {code}:\n{output}"
    );
    assert!(
        !output.contains("MER_CG_008") && !output.contains("Please report this"),
        "a refusal of the program must not read as an internal error:\n{output}"
    );
    for fragment in expected {
        assert!(
            output.contains(fragment),
            "expected `{fragment}` in:\n{output}"
        );
    }
}

#[test]
fn a_specialised_call_writing_and_reading_one_gpu_buffer_is_refused() {
    assert_refused(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..a.length()
        a[i] = b[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    f(out g, g)
",
        "MER_TYP_066",
        &[
            "'out' parameter 'a' is handed 'g', and the call also lends 'g', the same place: \
             a call may not lend a value containing a place it writes",
            "pass 'out g' once, and read what the other argument needs from it before the call",
        ],
    );
}

#[test]
fn a_gpu_fn_launch_writing_and_reading_one_buffer_is_refused() {
    assert_refused(
        "
use system.collections.array

gpu fn k(a Array<f32,4>, c out Array<f32,4>)
    let i = kernel.thread_idx.x
    c[i] = a[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    k(g, out g).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
        "MER_TYP_066",
        &[
            "'out' parameter 'c' is handed 'g', and the call also lends 'g', the same place: \
             a call may not lend a value containing a place it writes",
            "pass 'out g' once, and read what the other argument needs from it before the call",
        ],
    );
}

#[test]
fn a_gpu_fn_launch_writing_one_buffer_at_two_out_parameters_is_refused() {
    assert_refused(
        "
use system.collections.array

gpu fn k(a out Array<f32,4>, c out Array<f32,4>)
    let i = kernel.thread_idx.x
    c[i] = a[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    k(out g, out g).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
        "MER_TYP_066",
        &[
            "same variable passed twice as 'out': 'g' appears more than once",
            "pass a different 'var' to each 'out' parameter",
        ],
    );
}

#[test]
fn a_second_gpu_name_for_a_buffer_moves_it_so_the_first_cannot_be_passed_beside_it() {
    assert_refused(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..a.length()
        a[i] = b[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    gpu let h = g
    f(out g, h)
",
        "MER_OWN_003",
        &["'g' was consumed by 'move to gpu binding 'h'' and cannot be used again"],
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_specialised_call_over_two_gpu_buffers_runs() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>)
    forall i in 0..a.length()
        a[i] = b[(i + 1) % 4] * 2.0

fn main()
    gpu var g = [1.0, 2.0, 3.0, 4.0]
    gpu let h = [10.0, 20.0, 30.0, 40.0]
    f(out g, h)
    let host = g
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "40.0 60.0 80.0 20.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_specialised_call_reading_one_gpu_buffer_twice_runs() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

fn f(a out Array<f32,4>, b Array<f32,4>, c Array<f32,4>)
    forall i in 0..a.length()
        a[i] = b[i] + c[(i + 1) % 4]

fn main()
    gpu let g = [1.0, 2.0, 3.0, 4.0]
    gpu var h = Array<f32,4>()
    f(out h, g, g)
    let host = h
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "3.0 5.0 7.0 5.0",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_gpu_fn_launch_reading_one_buffer_twice_runs() {
    assert_gpu_runs_with_output(
        "
use system.collections.array

gpu fn k(a Array<f32,4>, b Array<f32,4>, c out Array<f32,4>)
    let i = kernel.thread_idx.x
    c[i] = a[i] + b[(i + 1) % 4]

fn main()
    gpu let g = [1.0, 2.0, 3.0, 4.0]
    gpu var h = Array<f32,4>()
    k(g, g, out h).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = h
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
",
        "3.0 5.0 7.0 5.0",
    );
}
