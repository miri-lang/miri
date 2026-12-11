// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` bound to an operator applied to constants holds the operator's
//! result: float arithmetic, string concatenation, `not`/`and`/`or` and the
//! comparisons. A float result is computed at the binding's width, one
//! operation at a time, as the program would compute it.

use crate::integration::utils::{assert_refused_at, assert_runs_with_output};

#[test]
fn const_bound_to_float_string_or_bool_operators_holds_the_result() {
    assert_runs_with_output(
        r#"
use system.io
use system.math

const TAU = PI * 2.0
const HALF = 1.0 / 2.0
const GREETING = "a" + "b"
const QUIET = not true

fn main()
    println(f"{TAU} {HALF} {GREETING} {QUIET}")
"#,
        "6.283185307179586 0.5 ab false",
    );
}

#[test]
fn const_array_of_folded_floats_is_read_by_a_function() {
    assert_runs_with_output(
        r#"
use system.io
use system.math

const ANGLES = [PI / 2.0, PI]

fn quarter() float
    ANGLES[0]

fn main()
    println(f"{quarter()} {ANGLES[1]}")
"#,
        "1.5707963267948966 3.141592653589793",
    );
}

#[test]
fn const_float_arithmetic_matches_the_run_time_result_at_each_width() {
    // Each function computes at run time what the matching `const` folds.
    // `0.3 * 3.0` at `f32` multiplies the `f32` nearest `0.3`, which gives
    // `0.90000004` where rounding the `f64` product gives `0.9`; the `const`
    // must agree with the former.
    assert_runs_with_output(
        r#"
use system.io
use system.math

const NINE f32 = 0.3 * 3.0
const THIRD_PI f32 = PI / 3.0
const SPREAD f32 = 0.1 * 3.0 - 0.7 % 0.3
const WIDE = 0.1 + 0.2 * 3.0 / 7.0

fn nine(a f32) f32
    a * 3.0

fn third_pi(p f32) f32
    p / 3.0

fn spread(a f32, b f32) f32
    a * 3.0 - b % 0.3

fn wide(a float, b float) float
    a + b * 3.0 / 7.0

fn main()
    let narrow = NINE == nine(0.3) and THIRD_PI == third_pi(PI) and SPREAD == spread(0.1, 0.7)
    println(f"{NINE} {THIRD_PI} {SPREAD} {WIDE} {narrow and WIDE == wide(0.1, 0.2)}")
"#,
        "0.90000004 1.0471976 0.20000005 0.18571428571428572 true",
    );
}

#[test]
fn const_bound_to_boolean_operators_holds_the_result() {
    assert_runs_with_output(
        r#"
use system.io

const DEBUG = false
const QUIET = not DEBUG
const BOTH = QUIET and DEBUG
const EITHER = QUIET or DEBUG

fn main()
    println(f"{QUIET} {BOTH} {EITHER}")
"#,
        "true false true",
    );
}

#[test]
fn const_bound_to_a_comparison_of_constants_holds_the_result() {
    assert_runs_with_output(
        r#"
use system.io
use system.math

const LIMIT = 3
const BIG = PI > 3.0
const SMALL = LIMIT < 2
const SAME = "ab" == "a" + "b"
const FIRST = "apple" < "banana"
const FLAGS = true != false

fn main()
    println(f"{BIG} {SMALL} {SAME} {FIRST} {FLAGS}")
"#,
        "true false true true true",
    );
}

#[test]
fn const_folding_a_call_into_arithmetic_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn seven() float
    7.0

const TWICE = seven() * 2.0

fn main()
    println(f"{TWICE}")
"#;
    assert_refused_at(code, "MER_TYP_096", "const TWICE");
}

#[test]
fn const_concatenating_a_call_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn name() String
    "miri"

const GREETING = "hello " + name()

fn main()
    println(GREETING)
"#;
    assert_refused_at(code, "MER_TYP_096", "const GREETING");
}
