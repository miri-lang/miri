// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name in a match arm that names a `const` in scope compares the matched
//! value with that constant, as the literal it holds would; any other name
//! binds the value.

use super::utils::*;
use crate::integration::gpu::device::assert_gpu_runs_with_output;
use crate::integration::gpu::helpers::assert_gpu_wgsl_valid;

const PIECES: &str = "
const CELL = 1
const TUBE = 2
";

/// `PIECES`, then `body`, then a line printing `width` of 1, 2 and 3.
fn pieces_program(body: &str) -> String {
    format!("{PIECES}\n{body}\nprintln(f\"{{width(1)}} {{width(2)}} {{width(3)}}\")\n")
}

#[test]
fn a_constant_in_an_arm_compares_with_the_matched_value() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        CELL: 10
        TUBE: 20
        _: 30
",
    );
    assert_runs_with_output(&program, "10 20 30");
}

#[test]
fn alternatives_naming_constants_compare_with_each() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        CELL | TUBE: 10
        _: 30
",
    );
    assert_runs_with_output(&program, "10 10 30");
}

#[test]
fn a_constant_beside_a_literal_in_alternatives_compares() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        CELL | 3: 10
        _: 30
",
    );
    assert_runs_with_output(&program, "10 30 10");
}

#[test]
fn an_arm_body_reads_the_constant_it_compared_with() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        TUBE: TUBE * 100
        n: n
",
    );
    assert_runs_with_output(&program, "1 200 3");
}

#[test]
fn a_constant_declared_in_the_function_compares() {
    assert_runs_with_output(
        "
fn width(piece int) int
    const CELL = 1
    match piece
        CELL: 10
        _: 30

println(f\"{width(1)} {width(2)}\")
",
        "10 30",
    );
}

#[test]
fn a_constant_in_a_payload_compares_with_the_payload() {
    let program = pieces_program(
        "
fn width(piece int) int
    let held int? = Some(piece)
    match held
        Some(CELL): 10
        Some(n): n * 100
        None: 0
",
    );
    assert_runs_with_output(&program, "10 200 300");
}

#[test]
fn a_constant_in_a_tuple_compares_with_its_element() {
    let program = pieces_program(
        "
fn width(piece int) int
    match (piece, 7)
        (TUBE, k): k
        (n, _): n
",
    );
    assert_runs_with_output(&program, "1 7 3");
}

#[test]
fn constants_of_every_scalar_kind_compare() {
    assert_runs_with_output(
        r#"
const GREETING = "hi"
const RATIO = 0.5
const ON = true
const LIMIT i64 = 7

fn kinds(s String, r float, b bool, n i64) String
    let a = match s
        GREETING: "greeting"
        _: "other"
    let c = match r
        RATIO: "half"
        _: "other"
    let d = match b
        ON: "on"
        _: "off"
    let e = match n
        LIMIT: "limit"
        _: "other"
    return f"{a} {c} {d} {e}"

println(kinds("hi", 0.5, true, 7))
println(kinds("ho", 0.25, false, 8))
"#,
        "greeting half on limit\nother other off other",
    );
}

#[test]
fn a_constant_tuple_compares_with_a_tuple() {
    assert_runs_with_output(
        "
const ORIGIN = (0, 0)

fn place(x int, y int) String
    match (x, y)
        ORIGIN: \"origin\"
        _: \"elsewhere\"

println(f\"{place(0, 0)} {place(0, 1)}\")
",
        "origin elsewhere",
    );
}

#[test]
fn a_constant_imported_from_another_module_compares() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use local.pieces.{CELL, TUBE}\n",
                    "\n",
                    "fn width(piece int) int\n",
                    "    match piece\n",
                    "        CELL: 10\n",
                    "        TUBE: 20\n",
                    "        _: 30\n",
                    "\n",
                    "fn main()\n",
                    "    println(f\"{width(1)} {width(2)} {width(3)}\")\n",
                ),
            ),
            ("pieces.mi", "const CELL = 1\nconst TUBE = 2\n"),
        ],
        "10 20 30",
    );
}

/// Constants alone cover only the values they hold, so a match listing
/// nothing else still needs an arm for the rest.
#[test]
fn arms_naming_only_constants_need_a_catch_all() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        CELL: 10
        TUBE: 20
",
    );
    assert_compiler_error(&program, "Non-exhaustive match on int");
}

