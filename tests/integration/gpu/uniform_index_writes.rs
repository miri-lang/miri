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
use crate::integration::utils::assert_compiler_error;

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
    let body = "        match i\n            0: out[0] = i\n            _: out[i] = i\n";
    assert_compiler_error(&forall_writing(body), RACE);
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
