// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` bound to an operator applied to constants holds the operator's
//! result: float arithmetic, string concatenation, `not`/`and`/`or` and the
//! comparisons. A float result is computed at the binding's width, one
//! operation at a time, as the program would compute it.

use crate::integration::utils::{assert_only_refusal, assert_refused_at, assert_runs_with_output};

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
    var s = 0.0
    for i in 0..7
        s += 1.0
    s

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
    var s = ""
    for c in ["m", "i", "r", "i"]
        s += c
    s

const GREETING = "hello " + name()

fn main()
    println(GREETING)
"#;
    assert_refused_at(code, "MER_TYP_096", "const GREETING");
}

#[test]
fn const_bound_to_bitwise_repetition_or_conditional_holds_the_result() {
    assert_runs_with_output(
        r#"
use system.io

const A = 1
const B = 4
const MASK = A | B
const REP = "ab" * 2
const PICK = 1 if true else 2

fn main()
    println(f"{MASK} {REP} {PICK}")
"#,
        "5 abab 1",
    );
}

#[test]
fn const_bitwise_fold_matches_the_run_time_result_at_each_width() {
    // Each function computes at run time what the matching `const` folds:
    // `~` flips every bit of the binding's width, so `~0` is `255` as a `u8`
    // and `-1` as an `i8`.
    assert_runs_with_output(
        r#"
use system.io

const ZERO u8 = 0
const ALL u8 = ~ZERO
const LOW u8 = ~ZERO & 15
const FIVE i8 = 5
const NOT_FIVE i8 = ~FIVE
const MIXED = (A | B) ^ 3
const A = 12
const B = 3

fn all(z u8) u8
    ~z

fn not_five(f i8) i8
    ~f

fn main()
    let same = ALL == all(ZERO) and NOT_FIVE == not_five(FIVE)
    println(f"{ALL} {LOW} {NOT_FIVE} {MIXED} {same}")
"#,
        "255 15 -6 12 true",
    );
}

#[test]
fn const_conditional_takes_the_branch_its_constant_condition_chooses() {
    assert_runs_with_output(
        r#"
use system.io

const DEBUG = false
const LEVEL = 3 if DEBUG else 1
const LABEL = "verbose" unless not DEBUG else "quiet"
const SCALE = (2 if DEBUG else 5) * 10
const NAME = if DEBUG: "debug" else: "release"

fn main()
    println(f"{LEVEL} {LABEL} {SCALE} {NAME}")
"#,
        "1 quiet 50 release",
    );
}

#[test]
fn const_repetition_by_zero_is_the_empty_string() {
    assert_runs_with_output(
        r#"
use system.io

const NONE = 0
const EMPTY = "ab" * NONE

fn main()
    println(f"[{EMPTY}] {EMPTY.length()}")
"#,
        "[] 0",
    );
}

#[test]
fn const_conditional_with_a_call_in_a_branch_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn seven() int
    var s = 0
    for i in 0..7
        s += 1
    s

const PICK = 1 if true else seven()

fn main()
    println(f"{PICK}")
"#;
    assert_refused_at(code, "MER_TYP_096", "const PICK");
}

#[test]
fn const_bitwise_with_a_call_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn seven() int
    var s = 0
    for i in 0..7
        s += 1
    s

const MASK = 1 | seven()

fn main()
    println(f"{MASK}")
"#;
    assert_refused_at(code, "MER_TYP_096", "const MASK");
}

#[test]
fn const_repetition_by_a_call_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn three() int
    var s = 0
    for i in 0..3
        s += 1
    s

const REP = "ab" * three()

fn main()
    println(REP)
"#;
    assert_refused_at(code, "MER_TYP_096", "const REP");
}

/// The help a refusal gives, which every refusal carries.
fn help_of(diagnostic: &miri::diagnostics::json::JsonDiagnostic) -> &str {
    diagnostic.help.as_deref().unwrap_or_default()
}

#[test]
fn const_float_arithmetic_giving_nan_is_refused_naming_the_nan() {
    let code = r#"
use system.io
use system.math

const BAD = INF - INF

fn main()
    println(f"{BAD}")
"#;
    let refusal = assert_only_refusal(
        "MER_TYP_096",
        code,
        "const BAD",
        "'BAD' is a `const`, but its value is NaN: the `-` in its initializer gives NaN, \
         which is no number and is not equal to itself, so no `const` holds one",
    );
    assert_eq!(
        help_of(&refusal),
        "a value that may be missing is an optional, which every reader has to handle: \
         return `None` from a function, `fn bad() float?`, and call it where 'BAD' is read"
    );
}

