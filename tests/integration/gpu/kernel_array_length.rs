// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The length of an array device code holds, and a loop over one.
//!
//! Device code holds fixed-size arrays, whose length is in their type, so a
//! `for` loop over one and its `length()` mean on the device what they mean
//! on the host: in a `forall` body, in a `gpu fn` and in a function either
//! calls, for an array the body builds and for a buffer the kernel binds.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::assert_refused_at;

/// A loop over an array literal in a function a `forall` calls.
const LOOP_IN_CALLED_FUNCTION: &str = "
use system.collections.array
use system.io

fn total(i int) int
    var t = i
    for k in [1, 2, 3]
        t += k
    t

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = total(i)
    let host = ys
    println(f\"{host[0]} {host[1]}\")
";

/// The loop of [`LOOP_IN_CALLED_FUNCTION`] in a script, whose `forall` is a
/// statement of the file.
const LOOP_IN_CALLED_FUNCTION_IN_A_SCRIPT: &str = "
use system.collections.array
use system.io

fn total(i int) int
    var t = i
    for k in [1, 2, 3]
        t += k
    t

gpu var ys = Array<int, 2>()

forall i in 0..2
    ys[i] = total(i)

let host = ys
println(f\"{host[0]} {host[1]}\")
";

/// A loop over an array literal in the `forall` body itself.
const LOOP_IN_FORALL_BODY: &str = "
use system.collections.array
use system.io

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        var t = i
        for k in [1, 2, 3]
            t += k
        ys[i] = t
    let host = ys
    println(f\"{host[0]} {host[1]}\")
";

/// `length()` of an array a called function binds.
const LENGTH_IN_CALLED_FUNCTION: &str = "
use system.collections.array
use system.io

fn size(i int) int
    let a = [1, 2]
    a.length() + i

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = size(i)
    let host = ys
    println(f\"{host[0]} {host[1]}\")
";

/// `length()` of an array the `forall` body binds, and of the buffer it
/// writes.
const LENGTH_IN_FORALL_BODY: &str = "
use system.collections.array
use system.io

fn main()
    gpu var ys = Array<int, 4>()
    forall i in 0..4
        let a = [1, 2, 3]
        ys[i] = a.length() * 10 + ys.length() + i
    let host = ys
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
";

/// A loop over the buffer a `forall` reads, summing it in every thread.
const LOOP_OVER_CAPTURED_BUFFER: &str = "
use system.collections.array
use system.io

fn main()
    gpu var xs = [1, 2, 3, 4]
    gpu var ys = Array<int, 4>()
    forall i in 0..4
        var t = 0
        for x in xs
            t += x
        ys[i] = t + i
    let host = ys
    println(f\"{host[0]} {host[3]}\")
";

/// A `gpu fn` reading the length of its parameters and of an array it binds,
/// and looping over that array and over the buffer it reads.
const LENGTH_IN_GPU_FN: &str = "
use system.gpu
use system.collections.array
use system.io

gpu fn fill(src Array<int, 4>, dst out Array<int, 4>)
    let i = kernel.global_idx.x
    let a = [1, 2, 3]
    var t = 0
    for k in a
        t += k
    var all = 0
    for v in src
        all += v
    dst[i] = src[i] + src.length() * 100 + dst.length() * 10 + a.length() + t * 1000 + all * 10000

fn main()
    gpu var s = [1, 2, 3, 4]
    gpu var d = Array<int, 4>()
    fill(s, out d).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let host = d
    println(f\"{host[0]} {host[3]}\")
";

#[test]
fn a_loop_over_an_array_in_a_function_a_kernel_calls_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LOOP_IN_CALLED_FUNCTION);
}

#[test]
fn a_loop_over_an_array_in_a_forall_body_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LOOP_IN_FORALL_BODY);
}

#[test]
fn the_length_of_an_array_in_a_function_a_kernel_calls_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LENGTH_IN_CALLED_FUNCTION);
}

#[test]
fn the_length_of_an_array_and_of_a_buffer_in_a_forall_body_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LENGTH_IN_FORALL_BODY);
}

#[test]
fn a_loop_over_a_captured_buffer_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LOOP_OVER_CAPTURED_BUFFER);
}

#[test]
fn the_length_of_arrays_in_a_gpu_fn_compiles_to_valid_wgsl() {
    assert_gpu_wgsl_valid(LENGTH_IN_GPU_FN);
}