#[test]
fn a_constant_of_another_type_is_refused() {
    let program = "
const NAME = \"cell\"

fn width(piece int) int
    match piece
        NAME: 10
        _: 30

println(f\"{width(1)}\")
";
    let diagnostic = assert_refused_at(program, "MER_TYP_062", "NAME: 10");
    assert_eq!(
        diagnostic.message,
        "Pattern type mismatch: expected int, got String"
    );
}

const ROWS: &str = "
const LIMITS = [1, 2, 3]
const OTHER = [4, 5, 6]
";

/// `ROWS`, then `body`, then a line printing what `body` prints for each of
/// `calls`, separated by spaces.
fn rows_program(body: &str, calls: &[&str]) -> String {
    let printed: Vec<String> = calls.iter().map(|call| format!("{{{call}}}")).collect();
    format!("{ROWS}\n{body}\nprintln(f\"{}\")\n", printed.join(" "))
}

/// A constant holding an array compares element by element, as `==` does.
#[test]
fn a_constant_array_compares_element_by_element() {
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        LIMITS: 1
        _: 0
",
        &["pick([1, 2, 3])", "pick([1, 2, 4])"],
    );
    assert_runs_with_output(&program, "1 0");
}

#[test]
fn alternatives_naming_constant_arrays_compare_with_each() {
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        LIMITS | OTHER: 1
        _: 0
",
        &["pick([1, 2, 3])", "pick([4, 5, 6])", "pick([1, 5, 6])"],
    );
    assert_runs_with_output(&program, "1 1 0");
}

#[test]
fn a_constant_array_in_a_tuple_compares_with_its_element() {
    let program = rows_program(
        "
fn pick(xs [int; 3], k int) int
    match (xs, k)
        (LIMITS, n): n
        (_, n): n * 100
",
        &["pick([1, 2, 3], 7)", "pick([1, 2, 4], 7)"],
    );
    assert_runs_with_output(&program, "7 700");
}

#[test]
fn a_constant_array_in_a_payload_compares_with_the_payload() {
    let program = rows_program(
        "
fn pick(held [int; 3]?) int
    match held
        Some(LIMITS): 1
        Some(_): 2
        None: 0
",
        &[
            "pick(Some([1, 2, 3]))",
            "pick(Some([3, 2, 1]))",
            "pick(None)",
        ],
    );
    assert_runs_with_output(&program, "1 2 0");
}

/// The arm runs only when the array compares equal and its own guard holds.
#[test]
fn a_constant_array_arm_keeps_its_guard() {
    let program = rows_program(
        "
fn pick(xs [int; 3], on bool) int
    match xs
        LIMITS if on: 1
        _: 0
",
        &[
            "pick([1, 2, 3], true)",
            "pick([1, 2, 3], false)",
            "pick([1, 2, 4], true)",
        ],
    );
    assert_runs_with_output(&program, "1 0 0");
}

/// Each alternative compares its own arrays: `(LIMITS, 1) | (OTHER, 2)`
/// takes `([4, 5, 6], 1)` for neither.
#[test]
fn alternatives_comparing_arrays_at_different_places_compare_each_alone() {
    let program = rows_program(
        "
fn pick(xs [int; 3], k int) int
    match (xs, k)
        (LIMITS, 1) | (OTHER, 2): 1
        _: 0
",
        &[
            "pick([1, 2, 3], 1)",
            "pick([4, 5, 6], 2)",
            "pick([4, 5, 6], 1)",
            "pick([1, 2, 3], 2)",
        ],
    );
    assert_runs_with_output(&program, "1 1 0 0");
}

/// Alternatives naming different variants each compare their own payload,
/// and a binding every alternative makes at the same place still binds.
#[test]
fn alternatives_of_different_variants_compare_their_own_payloads() {
    let program = rows_program(
        "
enum Shape
    Square([int; 3])
    Strip([int; 3])

fn pick(s Shape, k int) int
    match (s, k)
        (Shape.Square(LIMITS), n) | (Shape.Strip(OTHER), n): n
        _: 0
",
        &[
            "pick(Shape.Square([1, 2, 3]), 7)",
            "pick(Shape.Strip([4, 5, 6]), 8)",
            "pick(Shape.Square([4, 5, 6]), 9)",
        ],
    );
    assert_runs_with_output(&program, "7 8 0");
}

