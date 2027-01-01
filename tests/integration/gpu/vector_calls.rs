// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Vectors crossing the call boundary of a function a kernel calls.
//!
//! A vector whose component is a device lane type (`f32`, `i32`, `u32`, and
//! the inferred `int` and `float`) is a value device code holds, so a function
//! a kernel calls takes one as a parameter, writes one through an `out`
//! parameter and returns one, as WGSL passes and returns a `vecN<T>` by value.
//! Each position is checked three ways: the native kernel module validates,
//! the values the device computes are the host's, and the web bundle's kernel
//! module validates. A vector of a component with no device lane stays a host
//! value and is refused where the kernel calls the function.

use super::bundle_validation::{build_bundle_to_tempdir, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use super::utils::*;

/// A vector parameter: `weigh(v)` reads every component of `v`.
const PARAMETER: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn weigh(v Vec3<f32>) f32
    v.x * 2.0 + v.y * 4.0 + v.z

fn count(v Vec2<i32>, w Vec4<u32>) i32
    v.x * 10 + v.y + (w.x + w.y + w.z + w.w) as i32

fn main()
    gpu var dst = Array<f32, 4>()
    gpu var ints = Array<i32, 4>()
    gpu forall i in 0..4
        dst[i] = weigh(Vec3<f32>(1.0, 0.5, i as f32))
        ints[i] = count(Vec2<i32>(i as i32, 1), Vec4<u32>(1, 2, 3, i as u32))
    let host = dst
    let counted = ints
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {counted[0]} {counted[3]}')
";

/// A vector result: `spread(x)` builds and returns a vector.
const RESULT: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn spread(x f32) Vec3<f32>
    Vec3<f32>(x, x * 2.0, x * 3.0)

fn pair(x i32) Vec2<i32>
    return Vec2<i32>(x, -x)

fn main()
    gpu var dst = Array<f32, 4>()
    gpu var ints = Array<i32, 4>()
    gpu forall i in 0..4
        let v = spread(i as f32)
        dst[i] = v.x + v.y + v.z
        let p = pair(i as i32)
        ints[i] = p.x * 10 + p.y
    let host = dst
    let paired = ints
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {paired[1]} {paired[3]}')
";

/// A vector `out` parameter: `fill` overwrites it, `nudge` reads and writes it.
const OUT_PARAMETER: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn fill(x f32, v out Vec2<f32>)
    v = Vec2<f32>(x, x + 1.0)

fn nudge(v out Vec4<u32>)
    v = Vec4<u32>(v.w, v.z, v.y, v.x + 1)

fn main()
    gpu var dst = Array<f32, 4>()
    gpu var words = Array<u32, 4>()
    gpu forall i in 0..4
        var v = Vec2<f32>(0.0, 0.0)
        fill(i as f32, out v)
        dst[i] = v.x * v.y
        var w = Vec4<u32>(i as u32, 0, 0, 7)
        nudge(out w)
        words[i] = w.x * 10 + w.w
    let host = dst
    let nudged = words
    println(f'{host[0]} {host[1]} {host[2]} {host[3]} {nudged[0]} {nudged[2]}')
";

/// A function a kernel calls handing a vector to, and taking one back from,
/// another such function.
const NESTED_CALL: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn reverse(v Vec3<f32>) Vec3<f32>
    Vec3<f32>(v.z, v.y, v.x)

fn digits(v Vec3<f32>) f32
    let r = reverse(v)
    r.x * 100.0 + r.y * 10.0 + r.z

fn main()
    gpu var dst = Array<f32, 4>()
    gpu forall i in 0..4
        dst[i] = digits(Vec3<f32>(1.0, 2.0, i as f32))
    let host = dst
    println(f'{host[0]} {host[1]} {host[2]} {host[3]}')
";

/// Vectors of the inferred `int` and `float`, which the device holds in its
/// `i32` and `f32` lanes, as a result and as an `out` parameter.
const INFERRED_LANES: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn halve(v Vec2<float>) Vec2<float>
    Vec2<float>(v.x / 2.0, v.y / 2.0)

fn tally(v out Vec3<int>)
    v = Vec3<int>(v.x + 1, v.y + 2, v.z + 3)

fn main()
    gpu var dst = Array<f32, 4>()
    gpu var ints = Array<int, 4>()
    gpu forall i in 0..4
        let h = halve(Vec2<float>(i as float, 4.0))
        dst[i] = (h.x + h.y) as f32
        var t = Vec3<int>(i, 0, 0)
        tally(out t)
        ints[i] = t.x + t.y + t.z
    let host = dst
    let tallied = ints
    println(f'{host[1]} {host[3]} {tallied[0]} {tallied[3]}')
";

/// The web bundle of `source` carries kernel modules that validate and that
/// declare the helper `helper` it calls.
fn assert_web_kernels_valid(source: &str, helper: &str) {
    let manifest = read_manifest(&build_bundle_to_tempdir(source));
    let seeds = manifest["seed"].as_array().expect("seed is an array");
    assert!(!seeds.is_empty(), "the bundle has a seed kernel");
    for kernel in seeds {
        let wgsl = kernel["wgsl"].as_str().expect("wgsl is a string");
        assert!(wgsl.contains(&format!("fn {helper}(")), "{wgsl}");
        validate_wgsl(wgsl);
    }
}

#[test]
fn kernel_helper_with_a_vector_parameter_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(PARAMETER);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_helper_with_a_vector_parameter_computes_the_values() {
    assert_gpu_runs_with_output(PARAMETER, "4.0 5.0 6.0 7.0 7 40");
}

#[test]
fn kernel_helper_with_a_vector_parameter_builds_for_the_web() {
    assert_web_kernels_valid(PARAMETER, "weigh");
}

#[test]
fn kernel_helper_with_a_vector_result_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(RESULT);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_helper_with_a_vector_result_computes_the_values() {
    assert_gpu_runs_with_output(RESULT, "0.0 6.0 12.0 18.0 9 27");
}

#[test]
fn kernel_helper_with_a_vector_result_builds_for_the_web() {
    assert_web_kernels_valid(RESULT, "spread");
}

#[test]
fn kernel_helper_with_a_vector_out_parameter_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(OUT_PARAMETER);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_helper_with_a_vector_out_parameter_computes_the_values() {
    assert_gpu_runs_with_output(OUT_PARAMETER, "0.0 2.0 6.0 12.0 71 73");
}

#[test]
fn kernel_helper_with_a_vector_out_parameter_builds_for_the_web() {
    assert_web_kernels_valid(OUT_PARAMETER, "fill");
}

#[test]
fn kernel_helper_passing_a_vector_to_another_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(NESTED_CALL);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_helper_passing_a_vector_to_another_computes_the_values() {
    assert_gpu_runs_with_output(NESTED_CALL, "21.0 121.0 221.0 321.0");
}

#[test]
fn kernel_helper_passing_a_vector_to_another_builds_for_the_web() {
    assert_web_kernels_valid(NESTED_CALL, "reverse");
}

#[test]
fn kernel_helpers_with_vectors_of_inferred_lanes_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(INFERRED_LANES);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_helpers_with_vectors_of_inferred_lanes_compute_the_values() {
    assert_gpu_runs_with_output(INFERRED_LANES, "2.5 3.5 6 9");
}

/// The host runs the same helpers to the same values the device computes.
#[test]
fn vector_helpers_compute_the_same_values_on_the_host() {
    let source = "
use system.gpu.vector

fn weigh(v Vec3<f32>) f32
    v.x * 2.0 + v.y * 4.0 + v.z

fn spread(x f32) Vec3<f32>
    Vec3<f32>(x, x * 2.0, x * 3.0)

fn fill(x f32, v out Vec2<f32>)
    v = Vec2<f32>(x, x + 1.0)

fn main()
    let s = spread(3.0)
    var v = Vec2<f32>(0.0, 0.0)
    fill(3.0, out v)
    println(f'{weigh(Vec3<f32>(1.0, 0.5, 3.0))} {s.x + s.y + s.z} {v.x * v.y}')
";
    assert_runs_with_output(source, "7.0 18.0 12.0");
}

/// A vector of a component with no device lane is a host value: a kernel
/// calling a function that returns one is refused at the call.
#[test]
fn kernel_helper_returning_a_vector_without_a_device_lane_is_refused() {
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn spread(x f32) Vec3<f64>
    Vec3<f64>(x as f64, 0.0, 0.0)

fn main()
    gpu var dst = Array<f32, 4>()
    gpu forall i in 0..4
        dst[i] = spread(i as f32).x as f32
";
    assert_refused_at(source, "MER_TAR_008", "spread(i as f32)");
    assert_compiler_error(
        source,
        "Function 'spread' returns 'Vec3<f64>' which is not GPU-compatible",
    );
}

/// A parameter of such a vector is refused the same way.
#[test]
fn kernel_helper_taking_a_vector_without_a_device_lane_is_refused() {
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn widest(v Vec2<i64>, x i32) i32
    x

fn main()
    gpu var dst = Array<i32, 4>()
    gpu forall i in 0..4
        dst[i] = widest(Vec2<i64>(1, 2), i as i32)
";
    assert_refused_at(source, "MER_TAR_008", "widest(Vec2<i64>");
    assert_compiler_error(
        source,
        "Function 'widest' parameter 'v' has type 'Vec2<i64>' which is not GPU-compatible",
    );
}

/// A kernel storing `pick(i)`, with `declarations` at the top of the file.
fn kernel_calling_pick(declarations: &str) -> String {
    format!(
        "
use system.gpu.vector
use system.collections.array

{declarations}

fn main()
    gpu var ys = Array<int, 2>()
    gpu forall i in 0..2
        ys[i] = pick(i)
    let h = ys
    println(f'{{h[0]}} {{h[1]}}')
"
    )
}

/// Asserts `source` is refused with MER_TAR_008 at the line holding `marker`,
/// for a value of type `held` in the function `function` a kernel reaches.
fn assert_laneless_vector_refused(source: &str, marker: &str, held: &str, function: &str) {
    let diagnostic = assert_refused_at(source, "MER_TAR_008", marker);
    for part in [
        format!("`{function}` runs on the device"),
        format!("'{held}'"),
    ] {
        assert!(
            diagnostic.message.contains(&part),
            "missing {part}: {}",
            diagnostic.message
        );
    }
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("Vec2<f32>"), "{help}");
}

