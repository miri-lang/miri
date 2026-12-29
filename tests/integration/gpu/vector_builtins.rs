// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The vector builtins `dot`, `length`, `normalize`, `cross`, `reflect` and
//! `mix` on the host.
//!
//! Every call the type checker accepts runs wherever it is written: in `main`,
//! in a function both `main` and a kernel call, and in a module a web build
//! compiles for its host as well as for its kernels. Each is computed over the
//! vector's components by the formula WGSL gives the builtin, so the host's
//! values are the device's, to float rounding.

use super::bundle_validation::{build_project_bundle, read_manifest, validate_wgsl};
use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use super::utils::*;

/// The program printing each expression of `calls` on a line of its own.
fn printing(calls: &[(&str, &str)]) -> (String, String) {
    let lines = calls
        .iter()
        .map(|(call, _)| format!("    println(f'{{{call}}}')"))
        .collect::<Vec<_>>()
        .join("\n");
    let program = format!("use system.gpu.vector\nuse system.math\n\nfn main()\n{lines}\n");
    let expected = calls
        .iter()
        .map(|(_, value)| *value)
        .collect::<Vec<_>>()
        .join("\n");
    (program, expected)
}

/// `dot` sums the products of the components at each width.
#[test]
fn dot_sums_component_products_on_the_host() {
    let (program, expected) = printing(&[
        ("dot(Vec2<f32>(1.0, 2.0), Vec2<f32>(3.0, 4.0))", "11.0"),
        (
            "dot(Vec3<f32>(1.0, 1.0, 1.0), Vec3<f32>(3.0, 1.0, 1.0))",
            "5.0",
        ),
        (
            "dot(Vec4<f32>(1.0, 2.0, 3.0, 4.0), Vec4<f32>(5.0, 6.0, 7.0, 8.0))",
            "70.0",
        ),
    ]);
    assert_runs_with_output(&program, &expected);
}

/// `length` is the square root of the vector's dot product with itself.
#[test]
fn length_is_the_root_of_the_squared_components_on_the_host() {
    let (program, expected) = printing(&[
        ("length(Vec2<f32>(3.0, 4.0))", "5.0"),
        ("length(Vec3<f32>(2.0, 3.0, 6.0))", "7.0"),
        ("length(Vec4<f32>(1.0, 1.0, 1.0, 1.0))", "2.0"),
    ]);
    assert_runs_with_output(&program, &expected);
}

