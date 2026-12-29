// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `floor`, `ceil`, `fract`, `sqrt`, `abs`, `min`, `max` and `clamp` on a
//! compiler-known vector.
//!
//! Each applies the scalar function to every component, on the host and in a
//! kernel: the host computes each component as the scalar function computes
//! it, so its values are the device's. `min`, `max` and `clamp` take a vector
//! of the same type or a number, which applies to every component, as the
//! arithmetic operators do. A component the scalar function does not take is
//! refused for the reason the scalar form is.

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

/// The program the report of the missing functions was written with.
#[test]
fn floor_and_clamp_of_a_vector_run_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let place = Vec2<f32>(1.5, -2.5)
    let whole = floor(place)
    let near = clamp(place, 0.0, 1.0)
    println(f\"{whole.x} {near.x}\")
";
    assert_runs_with_output(source, "1.0 1.0");
}

/// `floor`, `ceil`, `fract` and `sqrt` at every width of an `f32` vector.
#[test]
fn rounding_and_root_apply_to_each_component_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let a = floor(Vec2<f32>(1.5, -2.5))
    let b = ceil(Vec3<f32>(1.5, -2.5, 3.0))
    let c = fract(Vec4<f32>(1.25, -2.75, 3.0, 0.5))
    let d = sqrt(Vec3<f32>(4.0, 9.0, 0.25))
    println(f'{a.x} {a.y}')
    println(f'{b.x} {b.y} {b.z}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
    println(f'{d.x} {d.y} {d.z}')
";
    assert_runs_with_output(
        source,
        "1.0 -3.0\n2.0 -2.0 3.0\n0.25 0.25 0.0 0.5\n2.0 3.0 0.5",
    );
}

/// The same functions on vectors of `f64` and of the inferred `float`.
#[test]
fn rounding_and_root_apply_to_wide_float_components_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let a = floor(Vec4<f64>(1.5, -2.5, 3.0, -0.5))
    let b = ceil(Vec2<float>(1.5, -2.5))
    let c = fract(Vec3<f64>(1.25, -2.75, 3.0))
    let d = sqrt(Vec2<float>(16.0, 2.25))
    println(f'{a.x} {a.y} {a.z} {a.w}')
    println(f'{b.x} {b.y}')
    println(f'{c.x} {c.y} {c.z}')
    println(f'{d.x} {d.y}')
";
    assert_runs_with_output(
        source,
        "1.0 -3.0 3.0 -1.0\n2.0 -2.0\n0.25 0.25 0.0\n4.0 1.5",
    );
}

/// `abs`, `min`, `max` and `clamp` of vectors of one type.
#[test]
fn abs_min_max_and_clamp_of_vectors_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let a = abs(Vec3<f32>(-1.5, 2.0, -0.0))
    let b = min(Vec2<f32>(1.0, 5.0), Vec2<f32>(3.0, 2.0))
    let c = max(Vec4<f32>(1.0, 5.0, -1.0, 0.0), Vec4<f32>(3.0, 2.0, -2.0, 0.5))
    let d = clamp(Vec3<f32>(-1.0, 0.5, 9.0), Vec3<f32>(0.0, 0.0, 0.0), Vec3<f32>(1.0, 1.0, 2.0))
    let e = abs(Vec2<f64>(-3.25, 4.0))
    println(f'{a.x} {a.y} {a.z}')
    println(f'{b.x} {b.y}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
    println(f'{d.x} {d.y} {d.z}')
    println(f'{e.x} {e.y}')
";
    assert_runs_with_output(
        source,
        "1.5 2.0 0.0\n1.0 2.0\n3.0 5.0 -1.0 0.5\n0.0 0.5 2.0\n3.25 4.0",
    );
}

