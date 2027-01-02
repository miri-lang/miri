// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A float written in a pattern is compared at the width of the place it is
//! matched at, as `==` compares it beside a value of that width: `1.1:` over
//! an `f32` matches the `f32` nearest 1.1. A constant declared without a type
//! names such a number; one declared with a type keeps its type, so a wider
//! one is refused over an `f32`, as storing it there is. Most values here are
//! not exact in `f32`, so an arm compared at any other width would miss.

use super::utils::*;
use crate::integration::gpu::device::assert_gpu_runs_with_output;
use crate::integration::gpu::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};

/// The `f32` nearest 1.1 is not the `float` nearest it, so each arm fires
/// only when it compares at the subject's width, and says what `==` says.
#[test]
fn a_literal_arm_over_an_f32_compares_as_equality_does() {
    assert_runs_with_output(
        "
fn pick(a f32) int
    match a
        1.1: 1
        0.5: 2
        _: 0

let near f32 = 1.1
let half f32 = 0.5
let other f32 = 1.2
println(f\"{pick(near)} {pick(half)} {pick(other)}\")
println(f\"{near == 1.1} {half == 0.5} {other == 1.1}\")
",
        "1 2 0\ntrue true false",
    );
}

#[test]
fn a_literal_arm_over_a_float_keeps_its_full_width() {
    assert_runs_with_output(
        "
fn pick(a float) int
    match a
        1.1: 1
        _: 0

let near f32 = 1.1
println(f\"{pick(1.1)} {pick(near)}\")
",
        "1 0",
    );
}

/// A pattern writes no sign, so a negative number is matched by its name.
#[test]
fn an_untyped_constant_arm_over_an_f32_takes_its_width() {
    assert_runs_with_output(
        "
const WIDE = 1.1
const BELOW = -1.1
const PRODUCT = 0.3 * 3.0

fn pick(a f32) int
    match a
        WIDE: 1
        BELOW: 2
        PRODUCT: 3
        LATER: 4
        _: 0

const LATER = 2.2

let wide f32 = WIDE
let product f32 = PRODUCT
println(f\"{pick(wide)} {pick(-wide)} {pick(product)} {pick(2.2)} {pick(0.0)}\")
println(f\"{product == PRODUCT}\")
",
        "1 2 3 4 0\ntrue",
    );
}

#[test]
fn a_local_constant_arm_over_an_f32_takes_its_width() {
    assert_runs_with_output(
        "
fn main()
    const WIDE = 1.1
    let a f32 = 1.1
    match a
        WIDE: println(\"near\")
        _: println(\"other\")
",
        "near",
    );
}

/// A constant declared with a type has that type, so an `f32` holds no value
/// of it, whichever spelling the wide float has.
#[test]
fn a_constant_declared_wider_than_the_subject_is_refused() {
    for (declared, literal) in [("f64", "0.5"), ("float", "0.5"), ("f64", "1.0e300")] {
        let code = format!(
            "
const WIDE {declared} = {literal}

fn pick(a f32) int
    match a
        WIDE: 1
        _: 0
"
        );
        assert_only_refusal(
            "MER_TYP_062",
            &code,
            "WIDE: 1",
            &format!("Pattern type mismatch: expected f32, got {declared}"),
        );
    }
}

/// An untyped constant naming a declared one has the declared type.
#[test]
fn a_constant_naming_a_wider_declared_one_is_refused() {
    assert_only_refusal(
        "MER_TYP_062",
        "
const DECLARED f64 = 0.5
const NAMED = DECLARED

fn pick(a f32) int
    match a
        NAMED: 1
        _: 0
",
        "NAMED: 1",
        "Pattern type mismatch: expected f32, got f64",
    );
}

/// The refusal reaches a constant at any depth, and the names the same
/// pattern binds say nothing more.
#[test]
fn a_wider_constant_inside_a_pattern_is_refused_once() {
    let arms = [
        ("(f32, int)", "(WIDE, n)"),
        ("f32?", "WIDE"),
        ("f32?", "Some(WIDE)"),
        ("(f32?, int)", "(WIDE, n)"),
        ("Shape", "Shape.Ring(WIDE, n)"),
        ("Holder<f32>", "Holder.Full(WIDE)"),
        ("Result<f32, String>", "Result.Ok(WIDE)"),
    ];
    for (subject, arm) in arms {
        let value = if arm.ends_with(", n)") { "n" } else { "1" };
        let code = format!(
            "
use system.result

const WIDE f64 = 0.5

enum Shape
    Ring(f32, int)
    Dot

enum Holder<T>
    Full(T)
    Empty

fn pick(a {subject}) int
    match a
        {arm}: {value}
        _: 0
"
        );
        assert_only_refusal(
            "MER_TYP_062",
            &code,
            &format!("{arm}: "),
            "Pattern type mismatch: expected f32, got f64",
        );
    }
}

/// A tuple constant declared without a type has the type of its elements, so
/// it is no `(f32, int)`, as `==` and a binding say; declared with one, it
/// compares.
#[test]
fn a_tuple_constant_keeps_its_element_types() {
    assert_only_refusal(
        "MER_TYP_062",
        "
const PAIR = (1.1, 2)

fn pick(a (f32, int)) int
    match a
        PAIR: 1
        _: 0
",
        "PAIR: 1",
        "Pattern type mismatch: expected f32, got float",
    );
    assert_runs_with_output(
        "
const PAIR (f32, int) = (1.1, 2)

fn pick(a (f32, int)) int
    match a
        PAIR: 1
        _: 0

println(f\"{pick((1.1, 2))} {pick((1.1, 3))}\")
",
        "1 0",
    );
}

#[test]
fn a_literal_arm_over_an_optional_f32_compares_what_it_holds() {
    assert_runs_with_output(
        "
const NAMED = 3.3

fn pick(a f32?) int
    match a
        1.1: 1
        Some(2.2): 2
        NAMED: 3
        None: 4
        _: 0

println(f\"{pick(1.1)} {pick(2.2)} {pick(3.3)} {pick(None)} {pick(5.5)}\")
",
        "1 2 3 4 0",
    );
}

#[test]
fn a_float_nested_in_a_pattern_compares_at_its_places_width() {
    assert_runs_with_output(
        "
use system.result

enum Shape
    Circle(f32)
    Ring(f32, float)
    Dot

enum Holder<T>
    Full(T)
    Empty

fn pair(a (f32, float)) int
    match a
        (1.1, 1.1): 1
        (1.1, _): 2
        _: 0

fn shape(a Shape) int
    match a
        Shape.Circle(1.1): 1
        Shape.Ring(1.1, 1.1): 2
        _: 0

fn holder(a Holder<f32>) int
    match a
        Holder.Full(1.1): 1
        _: 0

fn result(a Result<f32, String>) int
    match a
        Result.Ok(1.1): 1
        _: 0

fn nested(a ((f32?, Shape), int)) int
    match a
        ((1.1, Shape.Circle(2.2)), 3): 1
        _: 0

println(f\"{pair((1.1, 1.1))} {pair((1.1, 2.0))} {pair((1.2, 1.1))}\")
println(f\"{shape(Shape.Circle(1.1))} {shape(Shape.Ring(1.1, 1.1))} {shape(Shape.Circle(1.2))}\")
println(f\"{holder(Holder<f32>.Full(1.1))} {holder(Holder<f32>.Empty)}\")
println(f\"{result(Result.Ok(1.1))} {result(Result.Ok(1.2))}\")
println(f\"{nested(((1.1, Shape.Circle(2.2)), 3))} {nested(((1.1, Shape.Circle(2.3)), 3))}\")
",
        "1 2 0\n1 2 0\n1 0\n1 0\n1 0",
    );
}

#[test]
fn a_float_arm_over_an_f32_keeps_its_guard_and_alternatives() {
    assert_runs_with_output(
        "
const NAMED = 3.3

fn pick(a f32, on bool) int
    match a
        1.1 if on: 1
        2.2 | NAMED: 2
        x if x > 9.9: 3
        _: 0

println(f\"{pick(1.1, true)} {pick(1.1, false)} {pick(2.2, true)} {pick(3.3, true)} {pick(10.0, true)}\")
",
        "1 0 2 2 3",
    );
}

#[test]
fn a_float_arm_over_an_alias_of_f32_compares_at_its_width() {
    assert_runs_with_output(
        "
type Meters is f32

enum Reach
    Near(Meters)
    Far

fn pick(a Meters) int
    match a
        1.1: 1
        _: 0

fn pair(a (Meters, int)) int
    match a
        (1.1, 1): 1
        _: 0

fn reach(a Reach) int
    match a
        Reach.Near(1.1): 1
        _: 0

println(f\"{pick(1.1)} {pair((1.1, 1))} {reach(Reach.Near(1.1))} {pick(1.2)}\")
",
        "1 1 1 0",
    );
}

/// The payload of a binding initialized with `None` is settled by a later
/// store, so the match is checked again once it is known.
#[test]
fn a_float_arm_over_a_payload_settled_later_compares_at_its_width() {
    let program = |constant: &str| {
        format!(
            "
const NAMED{constant} = 2.2

fn main()
    let first f32 = 1.1
    var held = None
    for i in 0..3
        match held
            1.1: println(\"one\")
            NAMED: println(\"two\")
            None: println(\"none\")
            _: println(\"other\")
        held = Some(first * (i + 1) as f32)
"
        )
    };
    assert_runs_with_output(&program(""), "none\none\ntwo");
    assert_only_refusal(
        "MER_TYP_062",
        &program(" f64"),
        "NAMED: ",
        "Pattern type mismatch: expected f32, got f64",
    );
}

/// A literal the `f32` would round to infinity is refused as a binding's is;
/// one that rounds to a finite value compares with that value.
#[test]
fn a_literal_arm_past_the_f32_range_is_refused_as_a_binding_is() {
    let message = "Float literal 1e300 is out of range for f32 (largest 3.4028235e38): \
                   stored as an f32 it would be infinity";
    for (subject, arm) in [
        ("f32", "1.0e300"),
        ("f32?", "1.0e300"),
        ("(f32, int)", "(1.0e300, 1)"),
    ] {
        let code = format!(
            "
fn pick(a {subject}) int
    match a
        {arm}: 1
        _: 0
"
        );
        assert_only_refusal("MER_TYP_105", &code, &format!("{arm}: 1"), message);
    }
    assert_only_refusal(
        "MER_TYP_105",
        "
fn main()
    let b f32 = 1.0e300
    println(f\"{b}\")
",
        "let b f32",
        message,
    );
}

/// An untyped constant past the `f32` range keeps `float`, as where it is
/// stored.
#[test]
fn an_untyped_constant_past_the_f32_range_is_refused() {
    assert_only_refusal(
        "MER_TYP_062",
        "
const HUGE = 1.0e300

fn pick(a f32) int
    match a
        HUGE: 1
        _: 0
",
        "HUGE: 1",
        "Pattern type mismatch: expected f32, got float",
    );
}

#[test]
fn an_infinite_constant_arm_over_an_f32_matches_infinity() {
    assert_runs_with_output(
        "
use system.math

fn pick(a f32) int
    match a
        INF: 1
        _: 0

let far f32 = INF
println(f\"{pick(far)} {pick(-far)} {pick(1.0)}\")
",
        "1 0 0",
    );
}

/// `==` holds for no NaN and for the two zeros, and so does an arm.
#[test]
fn nan_matches_no_arm_and_either_zero_matches_the_other() {
    assert_runs_with_output(
        "
const BELOW = -0.0

fn zero(a f32) int
    match a
        0.0: 1
        _: 0

fn below(a f32) int
    match a
        BELOW: 1
        _: 0

fn ratio(a f32, b f32) f32
    a / b

let plus f32 = 0.0
let minus f32 = -0.0
let nan = ratio(plus, plus)
println(f\"{zero(plus)} {zero(minus)} {below(plus)} {below(minus)} {plus == minus}\")
println(f\"{zero(nan)} {below(nan)} {nan == nan}\")
",
        "1 1 1 1 true\n0 0 false",
    );
}

/// A kernel holds every float in 32 bits, so a float arm there is compared at
/// that width and the kernel is valid WGSL.
#[test]
fn a_float_arm_in_a_kernel_compares_at_the_width_it_holds() {
    let program = "
use system.collections.array

const NAMED = 2.2

fn pick(x float) int
    match x
        1.1: 1
        NAMED: 2
        _: 0

fn main()
    gpu var xs = Array<f32, 4>(1.1, 2.2, 3.3, 0.5)
    gpu var out = Array<int, 4>()
    gpu var again = Array<int, 4>()
    gpu forall i in 0..4
        match xs[i]
            1.1: out[i] = 1
            NAMED: out[i] = 2
            3.3 if i > 2: out[i] = 9
            _: out[i] = 0
        let wide float = xs[i]
        match (wide, i)
            (3.3, 2): again[i] = 7
            _: again[i] = pick(wide)
    let host = out
    let second = again
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
    println(f\"{second[0]} {second[1]} {second[2]} {second[3]}\")
";
    assert_gpu_wgsl_valid(program);
    assert_gpu_runs_with_output(program, "1 2 0 0\n1 2 7 0");
}

#[test]
fn a_float_arm_in_a_gpu_function_compares_at_the_width_it_holds() {
    let program = "
use system.collections.array

gpu fn mark(xs Array<f32, 4>, marks out Array<int, 4>)
    let i = kernel.global_idx.x
    match xs[i]
        1.1: marks[i] = 1
        _: marks[i] = 0

fn main()
    gpu let xs = Array<f32, 4>(1.1, 2.2, 1.1, 0.5)
    gpu var marks = Array<int, 4>()
    mark(xs, out marks).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
    let host = marks
    println(f\"{host[0]} {host[1]}\")
";
    assert_gpu_wgsl_valid(program);
}

/// A kernel matching `f16` values against `0.1`, an untyped constant and
/// `arm`; `f16` exists only on the device.
fn half_program(arm: &str) -> String {
    format!(
        "
use system.collections.array

const NAMED = 1.5
const SINGLE f32 = 0.5

fn main()
    gpu let xs = Array<f32, 4>(0.1, 1.5, 2.5, 0.5)
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        match xs[i] as f16
            0.1: out[i] = 1
            NAMED: out[i] = 2
            {arm}: out[i] = 3
            _: out[i] = 0
    let host = out
    println(f\"{{host[0]}} {{host[1]}} {{host[2]}} {{host[3]}}\")
"
    )
}

/// A float arm over an `f16` is an `f16` constant, and a constant declared
/// `f32` is refused there as storing it is.
#[test]
fn a_float_arm_over_an_f16_compares_at_its_width() {
    let program = half_program("2.5");
    assert_gpu_wgsl_valid(&program);
    let wgsl = compile_to_wgsl(&program);
    for constant in ["== 0.1h", "== 1.5h", "== 2.5h"] {
        assert!(wgsl.contains(constant), "'{constant}' is in:\n{wgsl}");
    }
    assert_only_refusal(
        "MER_TYP_062",
        &half_program("SINGLE"),
        "SINGLE: out",
        "Pattern type mismatch: expected f16, got f32",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_float_arm_over_an_f16_matches_on_the_gpu() {
    assert_gpu_runs_with_output(&half_program("2.5"), "1 2 3 0");
}

#[test]
fn a_wide_constant_arm_in_a_kernel_is_refused() {
    for (element, wide) in [("f32", "f64"), ("float", "f64"), ("f32", "float")] {
        let code = format!(
            "
use system.collections.array

const WIDE {wide} = 1.1

fn main()
    gpu let xs = Array<f32, 4>(1.1, 2.2, 3.3, 0.5)
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        let x {element} = xs[i]
        match x
            WIDE: out[i] = 1
            _: out[i] = 0
    let host = out
    println(f\"{{host[0]}}\")
"
        );
        assert_only_refusal(
            "MER_TYP_062",
            &code,
            "WIDE: out",
            &format!("Pattern type mismatch: expected {element}, got {wide}"),
        );
    }
}

#[test]
fn a_float_arm_past_the_device_range_is_refused_at_the_arm() {
    assert_only_refusal(
        "MER_TAR_009",
        "
use system.collections.array

fn main()
    gpu let xs = Array<f32, 4>(1.1, 2.2, 3.3, 0.5)
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        match xs[i]
            1.0e300: out[i] = 1
            _: out[i] = 0
    let host = out
    println(f\"{host[0]}\")
",
        "1.0e300: out",
        "device code holds every float in 32 bits, where 1e300 exceeds the f32 range \
         [-3.4028235e38, 3.4028235e38] and would be infinity",
    );
}
