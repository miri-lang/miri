// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! No element one thread of a kernel writes may be read or written by
//! another thread of the same launch. Every write is compared with itself
//! and with every other access to its buffer over the launch's ranges: the
//! coordinates must spell each element once (each stride clears the
//! elements the coordinates below it span), and two accesses must not reach
//! one element from two threads. A refusal names both accesses and, where
//! the numbers are known, two threads that meet. Every repair it offers
//! compiles: an atomic element, `.reduce`, a second buffer, and the range's
//! own bound as the stride.

use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{
    assert_builds, assert_compiler_error, assert_refused_at, assert_type_checks,
};
use crate::utils::miri_check_json;
use miri::diagnostics::json::JsonDiagnostic;

const RACE_CODE: &str = "MER_TAR_005";

/// A `forall` pass over `out`, eight elements, ranging `ranges` with `body`.
fn pass(ranges: &str, body: &str) -> String {
    format!(
        "
use system.gpu

fn main()
    gpu var out = Array<int, 16>()
    gpu forall {ranges}
{body}"
    )
}

/// Every race refusal of `program`, in the order they are reported.
fn race_refusals(program: &str) -> Vec<JsonDiagnostic> {
    (miri_check_json(program).diagnostics.into_iter())
        .filter(|diagnostic| diagnostic.code.as_deref() == Some(RACE_CODE))
        .collect()
}

/// The race refusals of `program` whose message contains `text`.
fn refusals_saying(program: &str, text: &str) -> Vec<JsonDiagnostic> {
    (race_refusals(program).into_iter())
        .filter(|diagnostic| diagnostic.message.contains(text))
        .collect()
}

/// A function whose `forall` ranges `x` over `0..w` and `y` over `0..2`,
/// with `w` and `width` known only at run time.
fn run_time_pass(index: &str) -> String {
    format!(
        "
use system.gpu

fn fill(w int, width int)
    gpu var out = Array<int, 64>()
    gpu forall x, y in 0..w, 0..2
        out[{index}] = 1

fn main()
    fill(4, 4)
"
    )
}

#[test]
fn a_write_beside_a_write_one_element_on_is_refused() {
    let program = pass("i in 0..4", "        out[i] = 1\n        out[i + 1] = 2\n");
    let refusal = assert_refused_at(&program, RACE_CODE, "out[i + 1] = 2");
    assert_eq!(
        refusal.message,
        "concurrent access to gpu buffer 'out': the write 'out[i]' and the write 'out[i + 1]' \
         may reach one element from two threads: thread (i = 1) writes element 1 through \
         'out[i]', and thread (i = 0) writes it through 'out[i + 1]'"
    );
}

#[test]
fn a_read_of_the_next_element_beside_the_write_is_refused() {
    let program = pass("i in 0..4", "        out[i] = out[i + 1] + 1\n");
    let refusal = assert_refused_at(&program, RACE_CODE, "out[i] = out[i + 1]");
    assert_eq!(
        refusal.message,
        "concurrent access to gpu buffer 'out': the write 'out[i]' and the read 'out[i + 1]' \
         may reach one element from two threads: thread (i = 1) writes element 1 through \
         'out[i]', and thread (i = 0) reads it through 'out[i + 1]'"
    );
    let help = refusal.help.unwrap_or_default();
    assert!(
        help.contains("second `gpu var` buffer") && help.contains("`swap(out out, out next)`"),
        "{help}"
    );
}

