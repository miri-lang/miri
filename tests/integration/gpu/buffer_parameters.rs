// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A buffer a kernel binds, passed to a function the kernel calls.
//!
//! The function is compiled once for each buffer it is passed: each copy
//! reads the kernel's storage binding by name, takes no parameter for it, and
//! is called without the buffer, so no pointer crosses a call. A copy that
//! hands the buffer on to another function reaches that function's copy for
//! the same buffer. A function a kernel calls reads a buffer and never writes
//! one, so an `out` buffer parameter is refused with a repair; an array the
//! kernel holds itself is no buffer, and passing it is refused as before.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::helpers::{assert_gpu_wgsl_valid, assert_gpu_wgsl_valid_in, compile_to_wgsl};
use crate::integration::utils::{assert_refused_at, assert_runs_with_output, check_project};

/// A `forall` kernel reading `seen` through `sample`.
const SAMPLED: &str = "
use system.collections.array

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn main()
    gpu let seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = sample(seen, i)
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// A `forall` kernel reading two buffers through one function.
const TWO_BUFFERS: &str = "
use system.collections.array

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn main()
    gpu let a Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu let b Array<f32, 4> = [10.0, 20.0, 30.0, 40.0]
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = sample(a, i) + sample(b, i)
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// A function handing the buffer it is passed on to another function.
const FORWARDED: &str = "
use system.collections.array