/// `normalize` divides each component by the vector's length.
#[test]
fn normalize_divides_by_the_length_on_the_host() {
    let source = "
use system.gpu.vector

fn main()
    let a = normalize(Vec2<f32>(3.0, 4.0))
    let b = normalize(Vec3<f32>(0.0, 0.0, 5.0))
    let c = normalize(Vec4<f32>(2.0, 0.0, 0.0, 0.0))
    println(f'{a.x} {a.y}')
    println(f'{b.x} {b.y} {b.z}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
";
    assert_runs_with_output(source, "0.6 0.8\n0.0 0.0 1.0\n1.0 0.0 0.0 0.0");
}

/// `cross` of two `Vec3`s, at every component the checker accepts it for.
#[test]
fn cross_of_three_component_vectors_on_the_host() {
    let source = "
use system.gpu.vector

fn main()
    let a = cross(Vec3<f32>(1.0, 0.0, 0.0), Vec3<f32>(0.0, 1.0, 0.0))
    let b = cross(Vec3<f32>(2.0, 3.0, 4.0), Vec3<f32>(5.0, 6.0, 7.0))
    let c = cross(Vec3<f64>(2.0, 3.0, 4.0), Vec3<f64>(5.0, 6.0, 7.0))
    let d = cross(Vec3<i32>(2, 3, 4), Vec3<i32>(5, 6, 7))
    println(f'{a.x} {a.y} {a.z}')
    println(f'{b.x} {b.y} {b.z}')
    println(f'{c.x} {c.y} {c.z}')
    println(f'{d.x} {d.y} {d.z}')
";
    assert_runs_with_output(source, "0.0 0.0 1.0\n-3.0 6.0 -3.0\n-3.0 6.0 -3.0\n-3 6 -3");
}

/// `cross` of integer vectors computes each component as the scalar does,
/// so a product past the component's range stops the program.
#[test]
fn cross_of_integer_vectors_traps_on_overflow() {
    let source = "
use system.gpu.vector

fn main()
    let big = 2000000000 as i32
    let c = cross(Vec3<i32>(0, big, 0), Vec3<i32>(0, 0, big))
    println(f'{c.x}')
";
    assert_runtime_error(source, "integer overflow");
}

/// `reflect(e1, e2)` is `e1 - 2 * dot(e2, e1) * e2`.
#[test]
fn reflect_mirrors_across_the_normal_on_the_host() {
    let source = "
use system.gpu.vector

fn main()
    let a = reflect(Vec2<f32>(1.0, -1.0), Vec2<f32>(0.0, 1.0))
    let b = reflect(Vec3<f32>(1.0, -1.0, 0.0), Vec3<f32>(0.0, 1.0, 0.0))
    let c = reflect(Vec4<f32>(1.0, 2.0, 3.0, 4.0), Vec4<f32>(0.0, 0.0, 0.0, 1.0))
    println(f'{a.x} {a.y}')
    println(f'{b.x} {b.y} {b.z}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
";
    assert_runs_with_output(source, "1.0 1.0\n1.0 1.0 0.0\n1.0 2.0 3.0 -4.0");
}

/// `mix` blends each component by a scalar weight or by the weight vector's
/// component at its index.
#[test]
fn mix_blends_by_a_scalar_or_a_vector_weight_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let t f32 = 0.5
    let a = mix(Vec2<f32>(0.0, 2.0), Vec2<f32>(4.0, 6.0), 0.25)
    let b = mix(Vec3<f32>(0.0, 0.0, 0.0), Vec3<f32>(4.0, 8.0, 12.0), Vec3<f32>(0.5, 0.25, 1.0))
    let c = mix(Vec4<f32>(0.0, 0.0, 0.0, 0.0), Vec4<f32>(2.0, 4.0, 6.0, 8.0), t)
    println(f'{a.x} {a.y}')
    println(f'{b.x} {b.y} {b.z}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
";
    assert_runs_with_output(source, "1.0 3.0\n2.0 2.0 12.0\n1.0 2.0 3.0 4.0");
}

/// Every builtin the checker accepts, at every width it accepts, compiles
/// and runs on the host: none is left for code generation to refuse.
#[test]
fn every_vector_builtin_runs_on_the_host_at_every_width() {
    let widths = [
        (
            ("Vec2<f32>(1.0, 2.0)", "Vec2<f32>(3.0, 4.0)"),
            ["11.0", "2.236068", "0.4472136", "-65.0", "2.0", "7.0"],
        ),
        (
            ("Vec3<f32>(1.0, 2.0, 2.0)", "Vec3<f32>(0.0, 1.0, 0.0)"),
            ["2.0", "3.0", "0.33333334", "1.0", "0.5", "1.0"],
        ),
        (
            (
                "Vec4<f32>(1.0, 2.0, 2.0, 4.0)",
                "Vec4<f32>(0.0, 1.0, 0.0, 0.0)",
            ),
            ["2.0", "5.0", "0.2", "1.0", "0.5", "1.0"],
        ),
    ];
    let mut calls = Vec::new();
    for ((a, b), expected) in widths {
        let written = [
            format!("dot({a}, {b})"),
            format!("length({a})"),
            format!("normalize({a}).x"),
            format!("reflect({a}, {b}).x"),
            format!("mix({a}, {b}, 0.5).x"),
            format!("mix({a}, {b}, {b}).x"),
        ];
        calls.extend(written.into_iter().zip(expected));
    }
    let cross = "cross(Vec3<f32>(1.0, 0.0, 0.0), Vec3<f32>(0.0, 1.0, 0.0)).z";
    calls.push((cross.to_string(), "1.0"));
    let pairs: Vec<(&str, &str)> = calls
        .iter()
        .map(|(call, value)| (call.as_str(), *value))
        .collect();
    let (program, output) = printing(&pairs);
    assert_runs_with_output(&program, &output);
}

/// A function using every builtin, called from `main` and from a kernel.
const SHARED_SHADING: &str = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn shade(a Vec3<f32>, b Vec3<f32>) f32
    let n = normalize(b)
    let r = reflect(a, n)
    let c = cross(a, b)
    let m = mix(a, b, 0.25)
    dot(a, b) + length(a) + n.z + r.y + c.x + m.z

fn rounded(x f32) int
    round(x * 1000.0) as int

fn main()
    let a = Vec3<f32>(1.0, 2.0, 2.0)
    let b = Vec3<f32>(0.0, 3.0, 4.0)
    let host = shade(a, b)
    gpu var dst = Array<f32, 1>()
    gpu forall i in 0..1
        dst[i] = shade(Vec3<f32>(1.0, 2.0, 2.0), Vec3<f32>(0.0, 3.0, 4.0))
    let device = dst
    println(f'{rounded(host)} {rounded(device[0])}')
";

/// The function's device copy validates as WGSL.
#[test]
fn shared_function_using_vector_builtins_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(SHARED_SHADING);
}

/// `main` and the kernel compute the same value through the same function.
///
/// dot = 14, length = 3, n = (0, 0.6, 0.8), r = a - 2 * 2.8 * n = (1, -1.36, -2.48),
/// c = (2, -4, 3), m = (0.75, 2.25, 2.5): 14 + 3 + 0.8 - 1.36 + 2 + 2.5 = 20.94.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn shared_function_using_vector_builtins_gives_the_host_value_on_the_device() {
    assert_gpu_runs_with_output(SHARED_SHADING, "20940 20940");
}

