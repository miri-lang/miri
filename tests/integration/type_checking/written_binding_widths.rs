// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` or `let` declared without a type and bound to a number takes the
//! width of each place it is used when its value is one of that width's, in
//! every position a number written in the source takes a width: a store, an
//! argument, a variant payload, a collection element beside `None`, an
//! operand beside a number of that width, arithmetic, and the default of
//! `??`. One whose value is not keeps its own width, so a store refuses it
//! and an operator computes the two at the wider width.

use super::super::utils::*;

/// Every value at the edge of `i8`, `u8`, `i32` and `f32`, read in each
/// position, from a `const` and from a `let`.
fn edge_values_program(declarations: &str, body_declarations: &str) -> String {
    format!(
        r#"
use system.collections.list
{declarations}
fn take_u8(v u8) u8
    return v

fn take_i8(v i8) i8
    return v

fn take_f32(v f32) f32
    return v

fn main()
{body_declarations}
    let a i8 = TOP_I8
    let b u8 = take_u8(TOP_U8)
    let c i32? = Some(TOP_I32)
    let d [i8?; 2] = [LOW_I8, None]
    let e List<u8?> = List([TOP_U8, None])
    let one i8 = take_i8(1)
    let f i8 = one - TOP_I8
    let g i8 = LOW_I8 + 0
    let none i32? = None
    let h i32 = none ?? TOP_I32
    let k f32 = take_f32(NEAR_F32)
    let m f32? = Some(NEAR_F32)
    println(f"{{a}} {{b}} {{c}} {{d[0]}} {{e[0]}} {{f}} {{g}} {{h}} {{k > 2.9e38}} {{m != None}}")
"#
    )
}

const EDGE_OUTPUT: &str =
    "127 255 Some(2147483647) Some(-128) Some(255) -126 -128 2147483647 true true";

#[test]
fn an_untyped_const_at_the_edge_of_a_width_takes_it_in_every_position() {
    let declarations = "
const TOP_I8 = 127
const LOW_I8 = -128
const TOP_U8 = 255
const TOP_I32 = 2147483647
const NEAR_F32 = 3.0e38
";
    assert_runs_with_output(&edge_values_program(declarations, ""), EDGE_OUTPUT);
}

#[test]
fn an_untyped_let_at_the_edge_of_a_width_takes_it_in_every_position() {
    let body_declarations = "
    let TOP_I8 = 127
    let LOW_I8 = -128
    let TOP_U8 = 255
    let TOP_I32 = 2147483647
    let NEAR_F32 = 3.0e38";
    let program = ["TOP_I8", "LOW_I8", "TOP_U8", "TOP_I32", "NEAR_F32"]
        .iter()
        .fold(
            edge_values_program("", body_declarations),
            |program, name| program.replace(name, &name.to_lowercase()),
        );
    assert_runs_with_output(&program, EDGE_OUTPUT);
}

#[test]
fn an_untyped_const_one_past_the_top_of_i8_is_refused_as_a_store() {
    assert_compiler_error(
        r#"
const OVER = 128

fn main()
    let a i8 = OVER
    println(f"{a}")
"#,
        "Type mismatch for variable 'a': expected i8, got int",
    );
}

#[test]
fn an_untyped_let_one_below_the_bottom_of_i8_is_refused_as_an_argument() {
    assert_compiler_error(
        r#"
fn take(v i8) i8
    return v

fn main()
    let under = -129
    println(f"{take(under)}")
"#,
        "Type mismatch for argument 'v': expected i8, got int",
    );
}

#[test]
fn an_untyped_negative_const_is_refused_as_an_unsigned_payload() {
    assert_compiler_error(
        r#"
const MINUS = -1

fn main()
    let z u8? = Some(MINUS)
    println(f"{z}")
"#,
        "Type mismatch for variable 'z': expected u8?, got int?",
    );
}

#[test]
fn an_untyped_let_one_past_the_top_of_u8_is_refused_as_an_element_beside_none() {
    assert_compiler_error(
        r#"
fn main()
    let over = 256
    let z [u8?; 2] = [over, None]
    println(f"{z[0]}")
"#,
        "they are declared `u8?`, but this one is `int`",
    );
}

