// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A vector built from numbers written in the source, with no component type
//! written (`Vec2(1.0, 2.0)`), has no width of its own, as none of its
//! numbers has. It takes the type of the vector it meets, the way a bare
//! number takes the width of the place it meets: an operand beside it, the
//! target of a compound assignment, a field, a parameter, a return type or a
//! declared element. A component a value read from elsewhere decides, or one
//! the source writes out, keeps its type, and a number the width cannot hold
//! is refused naming the width, as it is when written bare.

use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::utils::*;

#[test]
fn written_vector_takes_the_type_of_the_operand_it_meets() {
    let source = "
use system.gpu.vector

fn main()
    let place = Vec2<f32>(1.0, 2.0)
    let a = place + Vec2(1.0, 2.0)
    let b = Vec2(0.5, 0.25) * place
    let same = place == Vec2(1.0, 2.0)
    println(f'{a.x} {a.y} {b.x} {b.y} {same}')
";
    assert_runs_with_output(source, "2.0 4.0 0.5 0.5 true");
}

#[test]
fn written_vector_takes_the_type_of_a_compound_assignment_target() {
    let source = "
use system.gpu.vector

fn main()
    var place = Vec2<f32>(1.0, 2.0)
    place += Vec2(1.0, 2.0)
    place *= Vec2(2.0, 0.5)
    println(f'{place.x} {place.y}')
";
    assert_runs_with_output(source, "4.0 2.0");
}

#[test]
fn written_vector_takes_the_payload_type_of_the_optional_it_defaults() {
    let source = "
use system.gpu.vector

fn found(on bool) Vec2<f32>?
    if on
        return Vec2<f32>(1.0, 2.0)
    return None

fn main()
    let a = found(false) ?? Vec2(5.0, 6.0)
    let b = found(true) ?? Vec2(5.0, 6.0)
    println(f'{a.x} {a.y} {b.x} {b.y}')
";
    assert_runs_with_output(source, "5.0 6.0 1.0 2.0");
}

#[test]
fn written_three_and_four_component_vectors_take_the_operand_type() {
    let source = "
use system.gpu.vector

fn main()
    let p3 = Vec3<f32>(1.0, 2.0, 3.0)
    let p4 = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    let d = p3 * Vec3(2.0, 2.0, 2.0)
    let e = Vec4(1.0, 1.0, 1.0, 1.0) - p4
    println(f'{d.x} {d.z} {e.y} {e.w}')
";
    assert_runs_with_output(source, "2.0 6.0 -1.0 -3.0");
}

#[test]
fn written_integer_vector_takes_the_integer_operand_type() {
    let source = "
use system.gpu.vector

fn main()
    let pi = Vec2<i32>(1, 2)
    let pu = Vec2<u32>(10, 20)
    let s = pi + Vec2(3, -4)
    var t = pu
    t -= Vec2(1, 2)
    println(f'{s.x} {s.y} {t.x} {t.y}')
";
    assert_runs_with_output(source, "4 -2 9 18");
}

#[test]
fn written_vector_takes_the_type_of_the_field_it_initializes() {
    let source = "
use system.gpu.vector

struct Holder
    v Vec2<f32>

struct Pair<T>
    a T
    b T

struct Pairs
    p Pair<f32>

class Box
    var v Vec3<i32>

fn main()
    let h = Holder(Vec2(3.0, 4.0))
    let named = Holder(v: Vec2(5.0, 6.0))
    let pairs = Pairs(Pair(1.5, 2.5))
    let b = Box(Vec3(1, 2, 3))
    println(f'{h.v.y} {named.v.x} {pairs.p.b} {b.v.z}')
";
    assert_runs_with_output(source, "4.0 5.0 2.5 3");
}

#[test]
fn written_vector_takes_a_parameter_return_and_element_type() {
    let source = "
use system.gpu.vector
use system.collections.list

fn total(v Vec2<f32>) f32
    return v.x + v.y

fn origin() Vec2<f32>
    return Vec2(1.0, 2.0)

fn main()
    let r = origin()
    let a [Vec2<f32>; 2] = [Vec2(1.0, 2.0), Vec2(3.0, 4.0)]
    let l List<Vec2<f32>> = List([Vec2(5.0, 6.0)])
    println(f'{total(Vec2(1.0, 2.0))} {r.y} {a[1].x} {l[0].y}')
";
    assert_runs_with_output(source, "3.0 2.0 3.0 6.0");
}

#[test]
fn written_vector_beside_a_vector_in_a_kernel_takes_its_type() {
    let source = "
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = Array<f32, 2>()
    gpu var u = Array<u32, 2>()
    gpu forall i in 0..2
        let place = Vec2<f32>(1.0, 2.0)
        let s = place + Vec2(1.0, 2.0)
        r[i] = s.x + s.y
        var w = Vec2<u32>(10, 20)
        w += Vec2(1, 2)
        let t = w * Vec2(2, 3)
        u[i] = t.x + t.y
    let hr = r
    let hu = u
    println(f'{hr[0]} {hu[0]}')
";
    assert_gpu_wgsl_valid(source);
    let wgsl = compile_to_wgsl(source);
    assert!(
        wgsl.contains("vec2<u32>"),
        "the integer vector should be built at u32 in the kernel:\n{wgsl}"
    );
}

#[test]
fn written_vector_joins_at_the_vector_beside_it_in_a_kernel() {
    let source = "
use system.gpu.vector
use system.collections.array

fn main()
    gpu var r = Array<f32, 2>()
    gpu forall i in 0..2
        let place = Vec2<f32>(1.0, 2.0)
        let c = place if i == 0 else Vec2(7.0, 8.0)
        let d = Vec2(3.0, 4.0) if i == 0 else place
        let pair = [place, Vec2(5.0, 6.0)]
        r[i] = c.x + d.y + pair[1].x
    let hr = r
    println(f'{hr[0]} {hr[1]}')
";
    assert_gpu_wgsl_valid(source);
}

#[test]
fn written_vector_with_a_number_the_width_cannot_hold_is_refused() {
    let source = "
use system.gpu.vector

fn main()
    let place = Vec2<f32>(1.0, 2.0)
    let a = place + Vec2(1e300, 2.0)
    println(f'{a.x}')
";
    assert_compiler_error(source, "Float literal 1e300 is out of range for f32");
}

#[test]
fn written_vector_field_with_a_number_the_width_cannot_hold_is_refused() {
    let source = "
use system.gpu.vector

struct Holder
    v Vec2<i32>

fn main()
    let h = Holder(Vec2(3000000000, 1))
    println(f'{h.v.x}')
";
    assert_compiler_error(source, "out of range for i32");
}

#[test]
fn vector_with_a_component_read_from_elsewhere_keeps_its_type() {
    let source = "
use system.gpu.vector

fn main()
    let place = Vec2<f32>(1.0, 2.0)
    let d float = 1.0
    let a = place + Vec2(d, 2.0)
    println(f'{a.x}')
";
    assert_compiler_error(
        source,
        "Invalid types for arithmetic operation: Vec2<f32> and Vec2<float>",
    );
}

#[test]
fn vector_with_a_written_component_type_keeps_it() {
    let source = "
use system.gpu.vector

fn main()
    let place = Vec2<f32>(1.0, 2.0)
    let a = place + Vec2<float>(1.0, 2.0)
    println(f'{a.x}')
";
    assert_compiler_error(
        source,
        "Invalid types for arithmetic operation: Vec2<f32> and Vec2<float>",
    );
}