/// A number given to `min`, `max` or `clamp` beside a vector applies to every
/// component, on either side of `min` and `max`, an integer literal included.
#[test]
fn a_number_bound_applies_to_every_component_on_the_host() {
    let (program, expected) = printing(&[
        ("clamp(Vec3<f32>(-1.0, 0.5, 9.0), 0.0, 1.0).x", "0.0"),
        ("clamp(Vec3<f32>(-1.0, 0.5, 9.0), 0.0, 1.0).z", "1.0"),
        ("clamp(Vec4<f32>(-1.0, 0.5, 9.0, 2.0), 0, 2).w", "2.0"),
        ("min(Vec2<f32>(1.0, 5.0), 2.0).y", "2.0"),
        ("max(Vec2<f32>(1.0, 5.0), 2.0).x", "2.0"),
        ("max(0.0, Vec3<f32>(-1.0, 3.0, -2.0)).y", "3.0"),
        ("min(0, Vec3<f32>(-1.0, 3.0, -2.0)).z", "-2.0"),
    ]);
    assert_runs_with_output(&program, &expected);
}

/// `abs`, `min`, `max` and `clamp` take integers as their scalar forms do, so
/// they take vectors of integers too.
#[test]
fn abs_min_max_and_clamp_of_integer_vectors_on_the_host() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let a = abs(Vec3<i32>(-3, 4, 0))
    let b = min(Vec2<int>(7, -2), Vec2<int>(3, 5))
    let c = max(Vec4<u32>(1, 9, 3, 4), 5)
    let d = clamp(Vec3<i64>(-10, 5, 99), 0, 50)
    println(f'{a.x} {a.y} {a.z}')
    println(f'{b.x} {b.y}')
    println(f'{c.x} {c.y} {c.z} {c.w}')
    println(f'{d.x} {d.y} {d.z}')
";
    assert_runs_with_output(source, "3 4 0\n3 -2\n5 9 5 5\n0 5 50");
}

/// A negative component's root is what the scalar `sqrt` of it is.
#[test]
fn root_of_a_negative_component_is_the_scalar_root() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let negative f32 = -4.0
    let v = sqrt(Vec2<f32>(4.0, negative))
    let component = f'{v.y}'
    let scalar = f'{sqrt(negative)}'
    println(f'{v.x} {component == scalar}')
";
    assert_runs_with_output(source, "2.0 true");
}

/// The functions reached through a module alias are the same functions.
#[test]
fn functions_reached_through_a_module_alias_apply_to_each_component() {
    let source = "
use system.gpu.vector
use system.math as M

fn main()
    let a = M.floor(Vec2<f32>(1.5, -2.5))
    let b = M.clamp(Vec2<f32>(1.5, -2.5), 0.0, 1.0)
    let c = M.max(Vec2<i32>(1, -2), 0)
    println(f'{a.x} {a.y} {b.x} {b.y} {c.x} {c.y}')
";
    assert_runs_with_output(source, "1.0 -3.0 1.0 0.0 1 0");
}

/// `floor`, `ceil`, `fract` and `sqrt` take no integer, so they take no
/// vector of integers, refused as the scalar form refuses an integer.
#[test]
fn rounding_and_root_refuse_an_integer_vector() {
    for function in ["floor", "ceil", "fract", "sqrt"] {
        let source = format!(
            "
use system.gpu.vector
use system.math

fn main()
    let v = {function}(Vec2<i32>(1, 2))
    println(f'{{v.x}}')
"
        );
        assert_compiler_error(&source, "is not one of the types");
    }
}

/// A vector of `bool` is no vector a function takes: it is refused where it
/// is written.
#[test]
fn a_bool_vector_is_refused() {
    let source = "
use system.gpu.vector
use system.math

fn main()
    let v = abs(Vec2<bool>(true, false))
    println(f'{v.x}')
";
    assert_compiler_error(source, "Vec2<bool>");
}