/// The length a fixed-size array's type declares is emitted as that number:
/// the shader reads no buffer and calls no function for it.
#[test]
fn the_length_of_a_buffer_is_the_extent_its_type_declares() {
    let wgsl = compile_to_wgsl(LENGTH_IN_FORALL_BODY);
    assert!(!wgsl.contains("arrayLength"), "{wgsl}");
    assert!(!wgsl.contains("length("), "{wgsl}");
}

/// A list is no value device code holds, so its `length()` in a function a
/// kernel calls is refused where the list is bound, as any list is.
#[test]
fn the_length_of_a_list_in_a_function_a_kernel_calls_is_refused_where_it_is_bound() {
    let source = "
use system.collections.array
use system.collections.list

fn size(i int) int
    let l = List([1, 2])
    l.length() + i

fn main()
    gpu var ys = Array<int, 2>()
    forall i in 0..2
        ys[i] = size(i)
";
    let diagnostic = assert_refused_at(source, "MER_TAR_008", "let l = List");
    assert!(
        diagnostic.message.contains("runs on the device"),
        "{}",
        diagnostic.message
    );
}

/// A loop over a buffer reads each of its elements in place, so a pass
/// writing the buffer it loops over is refused at the loop, as one thread
/// reading what another writes.
#[test]
fn a_loop_over_the_buffer_a_pass_writes_is_refused_as_a_race() {
    let source = "
use system.collections.array

fn main()
    gpu var ys = [1, 2, 3, 4]
    forall i in 0..4
        var t = 0
        for y in ys
            t += y
        ys[i] = t
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "for y in ys");
    assert!(
        (diagnostic.message).contains(
            "the write 'ys[i]' and the read 'ys' may reach one element from two threads: the \
             loop over 'ys' reads every element, while this pass writes 'ys[i]'"
        ),
        "{}",
        diagnostic.message
    );
    assert!(
        !diagnostic.message.contains("affine form"),
        "{}",
        diagnostic.message
    );
}

/// The refusal of a loop over the buffer a pass writes names the place the
/// pass writes as the program spells it.
#[test]
fn a_loop_over_the_buffer_a_pass_writes_is_refused_naming_the_written_place() {
    let source = "
use system.collections.array

fn main()
    gpu var ys = [1, 2, 3, 4]
    forall i in 0..2
        var t = 0
        for y in ys
            t += y
        ys[2 * i + 1] = t
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "for y in ys");
    assert!(
        (diagnostic.message).contains(
            "the loop over 'ys' reads every element, while this pass writes 'ys[2 * i + 1]'"
        ),
        "{}",
        diagnostic.message
    );
}

/// The same race in a `gpu fn` looping over the buffer it writes.
#[test]
fn a_loop_over_the_buffer_a_gpu_fn_writes_is_refused_as_a_race() {
    let source = "
use system.gpu
use system.collections.array

gpu fn spread(ys out Array<int, 4>)
    let i = kernel.global_idx.x
    var t = 0
    for y in ys
        t += y
    ys[i] = t
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "for y in ys");
    assert!(
        (diagnostic.message)
            .contains("the loop over 'ys' reads every element, while this gpu fn writes 'ys[i]'"),
        "{}",
        diagnostic.message
    );
    assert!(
        !diagnostic.message.contains("affine form"),
        "{}",
        diagnostic.message
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_loop_over_an_array_in_a_function_a_kernel_calls_runs_on_the_device() {
    assert_gpu_runs_with_output(LOOP_IN_CALLED_FUNCTION, "6 7");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_loop_over_an_array_in_a_function_a_script_kernel_calls_runs_on_the_device() {
    assert_gpu_runs_with_output(LOOP_IN_CALLED_FUNCTION_IN_A_SCRIPT, "6 7");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_loop_over_an_array_in_a_forall_body_runs_on_the_device() {
    assert_gpu_runs_with_output(LOOP_IN_FORALL_BODY, "6 7");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn the_length_of_an_array_in_a_function_a_kernel_calls_runs_on_the_device() {
    assert_gpu_runs_with_output(LENGTH_IN_CALLED_FUNCTION, "2 3");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn the_length_of_an_array_and_of_a_buffer_in_a_forall_body_runs_on_the_device() {
    assert_gpu_runs_with_output(LENGTH_IN_FORALL_BODY, "34 35 36 37");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_loop_over_a_captured_buffer_runs_on_the_device() {
    assert_gpu_runs_with_output(LOOP_OVER_CAPTURED_BUFFER, "10 13");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn the_length_of_arrays_in_a_gpu_fn_runs_on_the_device() {
    assert_gpu_runs_with_output(LENGTH_IN_GPU_FN, "106444 106447");
}
