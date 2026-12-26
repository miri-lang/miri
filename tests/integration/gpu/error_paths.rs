// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Negative tests for GPU lowering error paths: reduce fold arity and
// gpu fn buffer-argument shape.

use super::utils::{
    assert_build_error, assert_compiler_error, assert_refused_at, assert_runs_with_output,
};

/// A reduce fold function with one parameter is rejected at type checking:
/// the fold combines an accumulator and an element, so the expected callback
/// signature is a two-parameter function.
#[test]
fn reduce_fold_with_one_param_is_rejected() {
    assert_build_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    let sum = a.reduce(0, fn(x int) int: x)
",
        "expected Function(int, int) -> int, got Function(int) -> int",
    );
}

/// A reduce fold function with three parameters is rejected for the same
/// two-parameter callback contract.
#[test]
fn reduce_fold_with_three_params_is_rejected() {
    assert_build_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu let a = [1, 2, 3, 4]
    let sum = a.reduce(0, fn(acc int, x int, y int) int: acc + x)
",
        "expected Function(int, int) -> int, got Function(int, int, int) -> int",
    );
}

/// A GPU buffer whose const size expression folds below zero (`A - B` with
/// `A < B`) is rejected rather than silently folding to a zero-length buffer:
/// a value argument must be greater than zero.
#[test]
fn gpu_buffer_const_size_underflow_is_rejected() {
    assert_build_error(
        "
use system.gpu

const A = 2
const B = 5

fn main()
    gpu var buf = Array<f32, A - B>()
",
        "MER_TYP_077",
    );
}

/// A function-scope scratch array sized by a runtime value (non-constant `N`)
/// is a compile-time error, not an internal codegen panic. WGSL function
/// arrays must be fixed-size, so the size must const-evaluate.
#[test]
fn local_array_with_runtime_size_is_rejected() {
    assert_build_error(
        "
use system.gpu
use system.collections.array

fn main()
    var n = 4
    gpu var out = Array<f32, 4>()
    gpu forall t in 0..1
        var h = Array<f32, n>()
        h[0] = 1.0
        out[0] = h[0] as f32
",
        "requires a compile-time constant size",
    );
}

/// A fold that names one parameter twice (`a + a`) is not the parameter pair
/// the tree reduction combines; it is refused instead of reduced as `a + b`.
#[test]
fn reduce_fold_repeating_its_first_param_is_rejected() {
    assert_build_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    let s = data.reduce(0, fn(a int, b int) int: a + a)
",
        "reduce fold operands must be the two fold parameters",
    );
}

/// The same holds for the second parameter under `*`.
#[test]
fn reduce_fold_repeating_its_second_param_is_rejected() {
    assert_build_error(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    let s = data.reduce(1, fn(a int, b int) int: b * b)
",
        "reduce fold operands must be the two fold parameters",
    );
}

/// Both parameters in either order are the supported fold.
#[test]
fn reduce_fold_with_swapped_params_is_accepted() {
    super::utils::assert_builds(
        "
use system.gpu
use system.collections.array

fn main()
    gpu var data = [1, 2, 3, 4]
    let s = data.reduce(0, fn(a int, b int) int: b + a)
",
    );
}

/// A kernel-body binding initialized with a whole buffer would copy device
/// storage into a local, which a kernel cannot do (the shader is invalid); it is
/// refused where it is written, with what to write instead.
#[test]
fn copying_a_whole_buffer_inside_a_forall_body_is_refused() {
    assert_compiler_error(
        "
use system.io

fn main()
    gpu var g = [1, 2, 3, 4]
    forall i in 0..4
        var a = g
        a[i] = a[i] + 1
    let host = g
    println(f\"{host[0]}\")
",
        "a kernel cannot copy the buffer 'g' into 'a'",
    );
}

/// The same copy of a `gpu fn` buffer parameter is refused under the same code.
#[test]
fn copying_a_buffer_parameter_inside_a_gpu_fn_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

gpu fn k(data out Array<int, 4>)
    let copy = data
    data[0] = copy[1]

fn main()
    gpu var buf = [1, 2, 3, 4]
    k(buf).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "error[MER_TAR_006]",
    );
}

/// Copying one element of the buffer into a kernel local is what a kernel
/// does, and runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn copying_an_element_of_a_buffer_inside_a_forall_body_runs() {
    super::device::require_gpu_int64();
    assert_runs_with_output(
        "
use system.io

fn main()
    gpu var g = [1, 2, 3, 4]
    forall i in 0..4
        var a = g[i]
        g[i] = a * 10
    let host = g
    println(f\"{host[0]} {host[3]}\")
",
        "10 40",
    );
}

/// Asserts `source` is refused at the line holding `marker` because its kernel
/// assigns the buffer `buffer` whole to `into`, with the element-wise
/// assignment as the repair.
fn assert_buffer_assignment_refused(source: &str, marker: &str, buffer: &str, into: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_006", marker);
    let message = format!("a kernel cannot copy the buffer '{buffer}' into '{into}'");
    assert!(
        diagnostic.message.contains(&message),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains(&format!("{into}[i] = {buffer}[i]")), "{help}");
}

/// Assigning a whole buffer to another inside a kernel would copy device
/// storage, which a kernel cannot do (the shader is invalid); it is refused
/// where it is written, with the element-wise assignment as the repair.
#[test]
fn assigning_a_whole_buffer_inside_a_forall_body_is_refused() {
    assert_buffer_assignment_refused(
        "
use system.collections.array

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    gpu let h Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
    forall i in 0..4
        g = h
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = h",
        "h",
        "g",
    );
}