/// A bound that is neither a number nor the vector's type has no meaning.
#[test]
fn min_max_and_clamp_refuse_a_bound_of_another_type() {
    for call in [
        "clamp(Vec2<f32>(1.0, 2.0), \"low\", 1.0)",
        "clamp(Vec2<f32>(1.0, 2.0), 0.0, Vec3<f32>(1.0, 1.0, 1.0))",
        "min(Vec2<f32>(1.0, 2.0), Vec2<f64>(0.0, 0.0))",
        "max(true, Vec2<f32>(1.0, 2.0))",
    ] {
        let function = call.split('(').next().unwrap_or_default();
        let source = format!(
            "
use system.gpu.vector
use system.math

fn main()
    let v = {call}
    println(f'{{v.x}}')
"
        );
        assert_compiler_error(&source, &format!("{function} expects"));
    }
}

/// A kernel applying every function to float vectors at every width.
const FLOAT_KERNEL: &str = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn shade(p Vec3<f32>, q Vec4<f32>) f32
    let a = floor(Vec2<f32>(p.x, p.y))
    let b = ceil(p)
    let c = fract(q)
    let d = sqrt(abs(p))
    let e = min(p, Vec3<f32>(1.0, 1.0, 1.0))
    let f = max(0.0, q)
    let g = clamp(p, -1.0, 1.0)
    let h = clamp(q, Vec4<f32>(0.0, 0.0, 0.0, 0.0), Vec4<f32>(0.5, 0.5, 0.5, 0.5))
    let i = min(Vec2<f32>(p.x, p.y), 0.25)
    a.x + a.y + b.x + b.z + c.y + c.w + d.x + d.z + e.x + e.y + f.x + f.y + g.y + g.z + h.x + h.w + i.x + i.y

fn rounded(x f32) int
    round(x * 1000.0) as int

fn main()
    let host = shade(Vec3<f32>(1.5, -2.5, 4.0), Vec4<f32>(-1.25, 0.75, 2.5, 0.25))
    gpu var dst = Array<f32, 1>()
    gpu forall i in 0..1
        dst[i] = shade(Vec3<f32>(1.5, -2.5, 4.0), Vec4<f32>(-1.25, 0.75, 2.5, 0.25))
    let device = dst
    println(f'{rounded(host)} {rounded(device[0])}')
";

#[test]
fn kernel_math_on_float_vectors_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(FLOAT_KERNEL);
}

/// The host half of [`FLOAT_KERNEL`], which needs no adapter.
///
/// a = (1, -3), b = (2, -2, 4), c = (0.75, 0.75, 0.5, 0.25),
/// d = (1.2247, 1.5811, 2), e = (1, -2.5, 1), f = (0, 0.75, 2.5, 0.25),
/// g = (1, -1, 1), h = (0, 0.5, 0.5, 0.25), i = (0.25, -2.5), so the sum
/// is -2 + 6 + 1 + 3.2247 - 1.5 + 0.75 + 0 + 0.25 - 2.25 = 5.4747.
#[test]
fn kernel_math_on_float_vectors_runs_on_the_host() {
    let host_only = FLOAT_KERNEL.replace(
        "    gpu var dst = Array<f32, 1>()
    gpu forall i in 0..1
        dst[i] = shade(Vec3<f32>(1.5, -2.5, 4.0), Vec4<f32>(-1.25, 0.75, 2.5, 0.25))
    let device = dst
    println(f'{rounded(host)} {rounded(device[0])}')",
        "    println(f'{rounded(host)}')",
    );
    assert_runs_with_output(&host_only, "5475");
}

/// The kernel computes the host's value through the same function.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_math_on_float_vectors_gives_the_host_value() {
    assert_gpu_runs_with_output(FLOAT_KERNEL, "5475 5475");
}

/// A kernel's `abs`, `min`, `max` and `clamp` of integer vectors, each
/// component computed as the scalar is.
const INTEGER_KERNEL: &str = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn mixed(v Vec3<i32>) i32
    let a = abs(v)
    let b = min(v, Vec3<i32>(0, 0, 0))
    let c = max(v, 1)
    let d = clamp(v, -2, 2)
    let e = clamp(Vec2<u32>(3, 9), Vec2<u32>(4, 4), Vec2<u32>(8, 8))
    a.x + a.y + b.y + c.x + c.z + d.y + d.z + (e.x + e.y) as i32