#[test]
fn arithmetic_on_an_untyped_const_past_i32_is_refused_as_an_i32_store() {
    assert_compiler_error(
        r#"
const OVER = 2147483648

fn main()
    let z i32 = OVER + 0
    println(f"{z}")
"#,
        "Type mismatch for variable 'z': expected i32, got int",
    );
}

#[test]
fn an_untyped_let_past_i32_is_refused_as_the_default_of_an_i32_optional() {
    assert_compiler_error(
        r#"
fn main()
    let over = 2147483648
    let o i32? = None
    let z = o ?? over
    println(f"{z}")
"#,
        "Option contains i32, but default value is int",
    );
}

/// An operator beside a narrow operand computes at `int` when the binding's
/// value is not one of the narrow width's, so nothing wraps or traps.
#[test]
fn an_untyped_binding_outside_a_width_keeps_int_beside_an_operand_of_that_width() {
    assert_runs_with_output(
        r#"
const OVER = 128

fn take_i8(v i8) i8
    return v

fn take_u8(v u8) u8
    return v

fn main()
    let minus = -1
    let x = take_i8(1)
    let y = take_u8(1)
    println(f"{x + OVER} {y + minus}")
"#,
        "129 0",
    );
}

#[test]
fn an_untyped_let_past_f32_is_refused_as_a_store_and_an_argument() {
    assert_compiler_error(
        r#"
fn main()
    let huge = 1.0e300
    let z f32 = huge
    println(f"{z}")
"#,
        "Type mismatch for variable 'z': expected f32, got float",
    );
    assert_compiler_error(
        r#"
fn take(v f32) f32
    return v

fn main()
    let huge = 1.0e300
    println(f"{take(huge)}")
"#,
        "Type mismatch for argument 'v': expected f32, got float",
    );
}

/// A float binding past `f32` keeps `float` beside an `f32` operand, so the
/// two compute at `float` and the sum is the number written, never infinity.
#[test]
fn an_untyped_binding_past_f32_beside_an_f32_operand_computes_at_float() {
    assert_runs_with_output(
        r#"
const HUGE = 1.0e300

fn take(v f32) f32
    return v

fn main()
    let huge = 1.0e300
    let x = take(1.0)
    println(f"{x + HUGE == 1.0e300} {x + huge == 1.0e300}")
"#,
        "true true",
    );
}

#[test]
fn an_untyped_const_past_f32_beside_an_f32_operand_is_refused_as_an_f32_store() {
    assert_compiler_error(
        r#"
const HUGE = 1.0e300

fn take(v f32) f32
    return v

fn main()
    let x = take(1.0)
    let z f32 = x + HUGE
    println(f"{z}")
"#,
        "Type mismatch for variable 'z': expected f32, got float",
    );
}

#[test]
fn an_untyped_binding_past_f32_is_refused_in_a_compound_assignment_to_an_f32() {
    for declarations in [
        ("const HUGE = 1.0e300", "", "HUGE"),
        ("", "    let huge = 1.0e300", "huge"),
    ] {
        let (module, body, name) = declarations;
        assert_compiler_error(
            &format!(
                r#"
{module}

fn take(v f32) f32
    return v

fn main()
{body}
    var y = take(1.0)
    y += {name}
    println(f"{{y}}")
"#
            ),
            "cannot assign float to f32",
        );
    }
}

#[test]
fn an_untyped_const_past_f32_is_refused_as_the_default_of_an_f32_optional() {
    assert_compiler_error(
        r#"
const HUGE = 1.0e300

fn main()
    let o f32? = None
    println(f"{o ?? HUGE}")
"#,
        "Option contains f32, but default value is float",
    );
}

#[test]
fn arithmetic_on_an_untyped_binding_past_f32_is_refused_as_an_f32_store() {
    for declarations in [
        ("const HUGE = 1.0e300", "", "HUGE"),
        ("", "    let huge = 1.0e300", "huge"),
    ] {
        let (module, body, name) = declarations;
        assert_compiler_error(
            &format!(
                r#"
{module}

fn main()
{body}
    let z f32 = {name} * 1.0
    println(f"{{z}}")
"#
            ),
            "Type mismatch for variable 'z': expected f32, got float",
        );
    }
}

