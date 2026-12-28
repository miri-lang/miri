// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `%` between two vectors of one shape, and `-` on a vector of signed
//! integers or floats, work component by component, under the rule a scalar
//! of the component type follows: an integer remainder by a zero component
//! stops the program as a scalar remainder by zero does, and a negated
//! component that does not fit its type stops it as a scalar negation does,
//! on the host and in a kernel.

use super::utils::*;

#[test]
fn the_remainder_of_two_vectors_is_taken_component_by_component() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec3<f32>(7.5, 8.0, -9.0)
    let b = Vec3<f32>(2.0, 3.0, 4.0)
    let f = a % b
    let c = Vec2<i32>(7, -7) % Vec2<i32>(3, 3)
    println(f'{f.x} {f.y} {f.z}')
    println(f'{c.x} {c.y}')
";
    assert_runs_with_output(source, "1.5 2.0 -1.0\n1 -1");
}

#[test]
fn a_vector_remainder_compound_assignment_stores_the_remainder() {
    let source = "
use system.gpu.vector

fn main()
    var v = Vec2<i32>(17, 23)
    v %= Vec2<i32>(5, 7)
    var w = Vec2<f32>(5.5, 9.0)
    w %= Vec2<f32>(2.0, 4.0)
    println(f'{v.x} {v.y} {w.x} {w.y}')
";
    assert_runs_with_output(source, "2 2 1.5 1.0");
}

/// A zero component of an integer divisor stops the program as a scalar
/// remainder by zero does.
#[test]
fn an_integer_vector_remainder_by_a_zero_component_stops_the_program() {
    let source = "
use system.gpu.vector

fn split(n i32) Vec2<i32>
    return Vec2<i32>(4, n)

fn main()
    let c = Vec2<i32>(8, 8) % split(0)
    println(f'{c.x}')
";
    assert_runtime_error(source, "remainder by zero (MER_RT_002)");
}

#[test]
fn negating_a_vector_negates_each_component() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec3<f32>(7.0, -8.0, 0.5)
    let n = -a
    let i = -Vec2<i32>(3, -4)
    let w = -(a + Vec3<f32>(1.0, 1.0, 1.0))
    println(f'{n.x} {n.y} {n.z}')
    println(f'{i.x} {i.y}')
    println(f'{w.x} {w.y} {w.z}')
";
    assert_runs_with_output(source, "-7.0 8.0 -0.5\n-3 4\n-8.0 7.0 -1.5");
}

/// A component whose negation does not fit its type stops the program, as
/// `-x` on the smallest `i32` does.
#[test]
fn negating_an_integer_vector_whose_component_has_no_negation_stops_the_program() {
    let source = "
use system.gpu.vector

fn edge(n i32) Vec2<i32>
    return Vec2<i32>(0, n - 1)

fn main()
    let v = -edge(-2147483647)
    println(f'{v.y}')
";
    assert_runtime_error(source, "integer overflow");
}

/// A vector of unsigned components is refused as an unsigned scalar is, with
/// the scalar's repair written for a component, on the host and in a kernel.
#[test]
fn negating_a_vector_of_unsigned_components_is_refused_as_a_scalar_is() {
    let host = "
use system.gpu.vector

fn main()
    let v = Vec2<u32>(1, 2)
    let n = -v
    println(f'{n.x}')
";
    let kernel = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var out = Array<u32, 2>()
    gpu forall i in 0..2
        let v = Vec2<u32>(out[i], 1)
        let n = -v
        out[i] = n.x
";
    for (source, signed) in [(host, "i64"), (kernel, "i32")] {
        let refusal = assert_only_refusal(
            "MER_TYP_002",
            source,
            "let n = -v",
            "Cannot negate an unsigned value: `v` is `Vec2<u32>`, which holds no negative number",
        );
        let help = refusal.help.unwrap_or_default();
        for repair in [
            "component by component",
            "wrapping_sub(0, v.x)",
            &format!("-(v.x as {signed})"),
        ] {
            assert!(help.contains(repair), "{help}");
        }
    }
}

#[test]
fn the_remainder_of_vectors_of_two_shapes_is_refused_naming_the_shape() {
    let source = "
use system.gpu.vector

fn main()
    let a = Vec3<i32>(7, 8, 9)
    let b = Vec2<i32>(2, 3)
    let c = a % b
    println(f'{c.x}')
";
    assert_compiler_error(
        source,
        "Invalid types for arithmetic operation: Vec3<i32> and Vec2<i32>",
    );
    assert_compiler_error(
        source,
        "`%` combines two vectors component by component, so both must be `Vec3<i32>`",
    );
}