fn inner(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn outer(field Array<f32, 4>, at int) f32
    inner(field, at) + 1.0

fn main()
    gpu let seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        dst[i] = outer(seen, i)
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// A `gpu frame` pass reading the previous state through a neighbour
/// function, as a stencil does.
const FRAME: &str = "
use system.gpu
use system.collections.array

fn neighbours(field Array<f32, 8>, at int) f32
    var total f32 = 0.0
    if at > 0
        total = total + field[at - 1]
    if at < 7
        total = total + field[at + 1]
    return total

fn main()
    gpu let seen Array<f32, 8> = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
    gpu var next Array<f32, 8> = Array<f32, 8>()
    gpu frame i in 0..8:
        next[i] = neighbours(seen, i)
    let host = next
    println(f'{host[0]} {host[3]} {host[7]}')
";

/// A `gpu fn` kernel handing its buffer parameter to a function.
const LAUNCHED: &str = "
use system.collections.array

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

gpu fn doubled(src Array<f32, 4>, dst out Array<f32, 4>)
    dst[kernel.global_idx.x] = sample(src, kernel.global_idx.x)

fn main()
    gpu let src Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, 4>()
    doubled(src, out dst).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// The kernel's call names the copy compiled for `seen`, the kernel's second
/// parameter, passed at position 0; the copy reads the binding by name and
/// takes the index alone, and the module validates.
#[test]
fn a_function_a_kernel_passes_a_buffer_reads_the_binding_by_name() {
    let wgsl = compile_to_wgsl(SAMPLED);
    assert!(
        wgsl.contains("fn sample__gpu_p0h2(_2: i32) -> f32"),
        "the copy takes the index alone:\n{wgsl}"
    );
    assert!(
        wgsl.contains("seen[") && !wgsl.contains("_1["),
        "the copy reads the binding by name:\n{wgsl}"
    );
    assert!(
        wgsl.contains("= sample__gpu_p0h2(_"),
        "the kernel calls the copy:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(SAMPLED);
}

/// A release build strips the names of locals: the copy reads the binding
/// by the name the kernel declares it under all the same.
#[test]
fn a_release_build_of_a_buffer_copy_is_valid_wgsl() {
    assert_gpu_wgsl_valid_in(SAMPLED, true);
}

/// A `gpu fn` kernel's buffer parameter reaches the copy compiled for it.
#[test]
fn a_gpu_fn_handing_its_buffer_parameter_on_calls_the_copy_for_it() {
    let wgsl = compile_to_wgsl(LAUNCHED);
    assert!(
        wgsl.contains("fn sample__gpu_p0h1(_2: i32) -> f32"),
        "{wgsl}"
    );
    assert!(wgsl.contains("src["), "{wgsl}");
    assert_gpu_wgsl_valid(LAUNCHED);
}

/// One function passed two buffers is compiled once for each.
#[test]
fn a_function_passed_two_buffers_is_compiled_once_for_each() {
    let wgsl = compile_to_wgsl(TWO_BUFFERS);
    let copies = wgsl.matches("fn sample__gpu_p0h").count();
    assert_eq!(copies, 2, "one copy per buffer:\n{wgsl}");
    assert!(wgsl.contains("a[") && wgsl.contains("b["), "{wgsl}");
    assert_gpu_wgsl_valid(TWO_BUFFERS);
}

/// A copy handing the buffer on reaches the other function's copy for the
/// same buffer, so neither takes it as a parameter.
#[test]
fn a_buffer_handed_on_reaches_the_copy_for_the_same_buffer() {
    let wgsl = compile_to_wgsl(FORWARDED);
    assert!(
        wgsl.contains("fn outer__gpu_p0h2(") && wgsl.contains("fn inner__gpu_p0h2("),
        "{wgsl}"
    );
    assert!(
        wgsl.contains("inner__gpu_p0h2(_2)") && !wgsl.contains("fn inner("),
        "the copy calls the other copy without the buffer:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(FORWARDED);
}

/// The web build of a `gpu frame` pass reading a buffer through a function
/// is valid WGSL, with one copy for the buffer.
#[test]
fn a_frame_pass_reading_a_buffer_through_a_function_builds_for_the_web() {
    let bundle = build_bundle_to_tempdir(FRAME);
    let manifest = read_manifest(&bundle);
    let seeds = manifest["seed"].as_array().into_iter().flatten();
    let frames = manifest["framePasses"].as_array().into_iter().flatten();
    let modules: Vec<&str> = (seeds.chain(frames))
        .filter_map(|kernel| kernel["wgsl"].as_str())
        .collect();
    let calling: Vec<&&str> = (modules.iter())
        .filter(|wgsl| wgsl.contains("neighbours__gpu_p0h"))
        .collect();
    assert!(!calling.is_empty(), "a module calls the copy: {manifest:#}");
    for wgsl in calling {
        assert_eq!(wgsl.matches("fn neighbours__gpu_p0h").count(), 1, "{wgsl}");
        validate_wgsl(wgsl);
    }
}

/// Two kernels of one program, each with its own module: the copy compiled
/// for the first kernel's buffer is declared only where a binding of its
/// element type is, so every module validates.
#[test]
fn a_copy_is_declared_only_in_a_module_with_a_binding_it_reads() {
    let source = "
use system.collections.array

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn main()
    gpu let seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu let counts Array<int, 4> = [1, 2, 3, 4]
    gpu var totals Array<int, 4> = [0, 0, 0, 0]
    gpu forall i in 0..4
        dst[i] = sample(seen, i)
    gpu forall i in 0..4
        totals[i] = counts[i] + 1
    let host = dst
    let sums = totals
    println(f'{host[0]} {sums[0]}')
";
    let bundle = build_bundle_to_tempdir(source);
    let manifest = read_manifest(&bundle);
    let modules: Vec<&str> = (manifest["seed"].as_array().into_iter().flatten())
        .filter_map(|kernel| kernel["wgsl"].as_str())
        .collect();
    assert_eq!(modules.len(), 2, "{manifest:#}");
    for wgsl in &modules {
        validate_wgsl(wgsl);
    }
    let declaring = (modules.iter())
        .filter(|wgsl| wgsl.contains("fn sample__gpu_p0h"))
        .count();
    assert_eq!(declaring, 1, "{modules:#?}");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reads_a_buffer_through_a_function_with_the_host_values() {
    assert_runs_with_output(SAMPLED, "2.0 4.0 6.0 8.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reads_two_buffers_through_one_function_with_the_host_values() {
    assert_runs_with_output(TWO_BUFFERS, "22.0 44.0 66.0 88.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_handed_on_through_two_functions_reads_the_host_values() {
    assert_runs_with_output(FORWARDED, "3.0 5.0 7.0 9.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_gpu_fn_reads_its_buffer_parameter_through_a_function_with_the_host_values() {
    assert_runs_with_output(LAUNCHED, "2.0 4.0 6.0 8.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_frame_pass_reads_its_neighbours_through_a_function_with_the_host_values() {
    assert_runs_with_output(FRAME, "2.0 8.0 7.0");
}

/// A function a kernel calls writing through an `out` buffer parameter is
/// refused at the call, with the write to make in the kernel instead.
#[test]
fn an_out_buffer_parameter_of_a_function_a_kernel_calls_is_refused_with_a_repair() {
    let source = "
use system.collections.array

fn bump(field out Array<f32, 4>, at int)
    field[at] = field[at] + 1.0

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        bump(out seen, i)
    let host = seen
    println(f'{host[0]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_008", "bump(out seen, i)");
    assert!(
        diagnostic.message.contains("'out' parameter 'field'"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("seen[i] = next(seen, i)"), "{help}");
}

/// The repair the refusal of an `out` buffer parameter names: the function
/// returns the value, handed the buffer and the element it reads, and the
/// kernel writes it. Each thread reads only the element it writes.
const REPAIRED: &str = "
use system.collections.array

fn next(field Array<f32, 4>, at int) f32
    field[at] + 1.0

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = next(seen, i)
    let host = seen
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// A function handing the buffer on with the index transformed: the kernel
/// writes `seen[2 * i]` and the function it calls reads `seen[2 * i]`
/// through a second one.
const FORWARDED_SCALED: &str = "
use system.collections.array

fn inner(field Array<f32, 8>, at int) f32
    field[at] + 1.0

fn outer(field Array<f32, 8>, at int) f32
    inner(field, 2 * at)

fn main()
    gpu var seen Array<f32, 8> = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
    gpu forall i in 0..4
        seen[2 * i] = outer(seen, i)
    let host = seen
    println(f'{host[0]} {host[1]} {host[2]} {host[7]}')
";

/// The repair the refusal of an `out` buffer parameter names compiles: each
/// thread reads, through the function, only the element it writes.
#[test]
fn the_repair_for_an_out_buffer_parameter_compiles() {
    assert_gpu_wgsl_valid(REPAIRED);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_kernel_reading_the_element_it_writes_through_a_function_writes_the_host_values() {
    assert_runs_with_output(REPAIRED, "2.0 3.0 4.0 5.0");
}

/// A function handing the buffer on to another reaches the second one's
/// reads with the index it passes: the read of `seen[2 * i]` meets only the
/// thread's own write.
#[test]
fn a_buffer_handed_on_with_a_transformed_index_is_proven_through_both_functions() {
    assert_gpu_wgsl_valid(FORWARDED_SCALED);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_buffer_handed_on_with_a_transformed_index_writes_the_host_values() {
    assert_runs_with_output(FORWARDED_SCALED, "2.0 2.0 4.0 8.0");
}

/// A function handing the buffer on to another with the index moved by one
/// reaches the neighbour's element: refused at the call in the kernel.
#[test]
fn a_buffer_handed_on_to_a_neighbour_read_is_refused_at_the_kernel_call() {
    let source = "
use system.collections.array

fn inner(field Array<f32, 4>, at int) f32
    field[at]

fn outer(field Array<f32, 4>, at int) f32
    if at < 3
        return inner(field, at + 1)
    return 0.0

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = outer(seen, i)
    let host = seen
    println(f'{host[0]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "seen[i] = outer(seen, i)");
    assert!(
        diagnostic.message.contains("the read 'outer(seen, i)'")
            && diagnostic.message.contains("thread (i = "),
        "{}",
        diagnostic.message
    );
}

/// A read in the function through an index the proof cannot follow (a
/// division) is a read at no index: refused beside the kernel's write.
#[test]
fn a_function_reading_a_written_buffer_at_an_index_the_proof_cannot_follow_is_refused() {
    let source = "
use system.collections.array

fn half(field Array<f32, 4>, at int) f32
    field[at / 2]

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = half(seen, i)
    let host = seen
    println(f'{host[0]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "seen[i] = half(seen, i)");
    assert!(
        diagnostic.message.contains("not an affine form"),
        "{}",
        diagnostic.message
    );
}

/// A function the walk cannot see through, one calling itself, reads the
/// buffer at no index: refused beside the kernel's write, never accepted.
#[test]
fn a_recursive_function_reading_a_written_buffer_is_refused_as_a_race() {
    let source = "
use system.collections.array

fn walk(field Array<f32, 4>, at int) f32
    if at <= 0
        return field[0]
    return walk(field, at - 1)

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = walk(seen, i)
    let host = seen
    println(f'{host[0]}')
";
    assert_refused_at(source, "MER_TAR_005", "seen[i] = walk(seen, i)");
}

/// A function reading the neighbour of the element the kernel writes is
/// refused at the call, naming the two threads that meet.
#[test]
fn a_buffer_the_kernel_writes_handed_to_a_function_is_refused_as_a_race() {
    let source = "
use system.collections.array

fn left(field Array<f32, 4>, at int) f32
    if at > 0
        return field[at - 1]
    return 0.0

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = left(seen, i)
    let host = seen
    println(f'{host[0]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "seen[i] = left(seen, i)");
    assert!(
        diagnostic.message.contains("gpu buffer 'seen'")
            && diagnostic.message.contains("the read 'left(seen, i)'")
            && diagnostic.message.contains("thread (i = "),
        "{}",
        diagnostic.message
    );
}

/// An array the kernel holds itself is no buffer: passing it to a function
/// is refused as before.
#[test]
fn an_array_a_kernel_holds_itself_passed_to_a_function_is_refused() {
    let source = "
use system.collections.array

fn sample(field Array<f32, 4>, at int) f32
    field[at] * 2.0

fn main()
    gpu var dst Array<f32, 4> = [0.0, 0.0, 0.0, 0.0]
    gpu forall i in 0..4
        let held Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
        dst[i] = sample(held, i)
    let host = dst
    println(f'{host[0]}')
";
    let diagnostic = assert_refused_at(source, "MER_TAR_008", "sample(held, i)");
    assert!(
        diagnostic.message.contains("[f32; 4]"),
        "{}",
        diagnostic.message
    );
}

/// The kernel reading the element it writes through `next`, declared after
/// the function holding the kernel: the race check walks the body of a
/// function wherever it is declared.
#[test]
fn a_function_declared_after_the_kernel_is_walked_for_its_reads() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = next(seen, i)
    let host = seen
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')

fn next(field Array<f32, 4>, at int) f32
    field[at] + 1.0
",
    );
}

/// A buffer handed on through two functions both declared after the kernel:
/// the call inside the first is followed into the second.
#[test]
fn a_buffer_handed_on_through_functions_declared_after_the_kernel_is_proven() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

fn main()
    gpu var seen Array<f32, 8> = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
    gpu forall i in 0..4
        seen[2 * i] = outer(seen, i)
    let host = seen
    println(f'{host[0]} {host[1]} {host[2]} {host[7]}')

fn outer(field Array<f32, 8>, at int) f32
    inner(field, 2 * at)

fn inner(field Array<f32, 8>, at int) f32
    field[at] + 1.0
",
    );
}

/// A `gpu fn` reading the element it writes through a function declared
/// after it.
#[test]
fn a_gpu_fn_reads_its_buffer_through_a_function_declared_after_it() {
    assert_gpu_wgsl_valid(
        "
use system.collections.array

gpu fn bump(seen out Array<f32, 4>)
    seen[kernel.global_idx.x] = next(seen, kernel.global_idx.x)

fn next(field Array<f32, 4>, at int) f32
    field[at] + 1.0

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    bump(out seen).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let host = seen
    println(f'{host[0]}')
",
    );
}

/// A function declared after the kernel reading the neighbour of the
/// element the kernel writes is refused naming the two threads that meet:
/// its read is followed to its index, not taken as a read at no index.
#[test]
fn a_neighbour_read_in_a_function_declared_after_the_kernel_is_refused() {
    let source = "
use system.collections.array

fn main()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = left(seen, i)
    let host = seen
    println(f'{host[0]}')

fn left(field Array<f32, 4>, at int) f32
    if at > 0
        return field[at - 1]
    return 0.0
";
    let diagnostic = assert_refused_at(source, "MER_TAR_005", "seen[i] = left(seen, i)");
    assert!(
        diagnostic.message.contains("the read 'left(seen, i)'")
            && diagnostic.message.contains("thread (i = "),
        "{}",
        diagnostic.message
    );
}

/// A module whose kernel reads through a function the module declares after
/// the function holding the kernel type-checks.
#[test]
fn a_module_kernel_reads_through_a_function_the_module_declares_later() {
    let main = "use local.helpers.{run}

fn main()
    run()
";
    let helpers = "use system.collections.array

public fn run()
    gpu var seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu forall i in 0..4
        seen[i] = next(seen, i)
    let host = seen
    println(f'{host[0]}')

fn next(field Array<f32, 4>, at int) f32
    field[at] + 1.0
";
    check_project(&[("main.mi", main), ("helpers.mi", helpers)]);
}

/// A buffer handed over by name reaches the same copy of the function as one
/// handed over by position, beside an `out` argument as alone. The order the
/// arguments are written in decides only the order the kernel binds them.
#[test]
fn a_buffer_handed_over_by_name_compiles_to_the_kernel_of_one_handed_by_position() {
    let by_name = SAMPLED.replace("sample(seen, i)", "sample(at: i, field: seen)");
    assert_eq!(compile_to_wgsl(&by_name), compile_to_wgsl(SAMPLED));

    let with_out = |call: &str| {
        format!(
            "
use system.collections.array

fn take(field Array<f32, 4>, at int, into out f32)
    into = field[at]

fn main()
    gpu let seen Array<f32, 4> = [1.0, 2.0, 3.0, 4.0]
    gpu var dst = Array<f32, 4>()
    gpu forall i in 0..4
        take({call})
    let host = dst
    println(f'{{host[0]}}')
"
        )
    };
    assert_eq!(
        compile_to_wgsl(&with_out("field: seen, at: i, into: out dst[i]")),
        compile_to_wgsl(&with_out("seen, i, out dst[i]"))
    );
    let reordered = compile_to_wgsl(&with_out("into: out dst[i], field: seen, at: i"));
    assert!(
        reordered.contains("(*_3) = seen[_checked_index__i32(i32(_2), 4u)];"),
        "{reordered}"
    );
}
