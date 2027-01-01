// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A vector's leading components read as one shorter vector of the same
//! component type: `.xy` and `.xyz` of a `Vec4`, `.xy` of a `Vec3`. A
//! constructor takes a shorter vector first, then the components it lacks:
//! `Vec4(v3, w)`, `Vec3(v2, z)`, `Vec4(v2, z, w)`.
//!
//! Both reach the backends as the component reads and the aggregate build
//! `v.x` and `Vec4(a, b, c, d)` already are, so the host and a kernel compute
//! the same values with no swizzle of their own. A read is a new value, not a
//! place: a write through it is refused, and so is every other swizzle.

use super::helpers::assert_gpu_wgsl_valid;
use super::utils::*;

#[test]
fn three_leading_components_read_as_a_vec3_and_widen_back() {
    let source = "
use system.gpu.vector

fn main()
    let layer = Vec4<f32>(0.5, 0.25, 0.125, 1.0)
    let colour = layer.xyz
    let again = Vec4(colour, layer.w)
    println(f'{again.x} {again.y} {again.z} {again.w}')
";
    assert_runs_with_output(source, "0.5 0.25 0.125 1.0");
}

#[test]
fn leading_reads_keep_every_component_type() {
    let cases = [
        ("f32", "1.5", "2.5", "3.5", "4.5", "1.5 2.5 3.5 2.5"),
        ("f64", "1.5", "2.5", "3.5", "4.5", "1.5 2.5 3.5 2.5"),
        ("float", "1.5", "2.5", "3.5", "4.5", "1.5 2.5 3.5 2.5"),
        ("i32", "-1", "2", "3", "4", "-1 2 3 2"),
        ("i64", "-1", "2", "3", "4", "-1 2 3 2"),
        ("int", "-1", "2", "3", "4", "-1 2 3 2"),
        ("u32", "1", "2", "3", "4", "1 2 3 2"),
        ("u64", "1", "2", "3", "4", "1 2 3 2"),
    ];
    for (component, a, b, c, d, expected) in cases {
        let source = format!(
            "
use system.gpu.vector

fn main()
    let v4 = Vec4<{component}>({a}, {b}, {c}, {d})
    let v3 = Vec3<{component}>({a}, {b}, {c})
    let front Vec2<{component}> = v4.xy
    let body Vec3<{component}> = v4.xyz
    let head Vec2<{component}> = v3.xy
    println(f'{{front.x}} {{front.y}} {{body.z}} {{head.y}}')
"
        );
        assert_runs_with_output(&source, expected);
    }
}

#[test]
fn a_shorter_vector_first_then_the_missing_components_constructs_a_wider_one() {
    let source = "
use system.gpu.vector

fn main()
    let v2 = Vec2<f32>(1.0, 2.0)
    let v3 = Vec3<f32>(1.0, 2.0, 3.0)
    let a = Vec4(v3, 4.0)
    let b = Vec3(v2, 3.0)
    let c = Vec4(v2, 3.0, 4.0)
    let d = Vec4<f32>(v3, 8.0)
    let e = Vec4(v3, w: 9.0)
    let n = Vec4(Vec2<i32>(-1, 2), 3, 4)
    println(f'{a.x} {a.z} {a.w} {b.y} {b.z} {c.y} {c.z} {c.w}')
    println(f'{d.w} {e.z} {e.w} {n.x} {n.w}')
";
    assert_runs_with_output(source, "1.0 3.0 4.0 2.0 3.0 2.0 3.0 4.0\n8.0 3.0 9.0 -1 4");
}

#[test]
fn a_widened_vector_has_the_type_of_its_leading_vector() {
    let source = "
use system.gpu.vector

fn main()
    let v3 = Vec3<u32>(1, 2, 3)
    let wide Vec4<u32> = Vec4(v3, 4)
    let half Vec3<f64> = Vec3(Vec2<f64>(0.5, 1.5), 2.5)
    println(f'{wide.w} {half.z}')
";
    assert_runs_with_output(source, "4 2.5");
}

#[test]
fn a_read_of_a_widened_vector_nests() {
    let source = "
use system.gpu.vector

fn main()
    let v = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    let n = Vec4(v.xyz, 1.0).xy
    let m = Vec3(Vec4(v.xy, 7.0, 8.0).xyz.xy, 9.0)
    println(f'{n.x} {n.y} {m.x} {m.y} {m.z}')
";
    assert_runs_with_output(source, "1.0 2.0 1.0 2.0 9.0");
}

#[test]
fn a_read_is_handed_to_a_function_as_an_argument() {
    let source = "
use system.gpu.vector

fn area(p Vec2<f32>) f32
    p.x * p.y

fn scaled(p Vec3<f32>, k f32) Vec3<f32>
    p * k

fn main()
    let v = Vec4<f32>(2.0, 3.0, 4.0, 5.0)
    let s = scaled(v.xyz, 2.0)
    println(f'{area(v.xy)} {s.z} {area(s.xy)}')
";
    assert_runs_with_output(source, "6.0 8.0 24.0");
}

