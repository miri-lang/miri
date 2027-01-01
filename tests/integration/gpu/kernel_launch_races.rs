// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu fn` cannot see how far its launch runs, so its accesses are
//! proven apart at each launch, over that launch's grid and block. A thread
//! is told apart by its block (`kernel.block_idx`) and its place in the
//! block (`kernel.thread_idx`); `kernel.global_idx` is the two combined. An
//! index that leaves out a coordinate the launch runs more than once is
//! refused at the launch, naming the kernel's write and the coordinate, with
//! the repair: index by every coordinate, or launch one wide there.

use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

const RACE_CODE: &str = "MER_TAR_005";

/// A `gpu fn` writing `dst` at `index`, launched over `grid` blocks of
/// `block` threads from a `main` that takes no run-time sizes.
fn launched(index: &str, grid: &str, block: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    dst[{index}] = 1

fn main()
    gpu var out = Array<int, 256>()
    fill(out out).launch({grid}, {block})
"
    )
}

/// The same, launched from a function whose `n` and `m` are known only at
/// run time.
fn launched_at_run_time(index: &str, grid: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    dst[{index}] = 1

fn run(n int, m int)
    gpu var out = Array<int, 256>()
    fill(out out).launch({grid}, Dim3(32, 1, 1))

fn main()
    run(2, 1)
"
    )
}

/// The refusal of `program` at its launch, its message and its help.
fn launch_refusal(program: &str) -> (String, String) {
    let refusal = assert_refused_at(program, RACE_CODE, "fill(out out).launch");
    (refusal.message, refusal.help.unwrap_or_default())
}

