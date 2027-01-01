// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A guard leaves an access to the threads that pass it. Inside `if i == 0`
//! only thread 0 writes, so `out[0] = 7` races nobody; a guard pins every
//! coordinate it compares by equality with a value every thread shares,
//! `and` joining the comparisons. `or`, `!=` and ordering comparisons pin
//! nothing, nor does the `else` branch or what follows the `if`. A write
//! one thread makes is still compared with the kernel's other accesses, and
//! a `gpu fn`'s guard is read at each launch: `kernel.global_idx.x == 0`
//! leaves one thread where the launch is one wide in y and z, while
//! `kernel.warp.lane_id == 0` holds once in every warp.

use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

pub(super) const RACE_CODE: &str = "MER_TAR_005";

/// A `forall` pass over `out`, sixteen elements, ranging `ranges` with
/// `body`.
pub(super) fn pass(ranges: &str, body: &str) -> String {
    format!(
        "
use system.gpu

fn main()
    gpu var out = Array<int, 16>()
    gpu forall {ranges}
{body}"
    )
}

/// The refusal of `program` at the line holding `marker`: its message and
/// its help.
pub(super) fn refusal(program: &str, marker: &str) -> (String, String) {
    let refusal = assert_refused_at(program, RACE_CODE, marker);
    (refusal.message, refusal.help.unwrap_or_default())
}

/// The program the guard was first refused in: four threads, one writing.
const ONE_THREAD_WRITES: &str = "
use system.gpu

fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        if i == 0
            out[0] = 7
    let host = out
    println(f\"{host[0]} {host[1]}\")
";

#[test]
fn a_write_only_the_guarded_thread_makes_is_accepted() {
    assert_gpu_wgsl_valid(ONE_THREAD_WRITES);
}

#[cfg_attr(not(feature = "gpu_hardware"), ignore)]
#[test]
fn a_write_only_the_guarded_thread_makes_stores_its_value() {
    use crate::integration::utils::assert_runs_with_output;
    assert_runs_with_output(ONE_THREAD_WRITES, "7 0");
}

#[test]
fn a_guard_pinning_both_coordinates_of_a_two_dimensional_pass_is_accepted() {
    let body = "        if x == 0 and y == 0\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("x, y in 0..4, 0..2", body));
}

#[test]
fn a_guard_pinning_one_coordinate_leaves_a_column_writing_one_element() {
    let body = "        if x == 0\n            out[0] = 7\n";
    let (message, help) = refusal(&pass("x, y in 0..4, 0..2", body), "out[0] = 7");
    assert!(
        message.contains("threads (x = 0, y = 1) and (x = 0, y = 0) both write element 0"),
        "{message}"
    );
    assert!(
        help.contains("the guard 'x == 0' leaves every value of 'y' to make the write"),
        "{help}"
    );
    assert!(help.contains("'x == 0 and y == 0'"), "{help}");
}

#[test]
fn a_guard_pinning_one_coordinate_accepts_a_write_indexed_by_the_other() {
    let body = "        if x == 0\n            out[y] = 7\n";
    assert_gpu_wgsl_valid(&pass("x, y in 0..4, 0..2", body));
}

#[test]
fn a_guarded_write_another_thread_writes_too_is_refused() {
    let body = "        if i == 0\n            out[5] = 1\n        out[i] = 2\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[i] = 2");
    assert_eq!(
        message,
        "concurrent access to gpu buffer 'out': the write 'out[5]' and the write 'out[i]' may \
         reach one element from two threads: thread (i = 0) writes element 5 through \
         'out[5]', and thread (i = 5) writes it through 'out[i]'"
    );
}

#[test]
fn a_guarded_write_past_every_other_threads_element_is_accepted() {
    let body = "        if i == 0\n            out[5] = 1\n        out[i] = 2\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn a_guarded_write_to_the_guarded_threads_own_element_is_accepted_over_a_run_time_range() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..n
        if i == 0
            out[0] = 1
        out[i] = 2

fn main()
    run(8)
",
    );
}

#[test]
fn a_guarded_read_of_an_element_another_thread_writes_is_refused() {
    let body = "        if i == 0\n            out[0] = out[1]\n        out[i] = 2\n";
    let (message, _) = refusal(&pass("i in 0..4", body), "out[0] = out[1]");
    assert!(
        message.contains(
            "thread (i = 1) writes element 1 through 'out[i]', and thread (i = 0) reads it \
             through 'out[1]'"
        ),
        "{message}"
    );
}