/// A vector of a component with no device lane is no value device code
/// holds: a function a kernel calls is refused where it binds one.
#[test]
fn a_laneless_vector_bound_in_a_kernel_helper_is_refused_where_it_is_bound() {
    for (bound, held) in [
        ("Vec2<f64>(1.0, 2.0)", "Vec2<f64>"),
        ("Vec3<i64>(1, 2, 3)", "Vec3<i64>"),
        ("Vec4<u64>(1, 2, 3, 4)", "Vec4<u64>"),
    ] {
        let source = kernel_calling_pick(&format!(
            "fn pick(i int) int\n    let v = {bound}\n    (v.x as int) + i"
        ));
        assert_laneless_vector_refused(&source, "let v", held, "pick");
    }
}

/// A vector no binding names is refused at the expression that builds it.
#[test]
fn a_laneless_vector_built_inline_in_a_kernel_helper_is_refused_where_it_is_built() {
    let source = kernel_calling_pick("fn pick(i int) int\n    (Vec2<i64>(1, 2).x as int) + i");
    assert_laneless_vector_refused(&source, "Vec2<i64>(1, 2).x", "Vec2<i64>", "pick");
}

/// A fixed-size array of such vectors is refused the same way.
#[test]
fn an_array_of_laneless_vectors_in_a_kernel_helper_is_refused_where_it_is_bound() {
    let source = kernel_calling_pick(
        "fn pick(i int) int\n    let vs = [Vec2<f64>(1.0, 2.0), Vec2<f64>(3.0, 4.0)]\n    (vs[0].x as int) + i",
    );
    assert_laneless_vector_refused(&source, "let vs", "[Vec2<f64>; 2]", "pick");
}