/// The same assignment of a `gpu fn` buffer parameter is refused under the
/// same code.
#[test]
fn assigning_a_whole_buffer_parameter_inside_a_gpu_fn_is_refused() {
    assert_buffer_assignment_refused(
        "
use system.collections.array

gpu fn k(data out Array<int, 4>, src Array<int, 4>)
    data = src

fn main()
    gpu var buf = [1, 2, 3, 4]
    gpu let other = [5, 6, 7, 8]
    k(buf, other).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "data = src",
        "src",
        "data",
    );
}

/// The repair the refusal gives, assigning element by element in the loop,
/// runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn assigning_a_buffer_element_by_element_inside_a_forall_body_runs() {
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    gpu let h Array<f32,4> = [5.0, 6.0, 7.0, 8.0]
    forall i in 0..4
        g[i] = h[i]
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "5.0 6.0 7.0 8.0",
    );
}

/// An array the kernel declares itself lives in the kernel's own memory, not
/// in a buffer, so assigning one whole to another runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn assigning_a_local_array_whole_inside_a_forall_body_runs() {
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    forall i in 0..4
        var a Array<f32,2> = [1.0, 2.0]
        var b Array<f32,2> = [3.0, 4.0]
        a = b
        g[i] = a[0] + a[1]
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "7.0 7.0 7.0 7.0",
    );
}

/// A binding initialized with an array the kernel declares itself copies
/// the kernel's own memory, not a buffer, so it runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn binding_a_local_array_whole_inside_a_forall_body_runs() {
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var g Array<f32,4> = [1.0, 2.0, 3.0, 4.0]
    forall i in 0..4
        var b Array<f32,2> = [3.0, 4.0]
        var a = b
        g[i] = a[0]
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "3.0 3.0 3.0 3.0",
    );
}

/// The same binding in a `gpu fn` body runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn binding_a_local_array_whole_inside_a_gpu_fn_runs() {
    assert_runs_with_output(
        "
use system.collections.array
use system.gpu

gpu fn k(data out Array<f32, 4>)
    var b Array<f32, 2> = [3.0, 4.0]
    let a = b
    data[kernel.global_idx.x] = a[1]

fn main()
    gpu var buf Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    k(buf).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let r = buf
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "4.0 4.0 4.0 4.0",
    );
}

/// Asserts `source` is refused at the line holding `marker` because its kernel
/// assigns a whole array to the buffer `buffer`, with `repair`, a write of one
/// element, as the repair.
fn assert_buffer_overwrite_refused(source: &str, marker: &str, buffer: &str, repair: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_006", marker);
    let message = format!("a kernel cannot assign a whole array to the buffer '{buffer}'");
    assert!(
        diagnostic.message.contains(&message),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains(repair), "{help}");
}

/// A kernel writes a buffer in place, so assigning an array literal to the
/// whole buffer would store a value the shader cannot hold; it is refused
/// where it is written, with a write of one element as the repair.
#[test]
fn assigning_an_array_literal_to_a_whole_buffer_inside_a_forall_body_is_refused() {
    assert_buffer_overwrite_refused(
        "
use system.collections.array

fn main()
    gpu var g Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    forall i in 0..4
        g = [5.0, 6.0, 7.0, 8.0]
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = [5.0",
        "g",
        "g[i] = v[i]",
    );
}

/// An array the kernel declares itself is not a buffer, but assigning it to a
/// whole buffer still writes the buffer whole; it is refused, and the repair
/// names the array.
#[test]
fn assigning_a_local_array_to_a_whole_buffer_inside_a_forall_body_is_refused() {
    assert_buffer_overwrite_refused(
        "
use system.collections.array

fn main()
    gpu var g Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    forall i in 0..4
        var a Array<f32, 4> = [5.0, 6.0, 7.0, 8.0]
        g = a
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "g = a",
        "g",
        "g[i] = a[i]",
    );
}

/// A `gpu fn` buffer parameter is written in place too: an array literal or
/// an array of the kernel's own assigned to it whole is refused.
#[test]
fn assigning_an_array_to_a_whole_buffer_parameter_inside_a_gpu_fn_is_refused() {
    assert_buffer_overwrite_refused(
        "
use system.collections.array

gpu fn k(data out Array<int, 4>)
    data = [5, 6, 7, 8]

fn main()
    gpu var buf = [1, 2, 3, 4]
    k(buf).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "data = [5",
        "data",
        "data[i] = v[i]",
    );
    assert_buffer_overwrite_refused(
        "
use system.collections.array

gpu fn k(data out Array<int, 4>)
    let a Array<int, 4> = [5, 6, 7, 8]
    data = a

fn main()
    gpu var buf = [1, 2, 3, 4]
    k(buf).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
",
        "data = a",
        "data",
        "data[i] = a[i]",
    );
}

/// The repair the refusal gives, writing the buffer one element at a time
/// from an array the kernel declares, runs.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn writing_a_local_array_into_a_buffer_element_by_element_inside_a_forall_body_runs() {
    assert_runs_with_output(
        "
use system.collections.array

fn main()
    gpu var g Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    forall i in 0..4
        let v Array<f32, 4> = [5.0, 6.0, 7.0, 8.0]
        g[i] = v[i]
    let r = g
    println(f\"{r[0]} {r[1]} {r[2]} {r[3]}\")
",
        "5.0 6.0 7.0 8.0",
    );
}