/// The host half of [`SHARED_SHADING`], which needs no adapter.
#[test]
fn shared_function_using_vector_builtins_runs_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn shade(a Vec3<f32>, b Vec3<f32>) f32
    let n = normalize(b)
    let r = reflect(a, n)
    let c = cross(a, b)
    let m = mix(a, b, 0.25)
    dot(a, b) + length(a) + n.z + r.y + c.x + m.z

fn main()
    let host = shade(Vec3<f32>(1.0, 2.0, 2.0), Vec3<f32>(0.0, 3.0, 4.0))
    println(f'{round(host * 1000.0) as int}')
";
    assert_runs_with_output(source, "20940");
}

/// A module whose function blends colours with `mix`, which a frame pass calls.
const COLOURS: (&str, &str) = (
    "colours.mi",
    "use system.gpu.vector
use system.math

public fn blend(a Vec3<f32>, b Vec3<f32>, t f32) Vec3<f32>
    mix(a, b, t)
",
);

/// A web build compiles the module for its host as well as for the kernel.
#[test]
fn imported_function_using_mix_builds_for_the_web() {
    let main = "
use system.gpu
use system.gpu.vector
use system.collections.array
use local.colours.{blend}

gpu var out = Array<f32, 4>()

gpu frame
    forall i in 0..4
        let c = blend(Vec3<f32>(0.0, 0.0, 0.0), Vec3<f32>(1.0, 2.0, 4.0), 0.5)
        out[i] = c.x + c.y + c.z
";
    let manifest = read_manifest(&build_project_bundle(main, &[COLOURS]));
    let passes = manifest["framePasses"]
        .as_array()
        .expect("the program declares a frame pass");
    assert!(!passes.is_empty(), "the bundle has a frame pass");
    for pass in passes {
        let wgsl = pass["wgsl"].as_str().expect("wgsl is text");
        assert!(wgsl.contains("fn "), "{wgsl}");
        validate_wgsl(wgsl);
    }
}

/// The same module's function runs on the host of a native program.
#[test]
fn imported_function_using_mix_runs_on_the_host() {
    let main = "
use system.gpu.vector
use local.colours.{blend}

fn main()
    let c = blend(Vec3<f32>(0.0, 0.0, 0.0), Vec3<f32>(1.0, 2.0, 4.0), 0.5)
    println(f'{c.x} {c.y} {c.z}')
";
    assert_project_runs_with_output(&[("main.mi", main), COLOURS], "0.5 1.0 2.0");
}

/// A weight that is neither a number nor the blended vector's type has no
/// meaning, and is refused where it is written.
#[test]
fn mix_refuses_a_weight_that_is_no_number_or_matching_vector() {
    for weight in [
        "\"half\"",
        "true",
        "Vec2<f32>(0.5, 0.5)",
        "Vec3<f64>(0.5, 0.5, 0.5)",
    ] {
        let source = format!(
            "
use system.gpu.vector
use system.math

fn main()
    let m = mix(Vec3<f32>(0.0, 0.0, 0.0), Vec3<f32>(1.0, 1.0, 1.0), {weight})
    println(f'{{m.x}}')
"
        );
        assert_compiler_error(&source, "mix expects");
    }
}

/// A kernel's `cross` of integer vectors, which WGSL's `cross` does not take,
/// is computed over the components as the host computes it.
const INTEGER_CROSS_KERNEL: &str = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var dst = Array<i32, 2>()
    gpu forall i in 0..2
        let c = cross(Vec3<i32>(2, 3, 4), Vec3<i32>(5, 6, 7 + i as i32))
        dst[i] = c.x * 100 + c.z
    let host = dst
    let here = cross(Vec3<i32>(2, 3, 4), Vec3<i32>(5, 6, 8))
    println(f'{host[0]} {host[1]} {here.x * 100 + here.z}')
";

#[test]
fn kernel_cross_of_integer_vectors_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(INTEGER_CROSS_KERNEL);
}

/// cross((2, 3, 4), (5, 6, 7)) = (-3, 6, -3) and with 8 for 7 = (0, 4, -3).
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_cross_of_integer_vectors_gives_the_host_value() {
    assert_gpu_runs_with_output(INTEGER_CROSS_KERNEL, "-303 -3 -3");
}