#[test]
fn two_guards_leaving_two_threads_one_element_are_refused() {
    let body =
        "        if i == 0\n            out[0] = 1\n        if i == 1\n            out[0] = 2\n";
    let (message, _) = refusal(&pass("i in 0..4", body), "out[0] = 2");
    assert!(
        message.contains(
            "thread (i = 0) writes element 0 through 'out[0]', and thread (i = 1) writes it \
             through 'out[0]'"
        ),
        "{message}"
    );
}

#[test]
fn two_guards_on_run_time_values_are_not_proven_apart() {
    assert_refused_at(
        "
use system.gpu

fn run(a int, b int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..8
        if i == a
            out[0] = 1
        if i == b
            out[0] = 2

fn main()
    run(0, 1)
",
        RACE_CODE,
        "out[0] = 2",
    );
}

#[test]
fn the_else_branch_of_a_guard_is_not_pinned() {
    let body = "        if i == 0\n            out[i] = 1\n        else\n            out[0] = 2\n";
    refusal(&pass("i in 0..8", body), "out[0] = 2");
}

#[test]
fn a_write_after_the_guard_is_not_pinned() {
    let body = "        if i == 0\n            out[i] = 1\n        out[0] = 2\n";
    refusal(&pass("i in 0..8", body), "out[0] = 2");
}

#[test]
fn a_local_the_guard_compared_and_the_branch_reassigns_is_read_at_its_new_value() {
    let body =
        "        var j = i\n        if j == 0\n            j = 3\n            out[j] = 7\n        out[i] = 1\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[i] = 1");
    assert!(
        message.contains(
            "thread (i = 0) writes element 3 through 'out[j]', and thread (i = 3) writes it \
             through 'out[i]'"
        ),
        "{message}"
    );
}

#[test]
fn the_body_of_an_unless_is_not_pinned() {
    let body = "        unless i == 0\n            out[0] = 7\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn the_else_branch_of_an_unless_is_pinned() {
    let body =
        "        unless i == 0\n            out[i] = 1\n        else\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn a_guard_compared_through_a_local_pins_the_coordinate() {
    let body = "        let j = i + 1\n        if j == 1\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn an_or_a_not_equal_and_an_ordering_guard_pin_nothing() {
    for guard in ["i == 0 or i == 1", "i != 0", "i < 1"] {
        let body = format!("        if {guard}\n            out[0] = 7\n");
        refusal(&pass("i in 0..8", &body), "out[0] = 7");
    }
}

#[test]
fn a_guard_on_a_nested_loops_variable_pins_nothing() {
    let body = "        for k in 0..2\n            if k == 0\n                out[0] = 7\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn the_value_of_a_postfix_conditional_guards_nothing_it_writes() {
    let body = "        out[i] = 1 if i == 0 else 2\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn a_guarded_conditional_value_is_pinned() {
    let body = "        let v = if i == 0\n            out[0] = 5\n            1\n        else\n            2\n        out[i + 8] = v\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn a_loop_only_the_guarded_thread_runs_is_accepted() {
    let body = "        if i == 0\n            for k in 0..4\n                out[k] = 0\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn a_loop_a_column_of_threads_runs_is_refused() {
    let body = "        if x == 0\n            for k in 0..4\n                out[k] = 0\n";
    let (message, help) = refusal(&pass("x, y in 0..4, 0..2", body), "out[k] = 0");
    assert!(message.contains("is not an affine form"), "{message}");
    assert!(
        help.contains("the guard 'x == 0' leaves more than one thread to make the write"),
        "{help}"
    );
}

#[test]
fn a_loop_the_guarded_thread_runs_beside_every_threads_write_is_refused() {
    let body =
        "        if i == 0\n            for k in 0..4\n                out[k] = 0\n        out[i] = 1\n";
    refusal(&pass("i in 0..8", body), "out[i] = 1");
}

/// A `gpu fn` writing `dst[0]` under `guard`, launched over `grid` blocks
/// of `block` threads from a function whose `n` is known only at run time.
fn guarded_kernel(guard: &str, grid: &str, block: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    if {guard}
        dst[0] = 1

fn run(n int)
    gpu var out = Array<int, 256>()
    fill(out out).launch({grid}, {block})

fn main()
    run(2)
"
    )
}

