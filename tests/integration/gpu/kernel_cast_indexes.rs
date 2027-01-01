// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu fn` learns how far its coordinates run only at each launch, so a
//! narrowing cast in it is judged there: `dst[kernel.global_idx.x as u8]` is
//! one element per thread over a launch of 32 threads, where the cast
//! changes nothing, and is refused at a launch of 512, where it wraps. The
//! same holds through a local and in a guard, and a launch whose grid is not
//! a number cannot show the cast holds.

use super::guarded_writes::{refusal, RACE_CODE};
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

/// A `gpu fn` running `body` over a 512-element `dst`, launched over `grid`
/// blocks of 32 threads from a function whose `n` is known only at run time.
fn kernel(body: &str, grid: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 512>)
{body}

fn run(n int)
    gpu var out = Array<int, 512>()
    fill(out out).launch({grid}, Dim3(32, 1, 1))

fn main()
    run(2)
"
    )
}

const NARROWED: &str = "    dst[kernel.global_idx.x as u8] = 1";

#[test]
fn a_kernel_index_a_cast_holds_over_its_launch_is_accepted() {
    assert_gpu_wgsl_valid(&kernel(NARROWED, "Dim3(4, 1, 1)"));
}

#[test]
fn a_kernel_index_a_cast_wraps_over_its_launch_is_refused_at_the_launch() {
    let (message, help) = refusal(&kernel(NARROWED, "Dim3(16, 1, 1)"), "fill(out out).launch");
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(message.contains("a cast in the index"), "{message}");
    assert!(help.contains("without narrowing it"), "{help}");
}

#[test]
fn a_kernel_index_cast_over_a_grid_known_only_at_run_time_is_refused() {
    refusal(&kernel(NARROWED, "Dim3(n, 1, 1)"), "fill(out out).launch");
}

#[test]
fn a_cast_held_in_a_local_is_judged_at_the_launch() {
    let body = "    let k = kernel.global_idx.x as u8\n    dst[k] = 1";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(4, 1, 1)"));
    refusal(&kernel(body, "Dim3(16, 1, 1)"), "fill(out out).launch");
}

#[test]
fn a_guard_through_a_cast_pins_where_the_launch_keeps_it_whole() {
    let body = "    if kernel.global_idx.x as u8 == 0\n        dst[0] = 1";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(1, 1, 1)"));
}

#[test]
fn a_guard_through_a_cast_the_launch_wraps_pins_nothing() {
    let body = "    if kernel.global_idx.x as u8 == 0\n        dst[0] = 1";
    let (message, help) = refusal(&kernel(body, "Dim3(16, 1, 1)"), "fill(out out).launch");
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(
        message.contains("a guard compares past the range of a cast"),
        "{message}"
    );
    assert!(help.contains("without narrowing it"), "{help}");
}

#[test]
fn a_read_through_a_cast_apart_from_the_write_is_accepted_where_it_holds() {
    let body = "    dst[kernel.global_idx.x + 256] = dst[kernel.global_idx.x as u8]";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(8, 1, 1)"));
}

#[test]
fn a_read_through_a_cast_the_launch_wraps_beside_a_write_is_refused() {
    let body = "    dst[kernel.global_idx.x + 256] = dst[kernel.global_idx.x as u8]";
    let (message, _) = refusal(&kernel(body, "Dim3(16, 1, 1)"), "fill(out out).launch");
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(message.contains("a cast in it"), "{message}");
}

#[test]
fn a_guard_after_a_cast_compared_unequal_returns_is_judged_at_the_launch() {
    let body = "    if kernel.global_idx.x as u8 != 0\n        return\n    dst[0] = 1";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(1, 1, 1)"));
    refusal(&kernel(body, "Dim3(16, 1, 1)"), "fill(out out).launch");
}

#[test]
fn a_signed_narrowing_cast_holds_only_up_to_its_greatest_value() {
    let body = "    dst[kernel.global_idx.x as i8] = 1";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(4, 1, 1)"));
    refusal(&kernel(body, "Dim3(5, 1, 1)"), "fill(out out).launch");
}

#[test]
fn a_cast_of_a_coordinate_plus_a_uniform_is_judged_over_their_sum() {
    let body = "    dst[(kernel.global_idx.x + kernel.block_dim.x) as u8] = 1";
    assert_gpu_wgsl_valid(&kernel(body, "Dim3(7, 1, 1)"));
    refusal(&kernel(body, "Dim3(8, 1, 1)"), "fill(out out).launch");
}

#[test]
fn only_the_launch_a_cast_wraps_over_is_refused() {
    let program = "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 512>)
    dst[kernel.global_idx.x as u8] = 1

fn main()
    gpu var out = Array<int, 512>()
    fill(out out).launch(Dim3(4, 1, 1), Dim3(32, 1, 1))
    fill(out out).launch(Dim3(16, 1, 1), Dim3(32, 1, 1))
";
    assert_refused_at(program, RACE_CODE, "fill(out out).launch(Dim3(16, 1, 1)");
}
