// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Two vectors of one shape and one component type combine with `+`, `-`, `*`
//! and `/` component by component, and the compound assignments `+=`, `-=`,
//! `*=` and `/=` store what the operator yields. On the host a vector is held
//! as its bytes, so the operator runs on each component and allocates
//! nothing; in a kernel WGSL applies it to the whole vector.
//!
//! A pair that does not combine — two shapes, two component types, a vector
//! beside a value that is neither a vector nor a number — is refused with a
//! help that says what does combine.

use super::utils::*;

#[test]
fn vectors_of_one_type_combine_component_by_component() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec3<f32>(8.0, 6.0, 4.0)
    let b = Vec3<f32>(2.0, 3.0, 4.0)
    let s = a + b
    let d = a - b
    let p = a * b
    let q = a / b
    println(f'{s.x} {s.y} {s.z}')
    println(f'{d.x} {d.y} {d.z}')
    println(f'{p.x} {p.y} {p.z}')
    println(f'{q.x} {q.y} {q.z}')
";
    assert_runs_with_output(
        source,
        "10.0 9.0 8.0\n6.0 3.0 0.0\n16.0 18.0 16.0\n4.0 2.0 1.0",
    );
}

#[test]
fn integer_and_wide_vectors_combine_component_by_component() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec2<i32>(7, -3)
    let b = Vec2<i32>(2, 5)
    let c = Vec4<u32>(10, 20, 30, 40)
    let d = Vec4<u32>(1, 2, 3, 4)
    let e = Vec2<f64>(0.5, 1.5)
    let s = a + b
    let m = a * b
    let q = c / d
    let w = e - Vec2<f64>(0.25, 0.5)
    println(f'{s.x} {s.y} {m.x} {m.y}')
    println(f'{q.x} {q.y} {q.z} {q.w}')
    println(f'{w.x} {w.y}')
";
    assert_runs_with_output(source, "9 2 14 -15\n10 10 10 10\n0.25 1.0");
}

#[test]
fn vector_compound_assignments_store_the_combined_vector() {
    let source = "
use system.gpu.vector

fn main()
    var v = Vec3<f32>(1.0, 1.0, 1.0)
    v += Vec3<f32>(5.0, 1.0, 1.0)
    v -= Vec3<f32>(2.0, 0.0, 1.0)
    v *= Vec3<f32>(2.0, 3.0, 4.0)
    v /= Vec3<f32>(4.0, 2.0, 1.0)
    println(f'{v.x} {v.y} {v.z}')
";
    assert_runs_with_output(source, "2.0 3.0 4.0");
}

#[test]
fn vector_compound_assignment_into_a_field_and_an_element() {
    let source = "
use system.gpu.vector

struct Body
    pos Vec2<f32>

fn main()
    var b = Body(pos: Vec2<f32>(1.0, 2.0))
    b.pos += Vec2<f32>(10.0, 20.0)
    var list = [Vec2<i32>(1, 2), Vec2<i32>(3, 4)]
    list[1] *= Vec2<i32>(5, 6)
    println(f'{b.pos.x} {b.pos.y} {list[1].x} {list[1].y} {list[0].x}')
";
    assert_runs_with_output(source, "11.0 22.0 15 24 1");
}

#[test]
fn vector_compound_assignment_with_a_scalar_scales_each_component() {
    let source = "
use system.gpu.vector

fn main()
    var v = Vec3<f32>(1.0, 2.0, 3.0)
    v *= 2.0
    v += 1.0
    println(f'{v.x} {v.y} {v.z}')
";
    assert_runs_with_output(source, "3.0 5.0 7.0");
}

/// The right operand may be any expression of the vector's type: here a call
/// returning one, itself computed with the operators.
#[test]
fn a_vector_plus_a_returned_vector_on_the_host() {
    let source = "
use system.gpu.vector

fn midpoint(a Vec3<f32>, b Vec3<f32>) Vec3<f32>
    return (a + b) * 0.5

fn main()
    var light = Vec3<f32>(1.0, 1.0, 1.0)
    light += Vec3<f32>(5.0, 1.0, 1.0)
    let a = Vec3<f32>(0.0, 2.0, 4.0)
    let b = Vec3<f32>(2.0, 4.0, 8.0)
    light = light + midpoint(a, b)
    println(f'{light.x} {light.y} {light.z}')
";
    assert_runs_with_output(source, "7.0 5.0 8.0");
}