#[test]
fn a_kernel_guarded_by_its_global_index_is_accepted_over_a_launch_one_wide_in_y_and_z() {
    assert_gpu_wgsl_valid(&guarded_kernel(
        "kernel.global_idx.x == 0",
        "Dim3(n, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_kernel_guarded_by_its_global_index_along_x_is_refused_over_two_rows() {
    let program = guarded_kernel(
        "kernel.global_idx.x == 0",
        "Dim3(1, 2, 1)",
        "Dim3(32, 1, 1)",
    );
    let (message, help) = refusal(&program, "fill(out out).launch");
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(
        help.contains("guard by 'kernel.global_idx.y == 0' too"),
        "{help}"
    );
}

#[test]
fn a_kernel_guarded_by_its_global_index_along_both_axes_is_accepted_over_two_rows() {
    assert_gpu_wgsl_valid(&guarded_kernel(
        "kernel.global_idx.x == 0 and kernel.global_idx.y == 0",
        "Dim3(2, 2, 1)",
        "Dim3(32, 2, 1)",
    ));
}

#[test]
fn a_kernel_guarded_by_its_lane_over_more_than_one_warp_is_refused() {
    let program = guarded_kernel(
        "kernel.warp.lane_id == 0",
        "Dim3(1, 1, 1)",
        "Dim3(64, 1, 1)",
    );
    let (message, help) = refusal(&program, "fill(out out).launch");
    assert!(
        message.contains("the index of 'dst[0]' is not provably unique per thread"),
        "{message}"
    );
    assert!(
        help.contains(
            "the guard 'kernel.warp.lane_id == 0' leaves the threads that differ in \
             'kernel.thread_idx.x' to make the write"
        ),
        "{help}"
    );
    assert!(
        help.contains("guard by 'kernel.global_idx.x == 0' too"),
        "{help}"
    );
}

#[test]
fn a_kernel_guarded_by_its_lane_and_its_global_index_is_accepted() {
    assert_gpu_wgsl_valid(&guarded_kernel(
        "kernel.warp.lane_id == 0 and kernel.global_idx.x == 0",
        "Dim3(1, 1, 1)",
        "Dim3(64, 1, 1)",
    ));
}

#[test]
fn a_kernel_guarded_by_its_thread_index_is_refused_over_two_blocks() {
    let program = guarded_kernel(
        "kernel.thread_idx.x == 0",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    );
    let (_, help) = refusal(&program, "fill(out out).launch");
    assert!(help.contains("differ in 'kernel.block_idx.x'"), "{help}");
}

/// A `gpu fn` filling `dst` in a loop under `guard`, launched over `grid`
/// blocks of `block` threads.
fn guarded_loop_kernel(guard: &str, grid: &str, block: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    if {guard}
        for k in 0..4
            dst[k] = 1

fn main()
    gpu var out = Array<int, 256>()
    fill(out out).launch({grid}, {block})
"
    )
}

#[test]
fn a_kernel_loop_only_its_first_thread_runs_is_accepted() {
    assert_gpu_wgsl_valid(&guarded_loop_kernel(
        "kernel.global_idx.x == 0",
        "Dim3(4, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_kernel_loop_the_first_thread_of_each_block_runs_is_refused_at_the_launch() {
    let program = guarded_loop_kernel(
        "kernel.thread_idx.x == 0",
        "Dim3(4, 1, 1)",
        "Dim3(32, 1, 1)",
    );
    let (message, _) = refusal(&program, "fill(out out).launch");
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(message.contains("is not an affine form"), "{message}");
}

#[test]
fn a_kernel_loop_under_a_guard_one_wide_launch_settles_is_refused_at_the_launch() {
    let program = guarded_loop_kernel("kernel.thread_idx.x == 0", "Dim3(4, 1, 1)", "Dim3(1, 1, 1)");
    refusal(&program, "fill(out out).launch");
}

#[test]
fn a_kernel_guarded_by_its_thread_index_is_accepted_over_one_block() {
    assert_gpu_wgsl_valid(&guarded_kernel(
        "kernel.thread_idx.x == 0",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}
