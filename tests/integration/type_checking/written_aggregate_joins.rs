// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A construction, tuple or array literal built from numbers written in the
//! source has no width of its own, as none of its numbers has. Where no type
//! is declared and it meets a value read from elsewhere (a branch of the
//! same `if` or `match`, an element of the same literal), it is built at
//! that value's type, in either order, while the value read from elsewhere
//! keeps the type it was built at. A number the sibling's width cannot hold
//! is refused naming the width, and two values read from elsewhere at two
//! widths stay refused: a generic value's type arguments are invariant.

use super::super::utils::*;

const ON: &str = "
fn on(n int) bool
    return n > 0
";

fn with_on(main: &str) -> String {
    format!("use system.gpu.vector\n{ON}\n{main}")
}

#[test]
fn written_vector_joins_at_the_vector_beside_it_in_either_order() {
    let source = with_on(
        "
fn main()
    let place = Vec2<f32>(1.5, 2.5)
    let flag = on(0)
    let first = place if flag else Vec2(7.0, 8.0)
    let second = Vec2(7.0, 8.0) if not flag else place
    let ahead = [place, Vec2(3.0, 4.0)]
    let behind = [Vec2(3.0, 4.0), place]
    let kept Vec2<f32> = first
    let also Vec2<f32> = second
    let held [Vec2<f32>; 2] = ahead
    let back [Vec2<f32>; 2] = behind
    println(f'{kept.x} {kept.y} {also.x} {also.y}')
    println(f'{held[0].x} {held[1].y} {back[0].x} {back[1].y}')
",
    );
    assert_runs_with_output(&source, "7.0 8.0 7.0 8.0\n1.5 4.0 3.0 2.5");
}

#[test]
fn joined_written_vector_is_no_wider_vector() {
    let source = with_on(
        "
fn main()
    let place = Vec2<f32>(1.5, 2.5)
    let joined = place if on(0) else Vec2(7.0, 8.0)
    let wide Vec2<float> = joined
    println(f'{wide.x}')
",
    );
    assert_only_refusal(
        "MER_TYP_002",
        &source,
        "let wide",
        "Type mismatch for variable 'wide': expected Vec2<float>, got Vec2<f32>",
    );
}

#[test]
fn joined_written_vector_element_is_no_wider_vector() {
    let source = with_on(
        "
fn main()
    let place = Vec2<f32>(1.5, 2.5)
    let both = [Vec2(1.0, 2.0), place]
    let wide Vec2<float> = both[0]
    println(f'{wide.x}')
",
    );
    assert_only_refusal(
        "MER_TYP_002",
        &source,
        "let wide",
        "Type mismatch for variable 'wide': expected Vec2<float>, got Vec2<f32>",
    );
}

#[test]
fn written_three_and_four_component_vectors_join_at_the_vector_beside_them() {
    let source = with_on(
        "
fn main()
    let p3 = Vec3<f32>(1.0, 2.0, 3.0)
    let p4 = Vec4<f32>(1.0, 2.0, 3.0, 4.0)
    let flag = on(0)
    let a = Vec3(4.0, 5.0, 6.0) if not flag else p3
    let b = [p4, Vec4(5.0, 6.0, 7.0, 8.0)]
    let kept3 Vec3<f32> = a
    let kept4 [Vec4<f32>; 2] = b
    println(f'{kept3.z} {kept4[1].w} {kept4[0].x}')
",
    );
    assert_runs_with_output(&source, "6.0 8.0 1.0");
}

#[test]
fn written_integer_vector_joins_at_the_integer_vector_beside_it() {
    let source = with_on(
        "
fn main()
    let pi = Vec2<i32>(10, 20)
    let flag = on(0)
    let a = pi if flag else Vec2(1, 2)
    let b = [Vec2(3, -4), pi]
    let kept Vec2<i32> = a
    let held [Vec2<i32>; 2] = b
    println(f'{kept.x} {kept.y} {held[0].y} {held[1].x}')
",
    );
    assert_runs_with_output(&source, "1 2 -4 10");
}

#[test]
fn written_construction_of_a_user_generic_struct_joins_at_its_sibling() {
    let source = "
struct Box<T>
    v T

fn on(n int) bool
    return n > 0

fn main()
    let narrow = Box<f32>(1.5)
    let flag = on(0)
    let a = narrow if flag else Box(7.0)
    let b = Box(7.0) if not flag else narrow
    let c = [Box(3.0), narrow]
    let kept Box<f32> = a
    let also Box<f32> = b
    let held [Box<f32>; 2] = c
    println(f'{kept.v} {also.v} {held[0].v} {held[1].v}')
";
    assert_runs_with_output(source, "7.0 7.0 3.0 1.5");
}