/// Each component is computed as the scalar operator computes it on the
/// host, so a component that overflows its type stops the program.
#[test]
fn an_integer_vector_component_that_overflows_stops_the_program() {
    let source = "
use system.gpu.vector

fn big(n i32) Vec2<i32>
    return Vec2<i32>(n, 0)

fn main()
    let c = big(2147483647) + Vec2<i32>(1, 0)
    println(f'{c.x}')
";
    assert_runtime_error(source, "integer overflow");
}

/// A zero component of an integer divisor stops the program as a zero
/// divisor does.
#[test]
fn an_integer_vector_divided_by_a_zero_component_stops_the_program() {
    let source = "
use system.gpu.vector

fn split(n i32) Vec2<i32>
    return Vec2<i32>(4, n)

fn main()
    let c = Vec2<i32>(8, 8) / split(0)
    println(f'{c.x}')
";
    assert_runtime_error(source, "division by zero");
}

/// The operator reads two held vectors and writes a third, so a loop doing it
/// a thousand times allocates exactly what the same loop does ten times.
#[test]
fn vector_arithmetic_in_a_loop_allocates_nothing() {
    let template = "
use system.gpu.vector

fn main()
    var acc = Vec3<f32>(0.0, 0.0, 0.0)
    let step = Vec3<f32>(1.0, 2.0, 3.0)
    for i in 0..COUNT
        acc = acc + step
        acc -= step * 0.5
        acc *= Vec3<f32>(1.0, 1.0, 1.0)
    let mean = acc / Vec3<f32>(COUNT.0, COUNT.0, COUNT.0)
    println(f'{mean.x} {mean.y} {mean.z}')
";
    let small = template.replace("COUNT", "10");
    let large = template.replace("COUNT", "1000");
    assert_heap_guard_output(&small, "0.5 1.0 1.5");
    assert_heap_guard_output(&large, "0.5 1.0 1.5");
    assert_eq!(
        get_allocation_count_value(&small),
        get_allocation_count_value(&large),
        "vector arithmetic inside the loop allocated"
    );
}

/// The refusal of `source` names `message` and `help`, and never the help
/// that tells a reader to change a declared type to the one it already has.
fn assert_vector_refusal(source: &str, message: &str, help: &str) {
    assert_compiler_error(source, message);
    assert_compiler_error(source, help);
    let output = crate::utils::miri_check(source).output();
    assert!(
        !output.contains("change the type this place declares"),
        "the refusal still carries the conversion help:\n{output}"
    );
}

#[test]
fn vectors_of_two_shapes_are_refused_with_a_help_naming_the_shape() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec3<f32>(1.0, 2.0, 3.0)
    let b = Vec2<f32>(1.0, 2.0)
    let c = a + b
    println(f'{c.x}')
";
    assert_vector_refusal(
        source,
        "Invalid types for arithmetic operation: Vec3<f32> and Vec2<f32>",
        "combines two vectors component by component, so both must be `Vec3<f32>`",
    );
}

#[test]
fn vectors_of_two_component_types_are_refused_in_a_compound_assignment() {
    let source = "
use system.gpu.vector

fn main()
    var a = Vec3<f32>(1.0, 2.0, 3.0)
    a += Vec3<i32>(1, 2, 3)
    println(f'{a.x}')
";
    assert_vector_refusal(
        source,
        "Invalid types for arithmetic operation: Vec3<f32> and Vec3<i32>",
        "combines two vectors component by component, so both must be `Vec3<f32>`",
    );
}

#[test]
fn a_vector_beside_a_bool_is_refused_with_a_help_naming_what_combines() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec2<f32>(1.0, 2.0)
    let flag = true
    let c = a * flag
    println(f'{c.x}')
";
    assert_vector_refusal(
        source,
        "Invalid types for arithmetic operation: Vec2<f32> and bool",
        "a `Vec2<f32>` combines with another `Vec2<f32>`, component by component, or with a number",
    );
}

