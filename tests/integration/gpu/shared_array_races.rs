// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `shared` array is one per workgroup: the threads of one workgroup reach
//! the same elements, and each workgroup has a copy of its own. A write to a
//! shared array that two threads of one workgroup can make to one element is
//! refused, judged as a buffer write is, guards included, over the threads
//! of one workgroup at each launch. A read beside another thread's write is
//! not yet compared for a shared array, since that needs a rule for what a
//! barrier separates.

use super::device::assert_gpu_runs_with_output;
use crate::integration::utils::{assert_refused_at, assert_type_checks};

const RACE_CODE: &str = "MER_TAR_005";

/// A program that launches `stage` over `grid` blocks of `block` threads,
/// writing `dst` of `n` elements, and prints the elements `printed`.
fn launched(body: &str, n: usize, (grid, block): (&str, &str), printed: &[usize]) -> String {
    let elements: Vec<String> = printed.iter().map(|i| format!("{{host[{i}]}}")).collect();
    format!(
        "
use system.collections.array

gpu fn stage(input Array<f32, {n}>, dst out Array<f32, {n}>)
    shared tile Array<f32, 4>
    let tx = kernel.thread_idx.x
{body}
fn main()
    gpu var input = Array<f32, {n}>()
    gpu var out = Array<f32, {n}>()
    stage(input, out out).launch({grid}, {block})
    let host = out
    println(f'{}')
",
        elements.join(" ")
    )
}

/// A write every thread of a workgroup makes to one element is refused at
/// the launch, naming the shared array, the place and two threads.
#[test]
fn every_thread_of_a_workgroup_writing_one_shared_element_is_refused() {
    let body = "    tile[0] = tx as f32\n    kernel.barrier()\n    dst[tx] = tile[0]\n";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(4, 1, 1)"), &[0]);
    let refusal = assert_refused_at(&program, RACE_CODE, "stage(input, out out).launch");
    let message = &refusal.message;
    assert!(
        message.contains("shared array 'tile'") && message.contains("'tile[0]'"),
        "the refusal names the shared array and the place: {message}"
    );
    assert!(
        message.contains("kernel.thread_idx.x = 1") && message.contains("kernel.thread_idx.x = 0"),
        "the refusal names two threads of the workgroup: {message}"
    );
    let help = refusal.help.unwrap_or_default();
    assert!(
        help.contains("kernel.thread_idx"),
        "the help repairs by the thread's place in its workgroup: {help}"
    );
}

/// Threads of one workgroup share `kernel.block_idx`, so an index spelled
/// by it alone gives every thread of a workgroup the same element.
#[test]
fn a_shared_write_indexed_by_the_block_alone_is_refused() {
    let body = "    tile[kernel.block_idx.x] = tx as f32\n    dst[kernel.global_idx.x] = 1.0\n";
    let program = launched(body, 16, ("Dim3(4, 1, 1)", "Dim3(4, 1, 1)"), &[0]);
    let refusal = assert_refused_at(&program, RACE_CODE, "stage(input, out out).launch");
    assert!(
        refusal.message.contains("'tile[kernel.block_idx.x]'"),
        "the refusal names the place: {}",
        refusal.message
    );
}

/// An index that leaves out a coordinate of a two-axis block is refused.
#[test]
fn a_shared_write_that_leaves_out_a_block_axis_is_refused() {
    let body = "    tile[tx] = 1.0\n    dst[kernel.thread_idx.y * 2 + tx] = 1.0\n";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(2, 2, 1)"), &[0]);
    let refusal = assert_refused_at(&program, RACE_CODE, "stage(input, out out).launch");
    assert!(
        refusal.message.contains("kernel.thread_idx.y"),
        "the refusal names the axis the index leaves out: {}",
        refusal.message
    );
}

/// An index no affine form spells is refused in the body, as a buffer
/// write's is.
#[test]
fn a_shared_write_whose_index_is_no_affine_form_is_refused() {
    let body = "    tile[tx / 2] = 1.0\n    dst[tx] = 1.0\n";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(4, 1, 1)"), &[0]);
    let refusal = assert_refused_at(&program, RACE_CODE, "tile[tx / 2] = 1.0");
    assert!(
        refusal.message.contains("shared array 'tile'"),
        "the refusal names the shared array: {}",
        refusal.message
    );
    let help = refusal.help.unwrap_or_default();
    assert!(
        help.contains("use an atomic element ('Array<Atomic<T>, N>')"),
        "the help names the atomic element that combines many threads' writes: {help}"
    );
}