/// The repair the refusal names: the new values go to a second buffer, and the
/// two are exchanged once the pass has run.
#[test]
fn the_same_pass_over_two_buffers_and_a_swap_is_accepted() {
    assert_builds(
        "use system.memory

fn main()
    gpu var out = [0, 0, 0, 0, 0]
    gpu var next = [0, 0, 0, 0, 0]
    gpu forall i in 0..4
        next[i] = out[i + 1] + 1
    swap(out out, out next)
    let host = out
    println(f\"{host[0]}\")
",
    );
}

#[test]
fn a_write_that_leaves_out_a_coordinate_names_two_threads() {
    let program = pass("x, y in 0..4, 0..2", "        out[x] = y\n");
    let refusal = assert_refused_at(&program, RACE_CODE, "out[x] = y");
    assert!(
        (refusal.message).ends_with(
            "the index of 'out[x]' is not provably unique per thread: threads (x = 0, y = 1) \
             and (x = 0, y = 0) both write element 0"
        ),
        "{}",
        refusal.message
    );
}

#[test]
fn a_stride_short_of_the_extent_below_it_names_two_threads() {
    let program = pass("x, y in 0..4, 0..2", "        out[y * 2 + x] = 1\n");
    let refusal = assert_refused_at(&program, RACE_CODE, "out[y * 2 + x]");
    assert!(
        (refusal.message)
            .ends_with("threads (x = 2, y = 0) and (x = 0, y = 1) both write element 2"),
        "{}",
        refusal.message
    );
}

#[test]
fn a_stride_of_zero_is_refused() {
    let program = "
use system.gpu

fn main()
    let w = 0
    gpu var out = Array<int, 8>()
    gpu forall x, y in 0..1, 0..4
        out[y * w + x] = 1
";
    let refusal = assert_refused_at(program, RACE_CODE, "out[y * w + x]");
    assert!(
        (refusal.message).ends_with("both write element 0"),
        "{}",
        refusal.message
    );
}

#[test]
fn coordinates_summed_without_a_stride_are_refused() {
    let program = pass("x, y in 0..4, 0..2", "        out[x + y] = 1\n");
    let refusal = assert_refused_at(&program, RACE_CODE, "out[x + y]");
    assert!(
        (refusal.message)
            .ends_with("threads (x = 1, y = 0) and (x = 0, y = 1) both write element 1"),
        "{}",
        refusal.message
    );
}

#[test]
fn a_stride_unrelated_to_the_range_is_refused_with_the_range_bound() {
    let refusal = assert_refused_at(&run_time_pass("y * width + x"), RACE_CODE, "out[y * width");
    assert!(
        (refusal.message).ends_with(
            "the stride of 'y' is 'width', which is not proven to clear the 'w' elements the \
             coordinates below it span"
        ),
        "{}",
        refusal.message
    );
    let help = refusal.help.unwrap_or_default();
    assert!(help.contains("a stride of at least 'w'"), "{help}");
}

#[test]
fn a_kernel_write_beside_one_a_launch_step_on_is_refused() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 8>)
    dst[kernel.global_idx.x] = 1
    dst[kernel.global_idx.x + 1] = 2

fn main()
    gpu var out = Array<int, 8>()
    fill(out out).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
",
        "the write 'dst[kernel.global_idx.x]' and the write 'dst[kernel.global_idx.x + 1]' may \
         reach one element from two threads",
    );
}

#[test]
fn a_thread_reading_its_own_element_is_accepted() {
    assert_gpu_wgsl_valid(&pass("i in 0..4", "        out[i] = out[i] + 1\n"));
}

#[test]
fn a_thread_writing_its_own_run_of_elements_is_accepted() {
    assert_gpu_wgsl_valid(&pass(
        "i in 0..4",
        "        out[4 * i] = 0\n        out[4 * i + 1] = 1\n        out[4 * i + 2] = 2\n        \
         out[4 * i + 3] = 3\n",
    ));
}

#[test]
fn a_constant_stride_equal_to_the_extent_below_is_accepted() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

const W = 4

fn main()
    gpu var out = Array<int, 8>()
    gpu forall x, y in 0..W, 0..2
        out[y * W + x] = 1
",
    );
}

#[test]
fn a_literal_stride_equal_to_a_let_bound_is_accepted() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn main()
    let w = 4
    gpu var out = Array<int, 8>()
    gpu forall x, y in 0..w, 0..2
        out[y * 4 + x] = 1
",
    );
}

#[test]
fn a_run_time_stride_that_is_the_range_bound_is_accepted() {
    assert_type_checks(&run_time_pass("y * w + x"));
}

