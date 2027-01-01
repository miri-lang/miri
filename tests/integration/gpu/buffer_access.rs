// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a launch binds each buffer a kernel declares.
//!
//! A kernel's WGSL declares each storage buffer `read` or `read_write`, and
//! the launch must bind it the same way, or the device refuses the pipeline.
//! A buffer the kernel only reads binds read-only; an `out` buffer, a buffer
//! the kernel writes and a buffer of atomics bind read-write, the last
//! whether or not it is declared `out`.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest};
use super::device::assert_gpu_runs_with_output;
use super::helpers::compile_to_wgsl;
use crate::integration::utils::assert_compiler_error;
use crate::mir::utils::gpu_launch_buffer_args;
use miri::mir::ExecutionModel;
use miri::pipeline::Pipeline;

/// A `gpu fn` running an atomic on a buffer parameter not declared `out`.
const ATOMIC_PARAMETER: &str = "
use system.collections.array
use system.gpu.atomic

gpu fn count(hits Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count(hits).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = hits
    println(f'{host[0]}')
";

/// A `gpu fn` binding a buffer it reads, a buffer of atomics and an `out`
/// buffer, in that order.
const MIXED_PARAMETERS: &str = "
use system.collections.array
use system.gpu.atomic

gpu fn tally(src Array<i32, 4>, hits Array<Atomic<i32>, 1>, dst out Array<i32, 4>)
    let i = kernel.thread_idx.x
    atomic_add(hits, 0, src[i])
    dst[i] = src[i] + 1

fn main()
    gpu let src Array<i32, 4> = [1, 2, 3, 4]
    gpu var hits = Array<Atomic<i32>, 1>()
    gpu var dst = Array<i32, 4>()
    tally(src, hits, out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let total = hits
    let host = dst
    println(f'{total[0]} {host[0]} {host[3]}')
";

/// A `gpu fn` running an atomic on an `out` buffer.
const OUT_ATOMIC_PARAMETER: &str = "
use system.collections.array
use system.gpu.atomic

gpu fn count(hits out Array<Atomic<u32>, 1>)
    atomic_add(hits, 0, 1 as u32)

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    count(out hits).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = hits
    println(f'{host[0]}')
";

/// A `gpu fn` handing the buffer it reads to a function it calls.
const HELPER_READ: &str = "
use system.collections.array

fn twice(src Array<f32, 4>, at int) f32
    src[at] * 2.0

gpu fn scale(src Array<f32, 4>, dst out Array<f32, 4>)
    let i = kernel.thread_idx.x
    dst[i] = twice(src, i)

fn main()
    gpu let src Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, 4>()
    scale(src, out dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{host[0]} {host[3]}')
";

/// A `forall` reading one buffer of structs and writing another.
const STRUCT_BUFFERS: &str = "
use system.collections.array

struct Cell
    mass f32
    speed f32

fn main()
    gpu let cells Array<Cell, 2> = [Cell(mass: 1.0, speed: 2.0), Cell(mass: 3.0, speed: 4.0)]
    gpu var moved = Array<Cell, 2>()
    gpu forall i in 0..2
        moved[i] = Cell(mass: cells[i].mass, speed: cells[i].speed + 1.0)
    let host = moved
    println(f'{host[0].speed} {host[1].speed}')
";

/// A `forall` running an atomic on a buffer it captures.
const FORALL_ATOMIC: &str = "
use system.collections.array
use system.gpu.atomic

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu forall i in 0..4
        atomic_add(hits, 0, 1 as u32)
    let host = hits
    println(f'{host[0]}')
";

/// A `.reduce` over a buffer, which the compiler launches as a kernel of its
/// own.
const REDUCED: &str = "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    gpu let sum = data.reduce(0, fn(a int, b int) int: a + b)
    let host_sum = sum
    println(f'{host_sum}')
";

/// Every program above, each lowering to one kernel and one launch of it.
const EVERY_PARAMETER_KIND: [&str; 7] = [
    ATOMIC_PARAMETER,
    MIXED_PARAMETERS,
    OUT_ATOMIC_PARAMETER,
    HELPER_READ,
    STRUCT_BUFFERS,
    FORALL_ATOMIC,
    REDUCED,
];

/// Whether the WGSL module `wgsl` declares storage binding `binding`
/// read-only.
fn declared_read_only(wgsl: &str, binding: usize) -> bool {
    let read = format!("@group(0) @binding({binding}) var<storage, read> ");
    let read_write = format!("@group(0) @binding({binding}) var<storage, read_write> ");
    match (wgsl.contains(&read), wgsl.contains(&read_write)) {
        (true, false) => true,
        (false, true) => false,
        (is_read, is_read_write) => panic!(
            "binding {binding} is declared read {is_read}, read_write {is_read_write}:\n{wgsl}"
        ),
    }
}

/// The access a launch binds each buffer of the one kernel `source` lowers
/// to with, checked against the number of buffers the launch captures.
fn bound_read_only(source: &str) -> Vec<bool> {
    let program = (Pipeline::new().get_gpu_program_in(source, false)).expect("the program lowers");
    let (_, kernel) = (program.bodies.iter())
        .find(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .expect("the program lowers a kernel");
    let bound = (kernel.storage_binding_read_only())
        .expect("every storage buffer of the kernel has a recorded access");
    let captured = (program.bodies.iter()).find_map(|(_, body)| gpu_launch_buffer_args(body));
    assert_eq!(
        captured.map(|(count, _)| count),
        Some(bound.len()),
        "the launch captures one buffer per binding:\n{source}"
    );
    bound
}

/// For every kind of buffer a kernel binds (read, written, `out`, atomic,
/// atomic and `out`, handed to a function, of structs, reduced), the access
/// the launch binds it with is the access the kernel's WGSL declares.
#[test]
fn every_launch_binds_each_buffer_with_the_access_its_kernel_declares() {
    for source in EVERY_PARAMETER_KIND {
        let bound = bound_read_only(source);
        let wgsl = compile_to_wgsl(source);
        let declared: Vec<bool> = (0..bound.len())
            .map(|binding| declared_read_only(&wgsl, binding))
            .collect();
        assert_eq!(bound, declared, "{source}\n{wgsl}");
    }
}

/// The read buffer binds read-only, the atomic and the `out` one read-write.
#[test]
fn a_launch_binds_an_atomic_buffer_read_write_beside_a_read_one() {
    assert_eq!(bound_read_only(MIXED_PARAMETERS), [true, false, false]);
}

/// A buffer of atomics binds read-write though the `gpu fn` does not declare
/// it `out`: every one of the four threads adds one.
#[test]
fn a_gpu_fn_runs_an_atomic_on_a_buffer_parameter() {
    assert_gpu_runs_with_output(ATOMIC_PARAMETER, "4");
}

/// Each of three buffers binds as its kernel declares it: the read one
/// read-only, the atomic and the `out` one read-write.
#[test]
fn a_gpu_fn_binds_read_atomic_and_out_buffers_together() {
    assert_gpu_runs_with_output(MIXED_PARAMETERS, "10 2 5");
}

/// An `out` buffer of atomics binds read-write.
#[test]
fn a_gpu_fn_runs_an_atomic_on_an_out_buffer() {
    assert_gpu_runs_with_output(OUT_ATOMIC_PARAMETER, "4");
}

/// A buffer the kernel hands to a function that reads it binds read-only.
#[test]
fn a_gpu_fn_hands_a_buffer_it_reads_to_a_function() {
    assert_gpu_runs_with_output(HELPER_READ, "2.0 8.0");
}

/// A buffer of structs binds as the kernel declares it, read or written.
#[test]
fn a_forall_reads_and_writes_buffers_of_structs() {
    assert_gpu_runs_with_output(STRUCT_BUFFERS, "3.0 5.0");
}

/// A buffer of atomics a `forall` captures binds read-write.
#[test]
fn a_forall_runs_an_atomic_on_a_captured_buffer() {
    assert_gpu_runs_with_output(FORALL_ATOMIC, "4");
}

/// The web bundle records each binding's access as the kernel's WGSL
/// declares it, an atomic buffer not declared `out` as `read_write`.
#[test]
fn the_web_manifest_records_each_binding_as_its_kernel_declares_it() {
    let manifest = read_manifest(&build_bundle_to_tempdir(MIXED_PARAMETERS));
    let kernel = &manifest["seed"][0];
    let access: Vec<(&str, &str)> = (kernel["bindings"].as_array().into_iter().flatten())
        .filter_map(|binding| Some((binding["name"].as_str()?, binding["access"].as_str()?)))
        .collect();
    assert_eq!(
        access,
        [
            ("src", "read"),
            ("hits", "read_write"),
            ("dst", "read_write")
        ],
        "{manifest:#}"
    );
}

/// A buffer parameter the kernel only reads binds read-only, so a write to
/// one not declared `out` is refused before anything is bound.
#[test]
fn a_gpu_fn_cannot_write_a_buffer_parameter_not_declared_out() {
    assert_compiler_error(
        "
use system.collections.array

gpu fn fill(dst Array<f32, 4>)
    dst[kernel.thread_idx.x] = 7.0

fn main()
    gpu var dst = Array<f32, 4>()
    fill(dst).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
    let host = dst
    println(f'{host[0]}')
",
        "MER_TYP_042",
    );
}