/// The first arm that compares equal runs, as for every other arm.
#[test]
fn arms_comparing_arrays_run_in_order() {
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        OTHER: 2
        LIMITS: 1
        v: v[0] * 100
",
        &["pick([1, 2, 3])", "pick([4, 5, 6])", "pick([7, 8, 9])"],
    );
    assert_runs_with_output(&program, "1 2 700");
}

#[test]
fn a_constant_array_of_strings_compares() {
    assert_runs_with_output(
        r#"
const NAMES = ["cell", "tube"]

fn pick(names [String; 2]) int
    match names
        NAMES: 1
        _: 0

let same = ["cell", "tube"]
let other = ["cell", "wire"]
println(f"{pick(same)} {pick(other)} {same[1]}")
"#,
        "1 0 tube",
    );
}

#[test]
fn a_constant_tuple_holding_an_array_compares() {
    assert_runs_with_output(
        "
const START = ([1, 2], 3)

fn pick(t ([int; 2], int)) int
    match t
        START: 1
        _: 0

println(f\"{pick(([1, 2], 3))} {pick(([1, 2], 4))} {pick(([2, 2], 3))}\")
",
        "1 0 0",
    );
}

/// A constant array matches only the arrays equal to it, so the arm after it
/// can still run, and a match listing only constant arrays needs a catch-all.
#[test]
fn a_constant_array_arm_does_not_match_every_value() {
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        LIMITS: 1
        _: 0
",
        &["pick([1, 2, 3])"],
    );
    assert_no_diagnostic(&program, "MER_TYP_107");
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        LIMITS: 1
        OTHER: 2
",
        &["pick([1, 2, 3])"],
    );
    assert_compiler_error(&program, "Non-exhaustive match");
}