#[test]
fn a_thread_index_over_two_blocks_is_refused_at_the_launch() {
    let (message, help) = launch_refusal(&launched(
        "kernel.thread_idx.x",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
    assert!(message.contains("the launch of 'fill'"), "{message}");
    assert!(
        message.contains(
            "the index of 'dst[kernel.thread_idx.x]' is not provably unique per thread: threads \
             (kernel.block_idx.x = 1, kernel.thread_idx.x = 0) and (kernel.block_idx.x = 0, \
             kernel.thread_idx.x = 0) both write element 0"
        ),
        "{message}"
    );
    assert!(help.contains("kernel.global_idx"), "{help}");
}

#[test]
fn a_thread_index_over_one_block_is_accepted() {
    assert_gpu_wgsl_valid(&launched(
        "kernel.thread_idx.x",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_block_index_over_blocks_of_many_threads_is_refused_at_the_launch() {
    let (message, _) = launch_refusal(&launched(
        "kernel.block_idx.x",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
    assert!(message.contains("'dst[kernel.block_idx.x]'"), "{message}");
    assert!(message.contains("kernel.thread_idx.x = 1"), "{message}");
}

#[test]
fn a_block_index_scaled_by_the_block_plus_the_thread_index_is_accepted() {
    assert_gpu_wgsl_valid(&launched(
        "kernel.block_idx.x * kernel.block_dim.x + kernel.thread_idx.x",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_global_index_over_a_literal_launch_is_accepted() {
    assert_gpu_wgsl_valid(&launched(
        "kernel.global_idx.x",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_global_index_over_a_run_time_grid_is_accepted() {
    assert_gpu_wgsl_valid(&launched_at_run_time(
        "kernel.global_idx.x",
        "Dim3(n, 1, 1)",
    ));
}

#[test]
fn a_global_x_index_over_a_grid_two_wide_in_y_is_refused() {
    let (message, help) = launch_refusal(&launched(
        "kernel.global_idx.x",
        "Dim3(2, 2, 1)",
        "Dim3(32, 1, 1)",
    ));
    assert!(message.contains("'dst[kernel.global_idx.x]'"), "{message}");
    assert!(message.contains("kernel.block_idx.y = 1"), "{message}");
    assert!(help.contains("literal `1`"), "{help}");
}

#[test]
fn a_global_x_index_over_a_grid_whose_y_is_known_at_run_time_is_refused() {
    let (message, help) = launch_refusal(&launched_at_run_time(
        "kernel.global_idx.x",
        "Dim3(n, m, 1)",
    ));
    assert!(
        message.contains(
            "it does not use 'kernel.block_idx.y', so threads that differ only in \
             'kernel.block_idx.y' write one element"
        ),
        "{message}"
    );
    assert!(help.contains("literal `1`"), "{help}");
}

#[test]
fn a_global_x_index_over_a_square_block_is_refused() {
    let (message, _) = launch_refusal(&launched(
        "kernel.global_idx.x",
        "Dim3(1, 1, 1)",
        "Dim3(16, 16, 1)",
    ));
    assert!(message.contains("kernel.thread_idx.y = 1"), "{message}");
}

#[test]
fn a_two_dimensional_index_over_the_launch_width_is_accepted() {
    assert_gpu_wgsl_valid(&launched(
        "kernel.global_idx.y * 16 + kernel.global_idx.x",
        "Dim3(2, 2, 1)",
        "Dim3(8, 8, 1)",
    ));
}

#[test]
fn a_two_dimensional_index_narrower_than_the_launch_is_refused() {
    let (message, _) = launch_refusal(&launched(
        "kernel.global_idx.y * 8 + kernel.global_idx.x",
        "Dim3(2, 2, 1)",
        "Dim3(8, 8, 1)",
    ));
    assert!(message.contains("both write element"), "{message}");
}

/// How many lanes a warp holds is the device's, so lanes repeat across the
/// warps of a block: no launch of more than one thread keeps the write
/// apart, and it is refused where it is written.
#[test]
fn a_write_indexed_by_its_warp_lane_is_refused_in_the_kernel() {
    let program = launched("kernel.warp.lane_id", "Dim3(1, 1, 1)", "Dim3(32, 1, 1)");
    let refusal = assert_refused_at(&program, RACE_CODE, "dst[kernel.warp.lane_id] = 1");
    assert!(
        refusal.message.contains("or a warp lane"),
        "{}",
        refusal.message
    );
}

/// The same holds for any index with no affine form, launched or not.
#[test]
fn a_kernel_write_with_no_affine_index_is_refused_unlaunched() {
    let program = "
use system.gpu
use system.collections.array

gpu fn fold(dst out Array<int, 4>)
    let i = kernel.global_idx.x
    dst[i / 2] = i
";
    assert_refused_at(program, RACE_CODE, "dst[i / 2] = i");
}

/// A launch quotes its grid as written, and refuses one held by name: a
/// grid known only at run time may run any number of blocks in each
/// dimension.
#[test]
fn a_grid_held_by_name_is_refused_for_an_index_that_needs_it_one_wide() {
    let program = "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    dst[kernel.global_idx.x] = 1

fn main()
    gpu var out = Array<int, 256>()
    let grid = Dim3(2, 1, 1)
    fill(out out).launch(grid, Dim3(32, 1, 1))
";
    let (message, help) = launch_refusal(program);
    assert!(
        message
            .starts_with("the launch of 'fill' with grid 'grid' and block 'Dim3(32, 1, 1)' races"),
        "{message}"
    );
    assert!(help.contains("literal `1` as the grid's y"), "{help}");
}

#[test]
fn a_kernel_launched_as_one_thread_may_write_any_element() {
    assert_gpu_wgsl_valid(&launched("3", "Dim3(1, 1, 1)", "Dim3(1, 1, 1)"));
}

/// A `gpu fn` another module declares is proven at the launch that runs it.
#[test]
fn a_kernel_from_another_module_is_proven_at_the_launch() {
    let kernels = "use system.gpu
use system.collections.array

public gpu fn fill(dst out Array<int, 256>)
    dst[kernel.thread_idx.x] = 1
";
    let main = "use system.gpu
use system.collections.array
use local.kern.{fill}

fn main()
    gpu var out = Array<int, 256>()
    fill(out out).launch(Dim3(2, 1, 1), Dim3(32, 1, 1))
";
    crate::integration::utils::assert_project_compiler_error(
        &[("main.mi", main), ("kern.mi", kernels)],
        "the launch of 'fill' with grid 'Dim3(2, 1, 1)' and block 'Dim3(32, 1, 1)' races",
    );
}