fn main()
    gpu var dst = Array<i32, 2>()
    gpu forall i in 0..2
        dst[i] = mixed(Vec3<i32>(-5 + i as i32, 7, -1))
    let device = dst
    println(f'{device[0]} {device[1]} {mixed(Vec3<i32>(-5, 7, -1))} {mixed(Vec3<i32>(-4, 7, -1))}')
";

#[test]
fn kernel_math_on_integer_vectors_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(INTEGER_KERNEL);
}

/// For (-5, 7, -1): a = (5, 7, 1), b = (-5, 0, -1), c = (1, 7, 1),
/// d = (-2, 2, -1), e = (4, 8): 5 + 7 + 0 + 1 + 1 + 2 - 1 + 12 = 27.
/// For (-4, 7, -1) the same sum with a.x = 4: 26.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_math_on_integer_vectors_gives_the_host_value() {
    assert_gpu_runs_with_output(INTEGER_KERNEL, "27 26 27 26");
}

/// The host half of [`INTEGER_KERNEL`], which needs no adapter.
#[test]
fn kernel_math_on_integer_vectors_runs_on_the_host() {
    let host_only = INTEGER_KERNEL.replace(
        "    gpu var dst = Array<i32, 2>()
    gpu forall i in 0..2
        dst[i] = mixed(Vec3<i32>(-5 + i as i32, 7, -1))
    let device = dst
    println(f'{device[0]} {device[1]} {mixed(Vec3<i32>(-5, 7, -1))} {mixed(Vec3<i32>(-4, 7, -1))}')",
        "    println(f'{mixed(Vec3<i32>(-5, 7, -1))} {mixed(Vec3<i32>(-4, 7, -1))}')",
    );
    assert_runs_with_output(&host_only, "27 26");
}

/// The functions written in the kernel body itself, which computes a float
/// vector whole: a number beside it in `min`, `max` or `clamp` is gathered
/// into a vector first, since WGSL takes none there.
const WHOLE_VECTOR_KERNEL: &str = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn main()
    gpu var dst = Array<f32, 2>()
    gpu forall i in 0..2
        let p = Vec3<f32>(1.5, -2.5, 4.0 + i as f32)
        let q = Vec4<f32>(-1.25, 0.75, 2.5, 0.25)
        let a = floor(p) + ceil(p) + fract(p)
        let b = sqrt(abs(p))
        let c = clamp(p, -1.0, 1.0)
        let e = clamp(q, Vec4<f32>(0.0, 0.0, 0.0, 0.0), Vec4<f32>(0.5, 0.5, 0.5, 0.5))
        let d = min(p, 0.5) + max(0.0, p) + min(p, p) + max(p, Vec3<f32>(2.0, 2.0, 2.0))
        dst[i] = a.x + a.y + a.z + b.z + c.x + c.y + e.w + d.y + d.z
    let device = dst
    println(f'{round(device[0] * 1000.0) as int} {round(device[1] * 1000.0) as int}')
";

#[test]
fn kernel_body_math_on_float_vectors_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(WHOLE_VECTOR_KERNEL);
}

/// For z = 4: a = (3.5, -4.5, 8), b.z = 2, c = (1, -1, 1), e.w = 0.25,
/// d = (_, -3, 12.5), so 18.75; for z = 5: a.z = 10, b.z = sqrt(5) and
/// d.z = 15.5, so 23.986.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn kernel_body_math_on_float_vectors_gives_the_host_value() {
    assert_gpu_runs_with_output(WHOLE_VECTOR_KERNEL, "18750 23986");
}

/// The host computes [`WHOLE_VECTOR_KERNEL`]'s expressions to the same values.
#[test]
fn kernel_body_math_on_float_vectors_runs_on_the_host() {
    let host_only = WHOLE_VECTOR_KERNEL
        .replace(
            "    gpu var dst = Array<f32, 2>()\n",
            "    var dst = Array<f32, 2>()\n",
        )
        .replace("    gpu forall i in 0..2\n", "    for i in 0..2\n");
    assert_runs_with_output(&host_only, "18750 23986");
}