#[test]
fn a_read_of_a_struct_field_and_into_a_struct_field() {
    let source = "
use system.gpu.vector

struct Particle
    pos Vec4<f32>
    at Vec2<f32>

fn main()
    let p = Particle(Vec4<f32>(1.0, 2.0, 3.0, 4.0), Vec2<f32>(0.0, 0.0))
    let q = Particle(Vec4(p.pos.xyz, 6.0), p.pos.xy)
    let r = Particle(pos: p.pos, at: q.pos.xyz.xy)
    println(f'{p.pos.xyz.z} {q.at.y} {q.pos.w} {r.at.x}')
";
    assert_runs_with_output(source, "3.0 2.0 6.0 1.0");
}

#[test]
fn a_read_of_a_collection_element() {
    let source = "
use system.gpu.vector

fn main()
    let items = [Vec4<i32>(1, 2, 3, 4), Vec4<i32>(5, 6, 7, 8)]
    let fronts = [items[0].xyz, items[1].xyz]
    var total = 0
    for f in fronts
        total += f.x + f.y + f.z
    println(f'{items[1].xy.y} {fronts[1].z} {total}')
";
    assert_runs_with_output(source, "6 7 24");
}

#[test]
fn leading_reads_and_widening_constructors_in_a_generic_body() {
    let source = "
use system.gpu.vector

fn front<T>(v Vec4<T>) Vec3<T>
    v.xyz

fn widen<T>(v Vec3<T>, w T) Vec4<T>
    Vec4(v, w)

fn main()
    let a = front(Vec4<i32>(1, 2, 3, 4))
    let b = widen(Vec3<f64>(0.5, 1.5, 2.5), 3.5)
    let c = front(Vec4<u64>(7, 8, 9, 10)).xy
    println(f'{a.z} {b.w} {c.y}')
";
    assert_runs_with_output(source, "3 3.5 8");
}

/// A widening construction from written numbers has no width of its own, as
/// a construction from written components has none: beside a `Vec4<f32>` it
/// is built at `f32`, in an operator and in a conditional alike.
#[test]
fn a_widening_construction_of_written_numbers_takes_its_siblings_width() {
    let source = "
use system.gpu.vector

fn main()
    let p = Vec4<f32>(1.0, 1.0, 1.0, 1.0)
    let d = p + Vec4(Vec3(1.0, 2.0, 3.0), 4.0)
    let e = p if d.x > 9.0 else Vec4(Vec2(5.0, 6.0), 7.0, 8.0)
    let f Vec4<f32> = Vec4(Vec3(0.5, 0.5, 0.5), 1.0)
    println(f'{d.y} {d.w} {e.x} {e.w} {f.w}')
";
    assert_runs_with_output(source, "3.0 5.0 5.0 8.0 1.0");
}

const KERNEL_READS: &str = "
use system.gpu
use system.gpu.vector

struct Particle
    pos Vec4<f32>
    speed f32

fn sum2(p Vec2<f32>) f32
    p.x + p.y

fn main()
    gpu let src = [Vec4<f32>(1.0, 2.0, 3.0, 4.0), Vec4<f32>(5.0, 6.0, 7.0, 8.0)]
    gpu let parts = [Particle(Vec4<f32>(1.0, 1.0, 1.0, 1.0), 2.0), Particle(Vec4<f32>(2.0, 2.0, 2.0, 2.0), 3.0)]
    gpu var dst = [Vec4<f32>(0.0, 0.0, 0.0, 0.0), Vec4<f32>(0.0, 0.0, 0.0, 0.0)]
    gpu var sums = [0.0, 0.0]
    gpu var heads = [Vec3<i32>(0, 0, 0), Vec3<i32>(0, 0, 0)]
    gpu forall i in 0..2
        let c = src[i].xyz
        let nested = Vec4(c, 1.0).xy
        dst[i] = Vec4(c * 2.0, src[i].w)
        sums[i] = sum2(src[i].xy) + sum2(nested) + parts[i].pos.xyz.z * parts[i].speed
        let n = Vec4<i32>(1, 2, 3, 4)
        heads[i] = Vec3(n.xy, n.w)
    let d = dst
    let s = sums
    let h = heads
    println(f'{d[1].x} {d[1].z} {d[1].w} {s[0]} {s[1]} {h[1].y} {h[1].z}')
";