/// `%` combines a vector with a number only; two vectors of one type are
/// refused with a help that says so, not one naming the type they share.
#[test]
fn the_remainder_of_two_vectors_is_refused_with_a_help_naming_what_combines() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec2<i32>(7, 9)
    let b = Vec2<i32>(2, 4)
    let c = a % b
    println(f'{c.x}')
";
    assert_vector_refusal(
        source,
        "Invalid types for arithmetic operation: Vec2<i32> and Vec2<i32>",
        "`%` takes a vector and a number, applied to every component",
    );
}

#[test]
fn vector_arithmetic_in_a_kernel_emits_valid_wgsl() {
    use super::helpers::assert_gpu_wgsl_valid;
    let source = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn main()
    gpu var r = [0.0, 0.0]
    gpu forall i in 0..2
        var light = Vec3<f32>(1.0, 1.0, 1.0)
        light += Vec3<f32>(5.0, 1.0, 1.0)
        let a = Vec3<f32>(0.0, 2.0, 4.0)
        let b = Vec3<f32>(2.0, 4.0, 8.0)
        light = light + mix(a, b, 0.5)
        light -= a
        light *= b
        light /= Vec3<f32>(2.0, 2.0, 2.0)
        let d = (light - a) * (b / Vec3<f32>(1.0, 2.0, 4.0))
        r[i] = d.x + d.y + d.z
";
    assert_gpu_wgsl_valid(source);
}

#[test]
fn integer_vector_arithmetic_in_a_kernel_emits_valid_wgsl() {
    use super::helpers::assert_gpu_wgsl_valid;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = Array<i32, 2>()
    gpu var u = Array<u32, 2>()
    gpu forall i in 0..2
        var a = Vec2<i32>(7, -3)
        a += Vec2<i32>(1, 1)
        let s = a * Vec2<i32>(2, 3)
        r[i] = s.x + s.y
        var w = Vec4<u32>(10, 20, 30, 40)
        w /= Vec4<u32>(1, 2, 3, 4)
        u[i] = w.x + w.w
";
    assert_gpu_wgsl_valid(source);
}