#[test]
fn const_nan_at_f32_offers_an_optional_of_that_width() {
    let code = r#"
use system.io

const ZERO f32 = 0.0
const RATIO = ZERO / ZERO

fn main()
    println(f"{RATIO}")
"#;
    let refusal = assert_refused_at(code, "MER_TYP_096", "const RATIO");
    assert!(refusal
        .message
        .contains("the `/` in its initializer gives NaN"));
    assert!(
        help_of(&refusal).contains("`fn ratio() f32?`"),
        "{refusal:#?}"
    );
}

#[test]
fn const_nan_inside_a_conditional_or_an_array_is_refused_naming_the_nan() {
    for (declaration, marker) in [
        (
            "const PICK = 1.0 if DEBUG else (INF - INF) * 2.0",
            "const PICK",
        ),
        ("const ROW = [1.0, 0.0 * INF]", "const ROW"),
    ] {
        let code = format!(
            "use system.io\nuse system.math\n\nconst DEBUG = true\n{declaration}\n\n\
             fn main()\n    println(\"done\")\n"
        );
        let refusal = assert_refused_at(&code, "MER_TYP_096", marker);
        assert!(
            refusal.message.contains("but its value is NaN"),
            "{declaration}: {refusal:#?}"
        );
    }
}

#[test]
fn const_integer_result_out_of_its_type_is_refused_naming_the_overflow() {
    let code = r#"
use system.io

const ONE u8 = 1
const WIDE = ONE + ~ONE + 1

fn main()
    println(f"{WIDE}")
"#;
    let refusal = assert_only_refusal(
        "MER_TYP_096",
        code,
        "const WIDE",
        "'WIDE' is a `const`, but its value overflows: the `+` in its initializer gives 256, \
         which `u8` cannot hold, and the program would stop on the overflow",
    );
    assert_eq!(
        help_of(&refusal),
        "declare the constants it computes from at a type wide enough for every step, or \
         change the arithmetic so every step stays inside `u8`"
    );
}

#[test]
fn const_integer_division_by_a_zero_constant_is_refused_naming_the_division() {
    let code = r#"
use system.io

const ONE u8 = 1
const NOTHING u8 = 0
const SHARE = ~ONE / NOTHING

fn main()
    println(f"{SHARE}")
"#;
    let refusal = assert_only_refusal(
        "MER_TYP_096",
        code,
        "const SHARE",
        "'SHARE' is a `const`, but its value is a division by zero: the `/` in its \
         initializer divides by zero, and the program would stop on it",
    );
    assert_eq!(
        help_of(&refusal),
        "change the divisor to a constant other than zero"
    );
}

#[test]
fn const_repetition_by_a_negative_count_is_refused_naming_the_count() {
    let code = r#"
use system.io

const BACKWARDS = "ab" * -1

fn main()
    println(BACKWARDS)
"#;
    let refusal = assert_only_refusal(
        "MER_TYP_096",
        code,
        "const BACKWARDS",
        "'BACKWARDS' is a `const`, but its value is a string repeated -1 times: a repetition \
         count must be zero or more, and the program would stop on a negative one",
    );
    assert_eq!(
        help_of(&refusal),
        "repeat the string zero or more times; zero times is the empty string"
    );
}

#[test]
fn const_repetition_past_the_compile_time_limit_is_refused_naming_the_limit() {
    let code = r#"
use system.io

const HUGE = "x" * 1048577

fn main()
    println(f"{HUGE.length()}")
"#;
    let refusal = assert_only_refusal(
        "MER_TYP_096",
        code,
        "const HUGE",
        "'HUGE' is a `const`, but its value is a string of 1048577 bytes, longer than the \
         1 MiB the compiler builds a repeated string to",
    );
    assert_eq!(
        help_of(&refusal),
        "build it while the program runs: return the value from a function, `fn huge()`, and \
         call it where 'HUGE' is read, or bind it with `let` in the function that uses it."
    );
}

#[test]
fn const_overflow_inside_a_bitwise_operation_is_refused_once_where_written() {
    let code = r#"
use system.io

const MOST i128 = 170141183460469231731687303715884105727
const DOUBLED = MOST * 2 | 0

fn main()
    println(f"{DOUBLED}")
"#;
    assert_refused_at(code, "MER_TYP_065", "const DOUBLED");
    let reported = crate::utils::miri_check_json(code).diagnostics;
    assert_eq!(reported.len(), 1, "{reported:#?}");
}
