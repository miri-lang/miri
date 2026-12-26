// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A number written in the source takes the width of the place it goes to,
//! and where that place declares an optional it takes the payload's width:
//! a `const` declared without a type and arithmetic of written numbers do,
//! as a literal does. The rule holds for a value stored alone and for a
//! branch of an `if` or a `match`, whichever branch comes first, and at a
//! binding, an argument, a returned value and a field. A value whose number
//! does not fit the payload, or that already has another width, is still
//! refused.

use super::super::utils::*;

#[test]
fn an_untyped_float_const_takes_the_width_of_a_declared_f32_optional() {
    assert_runs_with_output(
        r#"
const GONE = -1.0

fn main()
    let v f32 = 0.5
    let lone f32? = GONE
    let after f32? = v if false else GONE
    let before f32? = GONE if false else v
    println(f"{lone} {after} {before}")
"#,
        "Some(-1.0) Some(-1.0) Some(0.5)",
    );
}

#[test]
fn an_untyped_integer_const_takes_the_width_of_a_declared_i32_optional() {
    assert_runs_with_output(
        r#"
const MISSING = -1

fn main()
    let w i32 = 3
    let lone i32? = MISSING
    let after i32? = w if false else MISSING
    let before i32? = MISSING if false else w
    println(f"{lone} {after} {before}")
"#,
        "Some(-1) Some(-1) Some(3)",
    );
}

#[test]
fn an_untyped_const_branch_of_a_match_takes_the_payload_width() {
    assert_runs_with_output(
        r#"
const GONE = -1.0
const MISSING = -1

fn main()
    let k = 2
    let v f32 = 0.5
    let x f32? = match k
        1: v
        _: GONE
    let w i32 = 3
    let n i32? = match k
        2: MISSING
        _: w
    println(f"{x} {n}")
"#,
        "Some(-1.0) Some(-1)",
    );
}

#[test]
fn an_untyped_const_takes_the_payload_width_of_a_parameter_a_return_and_a_field() {
    assert_runs_with_output(
        r#"
const GONE = -1.0
const MISSING = -1

struct Pair
    x f32?
    n i32?

fn show(x f32?, n i32?)
    println(f"{x} {n}")

fn gone() f32?
    return GONE

fn missing() i32?
    MISSING

fn main()
    show(GONE, MISSING)
    println(f"{gone()} {missing()}")
    let p = Pair(x: GONE, n: MISSING)
    println(f"{p.x} {p.n}")
"#,
        "Some(-1.0) Some(-1)\nSome(-1.0) Some(-1)\nSome(-1.0) Some(-1)",
    );
}

#[test]
fn arithmetic_of_written_numbers_takes_the_width_of_a_declared_optional() {
    assert_runs_with_output(
        r#"
fn main()
    let a f32? = 1.5 + 2.0
    let b i8? = 3 * 4
    println(f"{a} {b}")
"#,
        "Some(3.5) Some(12)",
    );
}

#[test]
fn an_untyped_const_too_wide_for_the_payload_is_refused() {
    assert_compiler_error(
        r#"
const BIG = 300

fn main()
    let x i8? = BIG
    println(f"{x}")
"#,
        "expected i8?, got int",
    );
}

#[test]
fn a_typed_const_branch_beside_a_narrower_value_is_refused() {
    assert_compiler_error(
        r#"
const GONE f64 = -1.0

fn main()
    let v f32 = 0.5
    let y f32? = v if true else GONE
    println(f"{y}")
"#,
        "expected f32?, got f64",
    );
}