#[test]
fn vector_remainder_and_negation_in_a_kernel_emit_valid_wgsl() {
    use super::helpers::assert_gpu_wgsl_valid;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = [0.0, 0.0]
    gpu var s = Array<i32, 2>()
    gpu forall i in 0..2
        var a = Vec3<f32>(7.5, 8.0, -9.0)
        a %= Vec3<f32>(2.0, 3.0, 4.0)
        let f = -(a % Vec3<f32>(1.0, 5.0, 5.0))
        r[i] = f.x + f.y + f.z
        var b = Vec2<i32>(17, -23)
        b %= Vec2<i32>(5, 7)
        let n = -b
        s[i] = n.x + n.y
";
    assert_gpu_wgsl_valid(source);
}

/// An integer vector's `%` and `-` in a kernel compute each component through
/// the checked helper a scalar of the component type is computed through.
#[test]
fn integer_vector_remainder_and_negation_in_a_kernel_go_through_the_checked_helpers() {
    use super::helpers::compile_to_wgsl;
    for (expression, helper) in [
        (
            "Vec2<i32>(8, seed[i]) % Vec2<i32>(divisor[i], 3)",
            "_checked_rem__i32(",
        ),
        ("-Vec2<i32>(seed[i], 1)", "_checked_neg__i32("),
    ] {
        let wgsl = compile_to_wgsl(&integer_vector_kernel("1", "1", expression));
        assert!(wgsl.contains(helper), "{expression}: {wgsl}");
        assert!(
            wgsl.contains("atomicOr(&miri_fault"),
            "{expression}: {wgsl}"
        );
    }
}

/// A kernel's integer vector program: each thread builds its vectors from
/// the `seed` and `divisor` buffers, so nothing is known before it runs, and
/// stores the components of `kernel_expression` into `out`.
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
    gpu var out_y = Array<i32, 2>()
    gpu forall i in 0..2
        let v = {kernel_expression}
        out[i] = v.x
        out_y[i] = v.y
    let host = out
    let host_y = out_y
    println(f\"{{host[0]}} {{host_y[0]}}\")
"
    )
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn vector_remainder_and_negation_in_a_kernel_compute_component_by_component() {
    use super::device::assert_gpu_runs_with_output;
    let source = "
use system.gpu
use system.gpu.vector
use system.collections.array

fn main()
    gpu var rx = [0.0, 0.0]
    gpu var ry = [0.0, 0.0]
    gpu var rz = [0.0, 0.0]
    gpu forall i in 0..2
        var a = Vec3<f32>(7.5, 8.0, -9.0)
        a %= Vec3<f32>(2.0, 3.0, 4.0)
        let f = -a
        rx[i] = f.x
        ry[i] = f.y
        rz[i] = f.z
    let x = rx
    let y = ry
    let z = rz
    println(f'{x[0]} {y[0]} {z[0]} {x[1]} {y[1]} {z[1]}')
";
    assert_gpu_runs_with_output(source, "-1.5 -2.0 1.0 -1.5 -2.0 1.0");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn integer_vector_remainder_and_negation_in_a_kernel_compute_component_by_component() {
    use super::device::assert_gpu_runs_with_output;
    let remainder = "Vec2<i32>(17, seed[i]) % Vec2<i32>(divisor[i], 3)";
    assert_gpu_runs_with_output(&integer_vector_kernel("-7", "5", remainder), "2 -1");
    let negation = "-(Vec2<i32>(seed[i], 4) % Vec2<i32>(divisor[i], 3))";
    assert_gpu_runs_with_output(&integer_vector_kernel("9", "5", negation), "-4 -1");
}

/// A zero component of an integer divisor raises the fault a scalar
/// remainder by zero raises in a kernel.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_integer_vector_remainder_by_a_zero_component_in_a_kernel_stops_the_program() {
    let expression = "Vec2<i32>(8, seed[i]) % Vec2<i32>(divisor[i], 1)";
    let program = integer_vector_kernel("1", "0", expression);
    assert_runtime_error(&program, "remainder by zero (MER_RT_002)");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn negating_an_integer_vector_whose_component_has_no_negation_in_a_kernel_stops_the_program() {
    let expression = "-Vec2<i32>(seed[i] - 1, 0)";
    let program = integer_vector_kernel("-2147483647", "1", expression);
    assert_runtime_error(
        &program,
        "integer overflow: the result does not fit its type",
    );
}