/// Narrowing written with `as` is on purpose, so it is accepted and gives
/// infinity.
#[test]
fn an_untyped_binding_past_f32_narrowed_with_as_gives_infinity() {
    assert_runs_with_output(
        r#"
const HUGE = 1.0e300

fn main()
    let huge = 1.0e300
    let a f32 = HUGE as f32
    let b f32 = huge as f32
    println(f"{a} {b}")
"#,
        "inf inf",
    );
}

#[test]
fn an_untyped_binding_that_fits_f32_takes_f32_beside_an_f32_operand() {
    assert_runs_with_output(
        r#"
const NEAR = 3.0e38

fn take(v f32) f32
    return v

fn main()
    let near = 3.0e38
    let x = take(-1.0e38)
    var y = take(-1.0e38)
    y += NEAR
    let o f32? = None
    let a f32 = x + NEAR
    let b f32 = x + near
    let c f32 = o ?? NEAR
    let d f32 = NEAR * 1.0
    println(f"{a > 1.0e38} {b > 1.0e38} {c > 2.9e38} {d > 2.9e38} {y > 1.0e38}")
"#,
        "true true true true true",
    );
}

/// A function a kernel calls runs on the device, so a float binding past
/// `f32` beside an `f32` operand there computes at `float` and the `f32`
/// return refuses it.
#[test]
fn an_untyped_const_past_f32_beside_an_f32_operand_in_device_code_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.array

const BIG = 1.0e300

fn pick(i int) f32
    let x = i as f32
    return x + BIG

fn main()
    gpu var ys = Array<f32, 3>()
    forall i in 0..3
        ys[i] = pick(i)
"#,
        "Invalid return type: expected f32, got float",
    );
}

/// On the device `float` is held in 32 bits, so a binding past `f32` does
/// not take a `float` declared there either, and is refused where it is
/// read.
#[test]
fn an_untyped_const_past_f32_stored_as_a_float_in_device_code_is_refused() {
    let diagnostic = assert_refused_at(
        r#"
use system.collections.array

const BIG = 1.0e300

fn pick(i int) float
    let x float = BIG
    return x + i as float

fn main()
    gpu var ys = Array<float, 3>()
    forall i in 0..3
        ys[i] = pick(i)
"#,
        "MER_TAR_009",
        "let x float = BIG",
    );
    assert!(
        diagnostic.message.contains("1e300") && diagnostic.message.contains("f32"),
        "{}",
        diagnostic.message
    );
}

/// The two ways a condition is known: written as a literal, so the
/// conditional folds to a compile-time value, and returned from a call, so
/// it does not.
const FLAG_FORMS: [&str; 2] = ["let flag = true", "let flag = yes()"];

/// `body`, run in `main` after `flag` is declared in `flag_form`, beside a
/// `yes` the run-time form calls and a `take` that receives an `f32`.
fn with_flag(flag_form: &str, body: &str) -> String {
    format!(
        r#"
fn yes() bool
    return true

fn take(x f32) f32
    return x

fn main()
    {flag_form}
{body}
"#
    )
}