#[test]
fn vector_equality_in_a_kernel_emits_valid_wgsl() {
    use super::helpers::assert_gpu_wgsl_valid;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = [0, 0]
    gpu forall i in 0..2
        let a = Vec3<f32>(1.0, 2.0, 3.0)
        let b = a + Vec3<f32>(0.0, 0.0, 0.0)
        if a == b
            r[i] = 1
";
    assert_gpu_wgsl_valid(source);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn vector_arithmetic_in_a_kernel_computes_component_by_component() {
    use super::device::assert_gpu_runs_with_output;
    let source = "
use system.gpu
use system.gpu.vector
use system.math
use system.collections.array

fn main()
    gpu var rx = [0.0, 0.0]
    gpu var ry = [0.0, 0.0]
    gpu var rz = [0.0, 0.0]
    gpu forall i in 0..2
        var light = Vec3<f32>(1.0, 1.0, 1.0)
        light += Vec3<f32>(5.0, 1.0, 1.0)
        let a = Vec3<f32>(0.0, 2.0, 4.0)
        let b = Vec3<f32>(2.0, 4.0, 8.0)
        light = light + mix(a, b, 0.5)
        light *= Vec3<f32>(2.0, 1.0, 0.5)
        light -= Vec3<f32>(4.0, 1.0, 0.0)
        light /= Vec3<f32>(5.0, 4.0, 2.0)
        rx[i] = light.x
        ry[i] = light.y
        rz[i] = light.z
    let x = rx
    let y = ry
    let z = rz
    println(f'{x[0]} {y[0]} {z[0]} {x[1]} {y[1]} {z[1]}')
";
    assert_gpu_runs_with_output(source, "2.0 1.0 2.0 2.0 1.0 2.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn integer_vector_arithmetic_in_a_kernel_computes_component_by_component() {
    use super::device::assert_gpu_runs_with_output;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = Array<i32, 2>()
    gpu var u = Array<u32, 2>()
    gpu forall i in 0..2
        var a = Vec2<i32>(7, -3)
        a += Vec2<i32>(1, 1)
        let s = a * Vec2<i32>(2, 3)
        r[i] = s.x + s.y
        var w = Vec4<u32>(10, 20, 30, 40)
        w /= Vec4<u32>(1, 2, 3, 4)
        u[i] = w.x + w.w
    let hr = r
    let hu = u
    println(f'{hr[0]} {hr[1]} {hu[0]} {hu[1]}')
";
    assert_gpu_runs_with_output(source, "10 10 20 20");
}

/// A kernel's integer vector program: each thread builds its vectors from
/// the `seed` and `divisor` buffers, so nothing is known before it runs, and
/// stores the first component of `kernel_expression` into `out`.
fn integer_vector_kernel(seed: &str, divisor: &str, kernel_expression: &str) -> String {
    format!(
        "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu let seed = [({seed}) as i32, ({seed}) as i32]
    gpu let divisor = [({divisor}) as i32, ({divisor}) as i32]
    gpu var out = Array<i32, 2>()
    gpu forall i in 0..2
        let v = {kernel_expression}
        out[i] = v.x
    let host = out
    println(f\"{{host[0]}}\")
"
    )
}

/// An integer vector operator in a kernel computes each component through the
/// checked helper a scalar of the component type is computed through, so a
/// component that overflows or divides by zero raises the scalar's fault.
#[test]
fn integer_vector_arithmetic_in_a_kernel_goes_through_the_checked_helpers() {
    use super::helpers::compile_to_wgsl;
    for (expression, helper) in [
        (
            "Vec2<i32>(seed[i], 0) + Vec2<i32>(1, 0)",
            "_checked_add__i32(",
        ),
        (
            "Vec2<i32>(seed[i], 0) - Vec2<i32>(1, 0)",
            "_checked_sub__i32(",
        ),
        (
            "Vec2<i32>(seed[i], 0) * Vec2<i32>(2, 2)",
            "_checked_mul__i32(",
        ),
        ("Vec2<i32>(seed[i], 0) * 2", "_checked_mul__i32("),
        (
            "Vec2<i32>(seed[i], 8) / Vec2<i32>(divisor[i], 1)",
            "_checked_div__i32(",
        ),
    ] {
        let wgsl = compile_to_wgsl(&integer_vector_kernel("1", "1", expression));
        assert!(wgsl.contains(helper), "{expression}: {wgsl}");
        assert!(
            wgsl.contains("atomicOr(&miri_fault"),
            "{expression}: {wgsl}"
        );
    }
}

#[test]
fn integer_vector_compound_assignment_in_a_kernel_goes_through_the_checked_helpers() {
    use super::helpers::compile_to_wgsl;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu let seed = [1, 2]
    gpu var out = Array<u32, 2>()
    gpu forall i in 0..2
        var w = Vec2<u32>(seed[i] as u32, 1)
        w += Vec2<u32>(1, 1)
        w *= 3
        out[i] = w.x
    let host = out
    println(f'{host[1]}')
";
    let wgsl = compile_to_wgsl(source);
    assert!(wgsl.contains("_checked_add__u32("), "{wgsl}");
    assert!(wgsl.contains("_checked_mul__u32("), "{wgsl}");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_integer_vector_component_that_overflows_in_a_kernel_stops_the_program() {
    for expression in [
        "Vec2<i32>(seed[i], 0) + Vec2<i32>(1, 0)",
        "Vec2<i32>(seed[i], 0) * 2",
    ] {
        let program = integer_vector_kernel("2147483647", "1", expression);
        assert_runtime_error(
            &program,
            "integer overflow: the result does not fit its type",
        );
    }
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_integer_vector_divided_by_a_zero_component_in_a_kernel_stops_the_program() {
    let expression = "Vec2<i32>(8, seed[i]) / Vec2<i32>(divisor[i], 1)";
    let program = integer_vector_kernel("1", "0", expression);
    assert_runtime_error(&program, "division by zero (MER_RT_001)");
}

/// The steps that stay inside the component type compute their values.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn integer_vector_steps_inside_the_type_compute_in_a_kernel() {
    use super::device::assert_gpu_runs_with_output;
    let expression = "(Vec2<i32>(seed[i], 0) + Vec2<i32>(1, 0)) / Vec2<i32>(divisor[i], 1) * 2";
    let program = integer_vector_kernel("2147483646", "2", expression);
    assert_gpu_runs_with_output(&program, "2147483646");
}