#[test]
fn the_range_bound_repair_compiles() {
    assert_gpu_wgsl_valid(&run_time_pass("y * w + x"));
}

#[test]
fn the_second_buffer_repair_compiles() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn main()
    gpu let src = Array<int, 8>()
    gpu var out = Array<int, 8>()
    gpu forall i in 0..4
        out[i] = src[i + 1] + 1
",
    );
}

#[test]
fn the_atomic_element_repair_compiles() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.atomic

fn main()
    gpu var hist = Array<Atomic<i32>, 4>()
    gpu forall x, y in 0..4, 0..2
        atomic_add(hist, x, 1 as i32)
",
    );
}

#[test]
fn the_reduce_repair_compiles() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn main()
    gpu var data = [1, 2, 3, 4]
    gpu let total = data.reduce(0, fn(a int, b int) int: a + b)
    let host = total
    println(f'{host}')
",
    );
}

/// A launch of one thread has no second thread to meet, whatever its indexes.
#[test]
fn a_single_thread_pass_may_index_by_a_loop_counter() {
    assert_gpu_wgsl_valid(&pass(
        "t in 0..1",
        "        var o = 0\n        while o < 8\n            out[o] = out[o + 1]\n            o = o + 1\n",
    ));
}

/// A read whose index is no affine form and a loop over the same buffer
/// are two accesses the write meets, so each is refused with its own
/// reason, the loop as reading every element.
#[test]
fn a_loop_after_a_read_with_no_affine_index_is_refused_on_its_own() {
    let program = pass(
        "i in 0..4",
        "        var t = out[out[0]]\n        for y in out\n            t += y\n        out[i] = t\n",
    );
    let indexed = assert_refused_at(&program, RACE_CODE, "var t = out[out[0]]");
    assert_eq!(
        indexed.message,
        "concurrent access to gpu buffer 'out': the write 'out[i]' and the read 'out[out[0]]' \
         may reach one element from two threads: the read 'out[out[0]]' takes an index that \
         is not an affine form of the thread coordinates, so it cannot be kept apart from the \
         write"
    );
    let looped = refusals_saying(&program, "the loop over 'out'");
    let loop_line = program
        .lines()
        .position(|line| line.contains("for y in out"));
    assert_eq!(looped.len(), 1, "{looped:#?}");
    assert_eq!(looped[0].line, loop_line.map(|index| index + 1));
    assert_eq!(
        looped[0].message,
        "concurrent access to gpu buffer 'out': the write 'out[i]' and the read 'out' may \
         reach one element from two threads: the loop over 'out' reads every element, while \
         this pass writes 'out[i]'"
    );
}

/// A read refused beside the write it meets does not end the comparison
/// of that write: each later access it meets is refused too.
#[test]
fn each_read_before_the_write_it_meets_is_refused() {
    let program = pass(
        "i in 0..4",
        "        let t = out[0] + out[1]\n        out[i] = t\n",
    );
    for place in ["'out[0]'", "'out[1]'"] {
        let refused = refusals_saying(&program, &format!("and the read {place}"));
        assert_eq!(refused.len(), 1, "{place}: {:#?}", race_refusals(&program));
    }
}

/// Two loops over the buffer a pass writes read it the same way, so they
/// are refused once, at the first.
#[test]
fn two_loops_over_the_written_buffer_are_refused_once() {
    let program = pass(
        "i in 0..4",
        "        var t = 0\n        for y in out\n            t += y\n        for z in out\n            t += z\n        out[i] = t\n",
    );
    assert_refused_at(&program, RACE_CODE, "for y in out");
    let refusals = race_refusals(&program);
    assert_eq!(refusals.len(), 1, "{refusals:#?}");
}

/// The same read twice is one access the write meets, refused once.
#[test]
fn a_read_repeated_beside_the_write_is_refused_once() {
    let program = pass(
        "i in 0..4",
        "        let t = out[out[0]] + out[out[0]]\n        out[i] = t\n",
    );
    let refused = refusals_saying(&program, "and the read 'out[out[0]]'");
    assert_eq!(refused.len(), 1, "{:#?}", race_refusals(&program));
}
