// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A number written in the source takes the width of the place it goes to
//! when it is the payload of a variant or an element of a collection literal
//! stored where an optional is declared: a `const` or `let` declared without
//! a type, and arithmetic of written numbers, take the payload's width as a
//! literal does. One whose value does not fit the payload is still refused,
//! and so is a binding declared with its own width.

use super::super::utils::*;

#[test]
fn an_untyped_const_in_some_takes_the_declared_payload_width() {
    assert_runs_with_output(
        r#"
const GONE = -1.0
const MISSING = -1

fn main()
    let s f32? = Some(GONE)
    let n i8? = Some(MISSING)
    let t f32? = Some(GONE * 2.0)
    let m i8? = Some(-MISSING)
    println(f"{s} {n} {t} {m}")
"#,
        "Some(-1.0) Some(-1) Some(-2.0) Some(1)",
    );
}

#[test]
fn an_untyped_const_in_a_variant_payload_takes_the_declared_width() {
    assert_runs_with_output(
        r#"
const MISSING = -1

fn main()
    let r Result<i8?, String> = Result.Ok(MISSING)
    let q Result<i8, String> = Result.Ok(MISSING)
    match r
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)
    match q
        Result.Ok(v): println(f"{v}")
        Result.Err(e): println(e)
"#,
        "Some(-1)\n-1",
    );
}

#[test]
fn an_untyped_const_list_element_takes_the_declared_payload_width() {
    assert_runs_with_output(
        r#"
use system.collections.list

const GONE = -1.0
const MISSING = -1

fn main()
    let g [i32?] = List([MISSING, 2])
    let j List<f32?> = List([GONE, 0.5])
    println(f"{g[0]} {g[1]} {j[0]} {j[1]}")
"#,
        "Some(-1) Some(2) Some(-1.0) Some(0.5)",
    );
}

#[test]
fn an_untyped_const_array_element_beside_none_takes_the_payload_width() {
    assert_runs_with_output(
        r#"
const MISSING = -1

fn main()
    let k [i32?; 3] = [MISSING, None, 7]
    println(f"{k[0]} {k[1]} {k[2]}")
"#,
        "Some(-1) None Some(7)",
    );
}

#[test]
fn an_untyped_float_const_payload_is_held_at_f32() {
    assert_runs_with_output(
        r#"
use system.collections.list

const THIRD = 0.1

fn main()
    let s f32? = Some(THIRD)
    let j List<f32?> = List([THIRD, 0.5])
    match s
        Some(v): println(f"{v as f64}")
        None: println("none")
    match j[0]
        Some(v): println(f"{v as f64}")
        None: println("none")
"#,
        "0.10000000149011612\n0.10000000149011612",
    );
}

#[test]
fn an_untyped_const_too_wide_for_a_variant_payload_is_refused() {
    assert_compiler_error(
        r#"
const BIG = 300

fn main()
    let x i8? = Some(BIG)
    println(f"{x}")
"#,
        "expected i8?, got int?",
    );
}

#[test]
fn an_untyped_const_element_too_wide_for_the_payload_is_refused() {
    assert_compiler_error(
        r#"
const BIG = 300

fn main()
    let k [i8?; 2] = [BIG, None]
    println(f"{k[0]}")
"#,
        "they are declared `i8?`, but this one is `int`",
    );
}

#[test]
fn an_untyped_let_payload_takes_the_declared_payload_width() {
    assert_runs_with_output(
        r#"
fn main()
    let n = -1
    let s i8? = Some(n)
    let k [i8?; 2] = [n, None]
    println(f"{s} {k[0]} {k[1]}")
"#,
        "Some(-1) Some(-1) None",
    );
}

#[test]
fn a_binding_declared_with_its_own_width_is_refused_as_a_narrower_payload() {
    assert_compiler_error(
        r#"
fn main()
    let n int = -1
    let s i8? = Some(n)
    println(f"{s}")
"#,
        "expected i8?, got int?",
    );
}

#[test]
fn an_untyped_float_const_past_f32_is_refused_as_an_f32_payload() {
    assert_compiler_error(
        r#"
const HUGE = 1.0e300

fn main()
    let s f32? = Some(HUGE)
    println(f"{s}")
"#,
        "expected f32?, got float?",
    );
    assert_compiler_error(
        r#"
const HUGE = 1.0e300

fn main()
    let k [f32?; 2] = [HUGE, None]
    println(f"{k[0]}")
"#,
        "they are declared `f32?`, but this one is `float`",
    );
}