/// The repair that refusal names: a shared array of atomic elements takes
/// the writes many threads of a workgroup make to one element.
#[test]
fn a_shared_atomic_element_takes_the_writes_of_many_threads() {
    let program = "
use system.gpu.atomic
use system.collections.array

gpu fn stage(dst out Array<i32, 4>)
    shared tile Array<Atomic<i32>, 4>
    let tx = kernel.thread_idx.x
    atomic_add(tile, tx / 2, 1 as i32)
    kernel.barrier()
    dst[tx] = atomic_add(tile, tx / 2, 0 as i32)

fn main()
    gpu var out = Array<i32, 4>()
    stage(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = out
    println(f'{host[0]} {host[3]}')
";
    assert_gpu_runs_with_output(program, "2 2");
}

/// Each workgroup has its own copy, so `tile[kernel.thread_idx.x]` is one
/// element per thread at any grid size, and a write guarded by
/// `kernel.thread_idx.x == 0` is made by one thread of each workgroup.
#[test]
fn a_shared_write_by_thread_index_over_many_workgroups_runs() {
    let body = "    tile[tx] = kernel.global_idx.x as f32
    if tx == 0
        tile[0] = 100.0
    kernel.barrier()
    dst[kernel.global_idx.x] = tile[tx]
";
    let program = launched(body, 16, ("Dim3(4, 1, 1)", "Dim3(4, 1, 1)"), &[0, 1, 4, 5]);
    assert_gpu_runs_with_output(&program, "100.0 1.0 100.0 5.0");
}

/// A write a guard leaves to one thread is accepted, as for a buffer.
#[test]
fn a_shared_write_a_guard_leaves_to_one_thread_runs() {
    let body = "    if tx == 0
        tile[0] = 7.0
    kernel.barrier()
    dst[tx] = tile[0]
";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(4, 1, 1)"), &[0, 3]);
    assert_gpu_runs_with_output(&program, "7.0 7.0");
}

/// The tiled pattern: each thread writes its own slot, a barrier, then each
/// reads a neighbour's slot.
#[test]
fn each_thread_writing_its_slot_then_reading_a_neighbour_runs() {
    let body = "    tile[tx] = (tx * 10) as f32
    kernel.barrier()
    dst[tx] = tile[(tx + 1) % 4]
";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(4, 1, 1)"), &[0, 1, 2, 3]);
    assert_gpu_runs_with_output(&program, "10.0 20.0 30.0 0.0");
}

/// A reduction that halves the active threads, with a barrier between the
/// steps, writes each thread's own slot.
#[test]
fn a_halving_reduction_over_a_shared_array_runs() {
    let program = "
use system.collections.array

gpu fn total(input Array<f32, 4>, dst out Array<f32, 4>)
    shared tile Array<f32, 4>
    let tx = kernel.thread_idx.x
    tile[tx] = input[tx]
    kernel.barrier()
    var s = 2
    while s > 0
        if tx < s
            tile[tx] = tile[tx] + tile[tx + s]
        kernel.barrier()
        s = s / 2
    dst[tx] = tile[0]

fn main()
    gpu let input = [1.0, 2.0, 3.0, 4.0]
    gpu var out = Array<f32, 4>()
    total(input, out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = out
    println(f'{host[0]} {host[3]}')
";
    assert_gpu_runs_with_output(program, "10.0 10.0");
}

/// A read of another thread's slot after a barrier compiles. Whichever rule
/// for what a barrier keeps apart comes to compare a shared array's reads
/// with its writes, this program keeps compiling.
#[test]
fn a_neighbour_read_after_a_barrier_compiles() {
    let body = "    tile[tx] = 1.0\n    kernel.barrier()\n    dst[tx] = tile[tx + 1]\n";
    let program = launched(body, 4, ("Dim3(1, 1, 1)", "Dim3(3, 1, 1)"), &[0]);
    assert_type_checks(&program);
}
