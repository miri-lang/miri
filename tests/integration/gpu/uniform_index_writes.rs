// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A kernel write needs an index that is one per thread: one that depends on
//! a thread coordinate (a `forall` variable, `kernel.global_idx`), with a
//! coefficient that is not zero. An index that is the same for every thread
//! — a literal, a local no thread coordinate feeds, a launch dimension, or a
//! combination where the coordinate cancels out — has every thread write one
//! element, a data race, and is refused with the repair: index by the thread
//! coordinate, or use an atomic element. The check reaches a store wherever
//! the body holds it: in a `match` arm, and through a member of an element.

use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{assert_compiler_error, assert_type_checks};

const RACE: &str = "not provably unique per thread";

/// A `forall` pass over `out` with `body` as its body.
fn forall_writing(body: &str) -> String {
    format!(
        "
use system.gpu

fn main()
    gpu var out = Array<int, 8>()
    gpu forall i in 0..4
{body}"
    )
}

/// A `gpu fn` over `dst` with `body` as its body, launched once.
fn kernel_writing(body: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 8>)
{body}
fn main()
    gpu var out = Array<int, 8>()
    fill(out).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
"
    )
}

#[test]
fn a_write_at_a_literal_index_is_refused() {
    assert_compiler_error(&forall_writing("        out[0] = i\n"), RACE);
}

#[test]
fn a_write_at_a_local_no_thread_coordinate_feeds_is_refused() {
    assert_compiler_error(
        &forall_writing("        let k = 5\n        out[k] = i\n"),
        RACE,
    );
}

#[test]
fn a_write_at_a_launch_dimension_is_refused() {
    let body = "    dst[kernel.block_dim.x] = 1\n";
    assert_compiler_error(&kernel_writing(body), RACE);
}

#[test]
fn a_write_at_a_coordinate_times_zero_is_refused() {
    assert_compiler_error(&forall_writing("        out[i * 0] = i\n"), RACE);
}

#[test]
fn a_write_at_a_coordinate_that_cancels_out_is_refused() {
    assert_compiler_error(&forall_writing("        out[i - i] = i\n"), RACE);
}

#[test]
fn a_write_at_a_uniform_local_plus_one_is_refused() {
    let body = "    let k = kernel.block_dim.x\n    dst[k + 1] = 1\n";
    assert_compiler_error(&kernel_writing(body), RACE);
}

#[test]
fn a_write_in_a_match_arm_is_checked() {
    let body = "        match i\n            1: out[0] = i\n            _: out[i] = i\n";
    assert_compiler_error(
        &forall_writing(body),
        "thread (i = 1) writes element 0 through 'out[0]', and thread (i = 0) writes it through 'out[i]'",
    );
}

#[test]
fn a_write_through_a_member_of_an_element_is_checked() {
    assert_compiler_error(
        "
use system.gpu
use system.gpu.vector

fn main()
    gpu var dst = [Vec2<i32>(0, 0), Vec2<i32>(0, 0)]
    gpu forall i in 0..2
        dst[0].x = i as i32
",
        RACE,
    );
}

#[test]
fn a_write_at_the_thread_coordinate_is_accepted() {
    assert_gpu_wgsl_valid(&kernel_writing(
        "    let i = kernel.global_idx.x\n    dst[i] = i\n",
    ));
}

#[test]
fn a_write_at_the_thread_coordinate_plus_one_is_accepted() {
    assert_gpu_wgsl_valid(&forall_writing("        out[i + 1] = i\n"));
}

#[test]
fn a_write_at_a_literal_stride_of_the_thread_coordinate_is_accepted() {
    assert_gpu_wgsl_valid(&forall_writing("        out[2 * i] = i\n"));
}

#[test]
fn a_write_at_a_uniform_offset_from_the_thread_coordinate_is_accepted() {
    let body = "    let base = kernel.block_dim.x\n    dst[base + kernel.global_idx.x] = 1\n";
    assert_gpu_wgsl_valid(&kernel_writing(body));
}

#[test]
fn a_write_through_a_member_of_the_thread_coordinates_element_is_accepted() {
    assert_gpu_wgsl_valid(
        "
use system.gpu
use system.gpu.vector

fn main()
    gpu var dst = [Vec2<i32>(0, 0), Vec2<i32>(0, 0)]
    gpu forall i in 0..2
        dst[i].x = i as i32
",
    );
}