/// A function the kernel reaches through another is refused in its own body,
/// not at the call that reaches it.
#[test]
fn a_laneless_vector_in_a_nested_kernel_helper_is_refused_where_it_is_bound() {
    let source = kernel_calling_pick(
        "fn inner(i int) int
    let w = Vec2<u64>(1, 2)
    (w.y as int) + i

fn pick(i int) int
    inner(i) + 1",
    );
    assert_laneless_vector_refused(&source, "let w", "Vec2<u64>", "inner");
}

/// A function a `gpu fn` calls holds what a kernel's helper holds.
#[test]
fn a_laneless_vector_in_a_function_a_gpu_fn_calls_is_refused_where_it_is_bound() {
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn pick(i int) int
    let v = Vec2<f64>(1.0, 2.0)
    (v.x as int) + i

gpu fn spread(ys out Array<int, 2>)
    let i = kernel.thread_idx.x as int
    ys[i] = pick(i)

fn main()
    gpu var ys = Array<int, 2>()
    spread(out ys).launch(Dim3(1, 1, 1), Dim3(2, 1, 1))
";
    assert_laneless_vector_refused(source, "let v", "Vec2<f64>", "pick");
}

/// The host alone calling the same function keeps its vector.
#[test]
fn a_laneless_vector_in_a_function_only_the_host_calls_runs() {
    let source = "
use system.gpu.vector

fn pick(i int) int
    let v = Vec2<f64>(1.0, 2.0)
    (v.y as int) + i

fn main()
    println(f'{pick(1)}')
";
    assert_runs_with_output(source, "3");
}

/// A vector of a device lane type bound in a function a kernel calls, and
/// one built inline, stay device values.
const LANE_VECTOR_LOCALS: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn pick(i int) int
    let v = Vec2<int>(i, 10)
    let w = Vec3<f32>(1.0, 2.0, 3.0)
    v.x * v.y + (w.z as int) + (Vec2<u32>(4, 5).y as int)

fn main()
    gpu var ys = Array<int, 4>()
    gpu forall i in 0..4
        ys[i] = pick(i)
    let h = ys
    println(f'{h[0]} {h[1]} {h[2]} {h[3]}')
";

#[test]
fn lane_vector_locals_in_a_kernel_helper_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(LANE_VECTOR_LOCALS);
}

#[test]
fn lane_vector_locals_in_a_kernel_helper_compute_the_values_on_the_host() {
    let host = LANE_VECTOR_LOCALS
        .replace("gpu var ys", "var ys")
        .replace("gpu forall", "for");
    assert_runs_with_output(&host, "8 18 28 38");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn lane_vector_locals_in_a_kernel_helper_compute_the_host_values() {
    assert_gpu_runs_with_output(LANE_VECTOR_LOCALS, "8 18 28 38");
}