#[test]
fn leading_reads_and_widening_constructors_in_a_kernel_emit_valid_wgsl() {
    assert_gpu_wgsl_valid(KERNEL_READS);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn leading_reads_and_widening_constructors_in_a_kernel_compute_their_values() {
    use super::device::assert_gpu_runs_with_output;
    assert_gpu_runs_with_output(KERNEL_READS, "10.0 14.0 8.0 8.0 28.0 2 4");
}

#[test]
fn three_components_of_a_vec3_are_no_leading_read() {
    let source = "
use system.gpu.vector

fn main()
    let v = Vec3<f32>(1.0, 2.0, 3.0)
    let w = v.xyz
    println(f'{w.x}')
";
    let refusal = assert_refused_at(source, "MER_TYP_033", "let w = v.xyz");
    assert_eq!(refusal.message, "Type 'Vec3' has no field 'xyz'");
    assert_eq!(
        refusal.help.as_deref(),
        Some("a Vec3 reads its components 'x', 'y' and 'z', and its leading components as one shorter vector, 'xy'; any other selection is built with a constructor, such as 'Vec3(v.z, v.y, v.x)'")
    );
    assert!(
        refusal.repair.is_none(),
        "no rename into a single component: {refusal:#?}"
    );
}

#[test]
fn a_swizzle_other_than_a_leading_read_is_an_unknown_field() {
    for swizzle in ["zyx", "yz", "rgb", "xz"] {
        let source = format!(
            "
use system.gpu.vector

fn main()
    let v = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    let w = v.{swizzle}
    println(f'{{w.x}}')
"
        );
        let refusal = assert_refused_at(&source, "MER_TYP_033", "let w = v.");
        assert_eq!(
            refusal.message,
            format!("Type 'Vec4' has no field '{swizzle}'")
        );
        assert_eq!(
            refusal.help.as_deref(),
            Some("a Vec4 reads its components 'x', 'y', 'z' and 'w', and its leading components as one shorter vector, 'xy' and 'xyz'; any other selection is built with a constructor, such as 'Vec3(v.z, v.y, v.x)'")
        );
        assert!(refusal.repair.is_none(), "{refusal:#?}");
    }
}

#[test]
fn a_write_through_a_leading_read_is_refused() {
    let source = "
use system.gpu.vector

fn main()
    var v = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    v.xy = Vec2<f32>(5.0, 6.0)
    println(f'{v.x}')
";
    let refusal = assert_only_refusal(
        "MER_TYP_042",
        source,
        "v.xy = ",
        "Cannot assign to 'v.xy': it reads 'x' and 'y' of 'v' into a new Vec2, which no write lands in",
    );
    assert_eq!(
        refusal.help.as_deref(),
        Some("assign the components one at a time ('v.x = …', 'v.y = …'), or build a new vector and assign it whole ('v = Vec4(…, v.z, v.w)')")
    );
}

#[test]
fn every_write_through_a_leading_read_is_refused() {
    for (write, marker) in [
        ("v.xyz.x = 1.0", "v.xyz.x = "),
        ("v.xy += Vec2<f32>(1.0, 1.0)", "v.xy += "),
        ("p.pos.xyz = Vec3<f32>(0.0, 0.0, 0.0)", "p.pos.xyz = "),
    ] {
        let source = format!(
            "
use system.gpu.vector

struct Holder
    pos Vec4<f32>

fn main()
    var v = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    var p = Holder(v)
    {write}
    println(f'{{v.x}} {{p.pos.x}}')
"
        );
        assert_refused_at(&source, "MER_TYP_042", marker);
    }
}

#[test]
fn a_leading_read_handed_to_an_out_parameter_is_refused() {
    let source = "
use system.gpu.vector

fn reset(p out Vec2<f32>)
    p = Vec2<f32>(0.0, 0.0)

fn main()
    var v = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    reset(out v.xy)
    println(f'{v.x}')
";
    let refusal = assert_refused_at(source, "MER_TYP_042", "reset(out v.xy)");
    assert_eq!(
        refusal.message,
        "'out' parameter 'p' is handed 'v.xy': it reads 'x' and 'y' of 'v' into a new Vec2, which no write lands in"
    );
}

#[test]
fn a_widening_constructor_short_of_a_component_is_refused() {
    let source = "
use system.gpu.vector

fn main()
    let v2 = Vec2<f32>(1.0, 2.0)
    let v = Vec4(v2, 3.0)
    println(f'{v.x}')
";
    assert_only_refusal(
        "MER_TYP_030",
        source,
        "let v = Vec4(v2, 3.0)",
        "Missing argument for field 'w'",
    );
}

#[test]
fn a_widening_constructor_past_its_components_is_refused() {
    let source = "
use system.gpu.vector

fn main()
    let v3 = Vec3<f32>(1.0, 2.0, 3.0)
    let v = Vec4(v3, 4.0, 5.0)
    println(f'{v.x}')
";
    assert_only_refusal(
        "MER_TYP_052",
        source,
        "let v = Vec4(v3, 4.0, 5.0)",
        "Too many components for 'Vec4': the leading Vec3 gives 3 and 2 more are written, 5 in all, where a Vec4 has 4",
    );
}

#[test]
fn a_widening_constructor_refuses_a_leading_vector_of_another_component_type() {
    let source = "
use system.gpu.vector

fn main()
    let v3 = Vec3<i32>(1, 2, 3)
    let v = Vec4<f32>(v3, 4.0)
    println(f'{v.x}')
";
    assert_refused_at(source, "MER_TYP_002", "let v = Vec4<f32>(v3, 4.0)");
}