#[test]
fn written_tuple_joins_at_the_tuple_beside_it_in_either_order() {
    let source = "
fn on(n int) bool
    return n > 0

fn main()
    let f f32 = 1.5
    let t = (f, f)
    let flag = on(0)
    let first = t if flag else (7.0, 8.0)
    let second = (7.0, 8.0) if not flag else t
    let ahead = [t, (3.0, 4.0)]
    let behind = [(3.0, 4.0), t]
    let kept (f32, f32) = first
    let also (f32, f32) = second
    let held [(f32, f32); 2] = ahead
    let back [(f32, f32); 2] = behind
    println(f'{kept.0} {kept.1} {also.0} {also.1}')
    println(f'{held[0].0} {held[1].1} {back[0].0} {back[1].1}')
";
    assert_runs_with_output(source, "7.0 8.0 7.0 8.0\n1.5 4.0 3.0 1.5");
}

#[test]
fn joined_written_tuple_is_no_wider_tuple() {
    let source = "
fn on(n int) bool
    return n > 0

fn main()
    let f f32 = 1.5
    let t = (f, f)
    let joined = (7.0, 8.0) if on(0) else t
    let wide (float, float) = joined
    println(f'{wide.0}')
";
    assert_only_refusal(
        "MER_TYP_002",
        source,
        "let wide",
        "Type mismatch for variable 'wide': expected (float, float), got (f32, f32)",
    );
}

#[test]
fn written_array_joins_at_the_array_beside_it_in_either_order() {
    let source = "
fn on(n int) bool
    return n > 0

fn main()
    let f f32 = 1.5
    let a = [f, f]
    let ahead = [a, [2.0, 3.0]]
    let behind = [[2.0, 3.0], a]
    let picked = [4.0, 5.0] if not on(0) else a
    let held [[f32; 2]; 2] = ahead
    let back [[f32; 2]; 2] = behind
    let kept [f32; 2] = picked
    println(f'{held[0][0]} {held[1][1]} {back[0][0]} {back[1][1]} {kept[1]}')
";
    assert_runs_with_output(source, "1.5 3.0 2.0 1.5 5.0");
}

#[test]
fn written_construction_match_arm_joins_at_the_arm_beside_it() {
    let source = with_on(
        "
fn pick(n int, place Vec2<f32>) Vec2<f32>
    let chosen = match n
        0: Vec2(7.0, 8.0)
        _: place
    return chosen

fn main()
    let place = Vec2<f32>(1.5, 2.5)
    let a = pick(0, place)
    let b = pick(1, place)
    println(f'{a.x} {b.y} {on(1)}')
",
    );
    assert_runs_with_output(&source, "7.0 2.5 true");
}

#[test]
fn joined_written_vector_with_a_number_the_width_cannot_hold_is_refused() {
    let source = with_on(
        "
fn main()
    let place = Vec2<f32>(1.5, 2.5)
    let joined = place if on(0) else Vec2(1.0e300, 0.0)
    println(f'{joined.x}')
",
    );
    assert_only_refusal(
        "MER_TYP_105",
        &source,
        "1.0e300",
        "Float literal 1e300 is out of range for f32 (largest 3.4028235e38): stored as an f32 \
         it would be infinity",
    );
}

#[test]
fn joined_written_tuple_with_a_number_the_width_cannot_hold_is_refused() {
    let source = "
fn main()
    let n i8 = 1
    let t = (n, n)
    let both = [(300, 1), t]
    println(f'{both[0].0}')
";
    assert_only_refusal(
        "MER_TYP_068",
        source,
        "(300, 1)",
        "Integer literal '300' is out of range for i8 (max 127)",
    );
}

#[test]
fn vectors_read_from_elsewhere_at_two_widths_stay_refused() {
    let source = with_on(
        "
fn main()
    let narrow = Vec2<f32>(1.0, 2.0)
    let wide = Vec2<f64>(3.0, 4.0)
    let joined = narrow if on(0) else wide
    println(f'{joined.x}')
",
    );
    assert_only_refusal(
        "MER_TYP_002",
        &source,
        "else wide",
        "Conditional branches must have the same type: expected Vec2<f32>, got Vec2<f64>",
    );
}

#[test]
fn written_scalar_beside_a_narrow_number_still_joins_at_the_wider_width() {
    let source = "
fn on(n int) bool
    return n > 0

fn main()
    let f f32 = 1.5
    let joined = f if on(0) else 2.0
    let narrow f32 = joined
    println(f'{narrow}')
";
    assert_only_refusal(
        "MER_TYP_002",
        source,
        "let narrow",
        "Type mismatch for variable 'narrow': expected f32, got float",
    );
}