#[test]
fn a_local_two_paths_bind_differently_is_not_one_per_thread() {
    let body = "        var k = 0\n        if i == 0\n            k = i\n        out[k] = i + 1\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_local_two_match_arms_bind_differently_is_not_one_per_thread() {
    let body = "        var k = i\n        match i\n            0: k = 0\n            _: k = i\n        out[k] = i\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_thread_dependent_branch_moving_the_offset_is_not_one_per_thread() {
    let body = "        var k = i\n        if i == 0\n            k = i + 1\n        out[k] = i\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_compound_assignment_cancelling_the_coordinate_is_refused() {
    let body = "        var k = i\n        k -= i\n        out[k] = i + 1\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_compound_assignment_scaling_by_zero_is_refused() {
    let body = "        var k = i\n        k *= 0\n        out[k] = i\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn an_index_a_later_iteration_reads_from_a_buffer_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

gpu let src = [0, 0, 0, 0]
gpu var dst = Array<int, 8>()
forall i in 0..4
    var j = i
    for k in 0..2
        dst[j] = i
        j = src[i]
",
        RACE,
    );
}

#[test]
fn an_index_a_while_loop_moves_each_iteration_is_refused() {
    let body = "        var k = i\n        var n = 0\n        while n < 2\n            out[k] = i\n            k = 0\n            n += 1\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_write_in_a_block_expression_is_checked() {
    let body = "        let v = if i == 0\n            out[1] = i\n            1\n        else\n            2\n        out[i] = v\n";
    assert_compiler_error(
        &forall_writing(body),
        "thread (i = 0) writes element 1 through 'out[1]', and thread (i = 1) writes it",
    );
}

#[test]
fn a_local_the_then_value_of_a_conditional_assigns_is_joined() {
    let body = "        var k = i\n        let v = if i == 1\n            k = 0\n            1\n        else\n            2\n        out[k] = v\n";
    assert_compiler_error(&forall_writing(body), RACE);
}

#[test]
fn a_local_every_path_binds_to_the_coordinate_is_accepted() {
    let body = "        var k = i\n        if i == 0\n            k = i\n        out[k] = i\n";
    assert_gpu_wgsl_valid(&forall_writing(body));
}

#[test]
fn a_uniform_branch_moving_the_offset_is_accepted() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn main()
    let shift = 1
    gpu var out = Array<int, 8>()
    gpu forall i in 0..4
        var k = i
        if shift > 0
            k = i + shift
        out[k] = i
",
    );
}

#[test]
fn a_compound_assignment_adding_a_uniform_offset_is_accepted() {
    let body = "        var k = i\n        k += 1\n        out[k] = i\n";
    assert_gpu_wgsl_valid(&forall_writing(body));
}

#[test]
fn an_index_a_loop_leaves_alone_is_accepted() {
    let body = "        var k = 2 * i\n        for t in 0..2\n            out[k] = t\n";
    assert_gpu_wgsl_valid(&forall_writing(body));
}

#[test]
fn a_pattern_binding_of_a_value_threads_read_apart_is_not_one_per_thread() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [1, 0, 0, 0]
    gpu var out = Array<int, 8>()
    gpu forall i in 0..4
        match src[i]
            v: out[i + v] = 1
",
        RACE,
    );
}

#[test]
fn an_index_a_skipped_pass_leaves_behind_is_refused() {
    assert_compiler_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let src = [1, 0, 0, 0]
    gpu var out = Array<int, 8>()
    gpu forall i in 0..4
        var k = i
        var n = 0
        while n < 2
            n += 1
            if src[i] > 0
                k = src[i]
                continue
            k = i
        out[k] = 1
",
        RACE,
    );
}

#[test]
fn a_match_every_thread_takes_alike_keeps_the_coordinate() {
    let body = "        var k = i\n        match 3\n            3: k = i + 1\n            _: k = i + 2\n        out[k] = i\n";
    // TODO: a literal-and-default integer match in a kernel does not lower to
    // WGSL yet (SwitchInt shape), so this asserts the check alone; assert the
    // kernel once the backend lowers that switch.
    assert_type_checks(&forall_writing(body));
}