/// A conditional with a declared `f64` branch is an `f64` whether or not its
/// condition is known, so the binding it initializes is no number written in
/// the source, and an `f32` store refuses it in both forms.
#[test]
fn a_folded_conditional_over_a_declared_f64_is_refused_as_an_f32_store() {
    for flag_form in FLAG_FORMS {
        let source = with_flag(
            flag_form,
            "    let f f32 = 1.0
    let d f64 = 16777217.0
    let c = d if flag else f
    let g f32 = c
    println(f\"{c} {g}\")",
        );
        assert_only_refusal(
            "MER_TYP_002",
            &source,
            "let g f32",
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
}

/// A binding that names a declared `f64`, directly or through arithmetic, is
/// that `f64` too.
#[test]
fn a_binding_folded_from_a_declared_f64_is_refused_as_an_f32_store() {
    for initializer in ["d", "d * 1.0", "-d"] {
        let source = with_flag(
            FLAG_FORMS[0],
            &format!(
                "    let d f64 = 16777217.0
    let c = {initializer}
    let g f32 = c
    println(f\"{{c}} {{g}} {{flag}}\")"
            ),
        );
        assert_only_refusal(
            "MER_TYP_002",
            &source,
            "let g f32",
            "Type mismatch for variable 'g': expected f32, got f64",
        );
    }
}

/// A conditional over two numbers written in the source is one too, folded
/// or not, so it takes the `f32` it is stored at and passed as.
#[test]
fn a_folded_conditional_over_written_numbers_takes_an_f32_place() {
    let source = with_flag(
        FLAG_FORMS[0],
        "    let c = 1.5 if flag else 2.5
    let g f32 = c
    println(f\"{c} {g} {take(c)}\")",
    );
    assert_runs_with_output(&source, "1.5 1.5 1.5");
}

/// A `match` with a declared `f64` arm is an `f64`, its scrutinee known or
/// not.
#[test]
fn a_folded_match_over_a_declared_f64_is_refused_as_an_f32_store() {
    let source = with_flag(
        FLAG_FORMS[0],
        "    let f f32 = 1.0
    let d f64 = 16777217.0
    let k = 2
    let c = match k
        1: f
        _: d
    let g f32 = c
    println(f\"{c} {g} {flag}\")",
    );
    assert_only_refusal(
        "MER_TYP_002",
        &source,
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
}

#[test]
fn a_folded_if_over_a_declared_i64_is_refused_as_an_i32_store() {
    for flag_form in FLAG_FORMS {
        let source = with_flag(
            flag_form,
            "    let d i64 = 5
    let c = if flag
        d
    else
        1
    let g i32 = c
    println(f\"{c} {g}\")",
        );
        assert_only_refusal(
            "MER_TYP_002",
            &source,
            "let g i32",
            "Type mismatch for variable 'g': expected i32, got i64",
        );
    }
}

/// A declared `f64` two folds deep, read through a second binding, is still
/// an `f64`.
#[test]
fn a_nested_folded_conditional_over_a_declared_f64_is_refused_as_an_f32_store() {
    let source = with_flag(
        FLAG_FORMS[0],
        "    let f f32 = 1.0
    let d f64 = 16777217.0
    let c = f if not flag else (d if flag else 2.0)
    let e = c
    let g f32 = e
    println(f\"{c} {g}\")",
    );
    assert_only_refusal(
        "MER_TYP_002",
        &source,
        "let g f32",
        "Type mismatch for variable 'g': expected f32, got f64",
    );
}

/// The folded `f64` is refused in every `f32` place: as an argument, as the
/// value of a function returning `f32`, and as an element of an `f32` array.
#[test]
fn a_folded_conditional_over_a_declared_f64_is_refused_in_every_f32_place() {
    let folded = "    let f f32 = 1.0
    let d f64 = 16777217.0
    let c = d if flag else f";
    let argument = with_flag(
        FLAG_FORMS[0],
        &format!("{folded}\n    println(f\"{{take(c)}}\")"),
    );
    assert_only_refusal(
        "MER_TYP_002",
        &argument,
        "take(c)",
        "Type mismatch for argument 'x': expected f32, got f64",
    );
    let returned = format!(
        r#"
fn give() f32
    let flag = true
{folded}
    return c

fn main()
    println(f"{{give()}}")
"#
    );
    assert_only_refusal(
        "MER_TYP_002",
        &returned,
        "return c",
        "Invalid return type: expected f32, got f64",
    );
    let element = with_flag(
        FLAG_FORMS[0],
        &format!("{folded}\n    let xs [f32; 1] = [c]\n    println(f\"{{xs[0]}}\")"),
    );
    assert_only_refusal(
        "MER_TYP_002",
        &element,
        "let xs",
        "Type mismatch for variable 'xs': expected [f32; 1], got [f64; 1]",
    );
}