/// Where `==` refuses to compare the matched value with the constant, the
/// arm is refused for the same reason.
#[test]
fn a_constant_array_of_another_length_is_refused_as_equality_is() {
    let program = "
const SHORT = [1, 2]

fn pick(xs [int; 3]) int
    match xs
        SHORT: 1
        _: 0

println(f\"{pick([1, 2, 3])}\")
";
    let diagnostic = assert_refused_at(program, "MER_TYP_002", "SHORT: 1");
    assert_eq!(
        diagnostic.message,
        "Type mismatch: cannot compare [int; 3] and [int; 2]"
    );
}

/// An alternative matching every value leaves the arm nothing to compare:
/// it takes every value, and covers the match alone.
#[test]
fn a_constant_array_beside_a_catch_all_alternative_takes_every_value() {
    let program = rows_program(
        "
fn pick(xs [int; 3]) int
    match xs
        LIMITS | _: 1
",
        &["pick([1, 2, 3])", "pick([0, 0, 0])"],
    );
    assert_runs_with_output(&program, "1 1");
}

/// A generic function compares in every instantiation it is checked at.
#[test]
fn a_constant_array_arm_in_a_generic_function_compares() {
    let program = rows_program(
        "
fn pick<T>(xs [int; 3], _tag T) int
    match xs
        LIMITS: 1
        _: 0
",
        &[
            "pick([1, 2, 3], 1)",
            "pick([1, 2, 4], 'a')",
            "pick([1, 2, 3], true)",
        ],
    );
    assert_runs_with_output(&program, "1 0 1");
}

/// A kernel compares two arrays with `==` nowhere, so an arm comparing with a
/// constant array in code a kernel runs is refused as `==` there is.
#[test]
fn a_constant_array_arm_in_a_kernel_is_refused_as_equality_is() {
    let program = "
use system.collections.array

const ROW = [1, 2]

fn pick(n int) int
    let xs = [n, 2]
    match xs
        ROW: 10
        _: 30

fn main()
    gpu var out = Array<int, 3>()
    gpu forall i in 0..3
        out[i] = pick(i)
    let host = out
    println(f\"{host[0]}\")
";
    let diagnostic = assert_refused_at(program, "MER_TAR_008", "ROW: 10");
    assert!(
        diagnostic.message.contains("not a value of type 'Array'"),
        "{diagnostic:#?}"
    );
}

/// `body`, after an `f32` constant `X` holding `1.1`, then a line printing
/// `pick` and `X ==` of the wide `1.1` and of the `f32` `1.1` widened. An arm
/// naming `X` matches the value `==` says `X` is, so `pick` and `==` agree.
fn single_program(body: &str) -> String {
    format!(
        "const X f32 = 1.1\n{body}
let wide f64 = 1.1
let single f32 = 1.1
let widened f64 = single as f64
println(f\"{{pick(wide)}} {{wide == X}} {{pick(widened)}} {{widened == X}}\")
"
    )
}

/// A constant declared narrower than the number it is written with holds that
/// number rounded to its type, and an arm compares with the rounded value, as
/// `==` does.
#[test]
fn an_f32_constant_arm_compares_with_the_value_it_rounds_to() {
    let program = single_program(
        "
fn pick(a f64) int
    match a
        X: 1
        _: 0
",
    );
    assert_runs_with_output(&program, "0 false 1 true");
}

#[test]
fn an_f32_constant_in_a_tuple_compares_with_the_value_it_rounds_to() {
    let program = single_program(
        "
fn pick(a f64) int
    match (a, 1)
        (X, 1): 1
        _: 0
",
    );
    assert_runs_with_output(&program, "0 false 1 true");
}

#[test]
fn an_f32_constant_in_alternatives_compares_with_the_value_it_rounds_to() {
    let program = single_program(
        "
fn pick(a f64) int
    match a
        X | 2.5: 1
        _: 0
",
    );
    assert_runs_with_output(&program, "0 false 1 true");
}

/// However the `f32` constant's value is written, an arm naming it compares
/// with the value `==` reads: arithmetic computed at `f32`, a negation, a
/// conditional, and an untyped constant it is declared from.
#[test]
fn an_f32_constant_from_an_expression_compares_with_its_value() {
    assert_runs_with_output(
        "
const WIDE = 1.1
const NAMED f32 = WIDE
const NEGATED f32 = -1.1
const CHOSEN f32 = 1.1 if true else 2.5
const COMPUTED f32 = 0.1 * 3.0

fn named(a f64) int
    match a
        NAMED: 1
        _: 0

fn negated(a f64) int
    match a
        NEGATED: 1
        _: 0

fn chosen(a f64) int
    match a
        CHOSEN: 1
        _: 0

fn computed(a f64) int
    match a
        COMPUTED: 1
        _: 0

let wide f64 = 1.1
let single f32 = 1.1
let product f32 = 0.1 * 3.0
let widened f64 = single as f64
println(f\"{named(wide)} {named(widened)} {wide == NAMED} {widened == NAMED}\")
println(f\"{negated(-wide)} {negated(-widened)} {-wide == NEGATED} {-widened == NEGATED}\")
println(f\"{chosen(wide)} {chosen(widened)} {wide == CHOSEN} {widened == CHOSEN}\")
println(f\"{computed(0.1 * 3.0)} {computed(product as f64)}\")
",
        "0 1 false true\n0 1 false true\n0 1 false true\n0 1",
    );
}

/// An `f32` constant holds an `f32`, so an arm naming it compares with an
/// `f32` subject as `==` does, however its value is written.
#[test]
fn an_f32_constant_arm_over_an_f32_subject_compares() {
    assert_runs_with_output(
        "
const X f32 = 1.1
const Y f32 = 0.1 * 3.0

fn pick(a f32) int
    match a
        X: 1
        Y: 2
        _: 0

let single f32 = 1.1
let product f32 = 0.1 * 3.0
let other f32 = 2.0
println(f\"{pick(single)} {pick(product)} {pick(other)} {single == X}\")
",
        "1 2 0 true",
    );
}

/// In a kernel, where the elements are `f32`, an arm naming an `f32` constant
/// compares with the value the constant holds, and the kernel is valid WGSL.
#[test]
fn an_f32_constant_arm_in_a_kernel_compares_with_its_value() {
    let program = "
use system.collections.array

const X f32 = 1.1

fn main()
    gpu var xs = Array<f32, 4>(1.1, 2.0, 1.1, 0.5)
    gpu var out = Array<int, 4>()
    gpu forall i in 0..4
        match xs[i]
            X: out[i] = 1
            _: out[i] = 0
    let host = out
    println(f\"{host[0]} {host[1]} {host[2]} {host[3]}\")
";
    assert_gpu_wgsl_valid(program);
    assert_gpu_runs_with_output(program, "1 0 1 0");
}

/// A name that names no constant still binds the matched value.
#[test]
fn a_name_naming_no_constant_binds() {
    let program = pieces_program(
        "
fn width(piece int) int
    match piece
        CELL: 10
        other: other * 100
",
    );
    assert_runs_with_output(&program, "10 200 300");
}
