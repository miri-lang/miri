// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An arm of several patterns that compares array constants and binds a name
//! where its patterns differ in shape: each pattern compares its own arrays,
//! and the name takes its value from the pattern that matched.

use super::utils::*;

const SHAPES: &str = "
const LIMITS = [1, 2, 3]
const OTHER = [4, 5, 6]
const EDGE = [7, 8, 9]

enum Shape
    Square([int; 3], int)
    Strip([int; 3], int)
    Ring([int; 3], int)
";

/// `SHAPES`, then `body`, then a line printing each of `calls`, separated by
/// spaces.
fn shapes_program(body: &str, calls: &[&str]) -> String {
    let printed: Vec<String> = calls.iter().map(|call| format!("{{{call}}}")).collect();
    format!("{SHAPES}\n{body}\nprintln(f\"{}\")\n", printed.join(" "))
}

#[test]
fn two_patterns_bind_from_the_one_that_compared_equal() {
    let program = shapes_program(
        "
fn pick(s Shape) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, n): n
        _: 0
",
        &[
            "pick(Shape.Square([1, 2, 3], 7))",
            "pick(Shape.Strip([4, 5, 6], 8))",
            "pick(Shape.Square([4, 5, 6], 9))",
            "pick(Shape.Strip([1, 2, 3], 5))",
            "pick(Shape.Ring([1, 2, 3], 6))",
        ],
    );
    assert_runs_with_output(&program, "7 8 0 0 0");
}

#[test]
fn three_patterns_bind_from_the_one_that_compared_equal() {
    let program = shapes_program(
        "
fn pick(s Shape) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, n) | Shape.Ring(EDGE, n): n
        _: 0
",
        &[
            "pick(Shape.Square([1, 2, 3], 7))",
            "pick(Shape.Strip([4, 5, 6], 8))",
            "pick(Shape.Ring([7, 8, 9], 9))",
            "pick(Shape.Ring([1, 2, 3], 6))",
        ],
    );
    assert_runs_with_output(&program, "7 8 9 0");
}

/// A pattern whose shape takes the value but whose array differs passes it on
/// to the next pattern, which binds the name at another place.
#[test]
fn a_tuple_element_binds_beside_an_array_constant() {
    let program = "
const LIMITS = [1, 2, 3]
const OTHER = [4, 5, 6]

fn pick(t ([int; 3], [int; 3])) int
    match t
        (LIMITS, n) | (n, OTHER): n[0]
        _: 0

println(f\"{pick(([1, 2, 3], [9, 9, 9]))} {pick(([5, 5, 5], [4, 5, 6]))} {pick(([0, 0, 0], [0, 0, 0]))}\")
";
    assert_runs_with_output(program, "9 5 0");
}

#[test]
fn a_literal_pattern_beside_an_array_constant_binds() {
    let program = "
const LIMITS = [1, 2, 3]

enum Cell
    Row([int; 3], int)
    Count(int, int)

fn pick(c Cell) int
    match c
        Cell.Row(LIMITS, n) | Cell.Count(0, n): n
        _: -1

println(f\"{pick(Cell.Row([1, 2, 3], 3))} {pick(Cell.Count(0, 4))} {pick(Cell.Count(1, 4))} {pick(Cell.Row([3, 2, 1], 3))}\")
";
    assert_runs_with_output(program, "3 4 -1 -1");
}

/// Over an optional, each pattern compares inside the present value.
#[test]
fn patterns_over_an_optional_bind_from_the_one_that_compared_equal() {
    let program = shapes_program(
        "
fn pick(s Shape?) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, n): n
        _: 0
",
        &[
            "pick(Shape.Square([1, 2, 3], 7))",
            "pick(Shape.Strip([4, 5, 6], 8))",
            "pick(Shape.Strip([1, 2, 3], 5))",
            "pick(None)",
        ],
    );
    assert_runs_with_output(&program, "7 8 0 0");
}

/// The arm's own guard is tested once a pattern has compared equal and bound
/// the name.
#[test]
fn an_arm_guard_is_tested_on_the_name_the_matching_pattern_bound() {
    let program = shapes_program(
        "
fn pick(s Shape) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, n) if n > 5: n
        _: 0
",
        &[
            "pick(Shape.Square([1, 2, 3], 7))",
            "pick(Shape.Square([1, 2, 3], 3))",
            "pick(Shape.Strip([4, 5, 6], 9))",
            "pick(Shape.Strip([1, 2, 3], 9))",
        ],
    );
    assert_runs_with_output(&program, "7 0 9 0");
}

/// An array of strings compares element by element, and the arm leaves the
/// matched value as it was.
#[test]
fn patterns_comparing_string_arrays_bind_and_release() {
    let program = r#"
const NAMES = ["cell", "tube"]
const WIRES = ["wire", "pipe"]

enum Part
    Named([String; 2], String)
    Wired([String; 2], String)

fn pick(p Part) String
    match p
        Part.Named(NAMES, label) | Part.Wired(WIRES, label): label
        _: "none"

let named = Part.Named(["cell", "tube"], "a")
let wired = Part.Wired(["wire", "pipe"], "b")
let other = Part.Wired(["cell", "tube"], "c")
println(f"{pick(named)} {pick(wired)} {pick(other)}")
"#;
    assert_runs_with_output(program, "a b none");
}

/// The arm compares only the values it names, so a match whose other arms
/// leave a value without one is still refused.
#[test]
fn patterns_comparing_arrays_cover_nothing() {
    let program = shapes_program(
        "
fn pick(s Shape) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, n): n
        Shape.Ring(_, n): n
",
        &["pick(Shape.Square([1, 2, 3], 7))"],
    );
    assert_compiler_error(&program, "Non-exhaustive match");
}

/// Patterns that compare arrays at places taking every value of their shape
/// match only those arrays, so the arm after them still runs.
#[test]
fn patterns_comparing_arrays_leave_the_next_arm_reachable() {
    let program = "
const LIMITS = [1, 2, 3]
const OTHER = [4, 5, 6]

fn pick(t ([int; 3], [int; 3])) int
    match t
        (LIMITS, n) | (n, OTHER): n[0]
        _: 0

println(f\"{pick(([1, 2, 3], [9, 9, 9]))} {pick(([0, 0, 0], [0, 0, 0]))}\")
";
    assert_runs_with_output(program, "9 0");
    assert_no_diagnostic(program, "MER_TYP_107");
}

/// Patterns comparing arrays must still bind the same names.
#[test]
fn patterns_comparing_arrays_binding_different_names_are_refused() {
    let program = shapes_program(
        "
fn pick(s Shape) int
    match s
        Shape.Square(LIMITS, n) | Shape.Strip(OTHER, m): n
        _: 0
",
        &["pick(Shape.Square([1, 2, 3], 7))"],
    );
    let diagnostic = assert_refused_at(&program, "MER_TYP_062", "Shape.Square(LIMITS, n) |");
    assert_eq!(
        diagnostic.message,
        "'m' is bound in some alternatives of this arm but not in all of them"
    );
}

/// Patterns comparing arrays must still bind each name at one type.
#[test]
fn patterns_comparing_arrays_binding_a_name_at_two_types_are_refused() {
    let program = "
const LIMITS = [1, 2, 3]
const OTHER = [4, 5, 6]

enum Mixed
    Count([int; 3], int)
    Label([int; 3], String)

fn pick(m Mixed) int
    match m
        Mixed.Count(LIMITS, n) | Mixed.Label(OTHER, n): 1
        _: 0

println(f\"{pick(Mixed.Count([1, 2, 3], 7))}\")
";
    let diagnostic = assert_refused_at(program, "MER_TYP_062", "Mixed.Count(LIMITS, n) |");
    assert_eq!(
        diagnostic.message,
        "'n' is bound at int in one alternative of this arm and at String in another"
    );
}

/// A kernel compares two arrays with `==` nowhere, so patterns comparing
/// array constants in code a kernel runs are refused as `==` there is.
#[test]
fn patterns_comparing_arrays_in_a_kernel_are_refused_as_equality_is() {
    let program = "
use system.collections.array

const ROW = [1, 2]

fn pick(n int) int
    let t = ([n, 2], [2, n])
    match t
        (ROW, k) | (k, ROW): k[0]
        _: 30

fn main()
    gpu var out = Array<int, 3>()
    gpu forall i in 0..3
        out[i] = pick(i)
    let host = out
    println(f\"{host[0]}\")
";
    let diagnostic = assert_refused_at(program, "MER_TAR_008", "(ROW, k) | (k, ROW)");
    assert!(
        diagnostic.message.contains("not a value of type 'Array'"),
        "{diagnostic:#?}"
    );
}

/// The same patterns written in the kernel's own body are refused there too.
#[test]
fn patterns_comparing_arrays_in_a_kernel_body_are_refused_as_equality_is() {
    let program = "
use system.collections.array

const ROW = [1, 2]

fn main()
    gpu var out = Array<int, 3>()
    gpu forall i in 0..3
        let t = ([i, 2], [2, i])
        out[i] = match t
            (ROW, k) | (k, ROW): k[0]
            _: 30
    let host = out
    println(f\"{host[0]}\")
";
    let diagnostic = assert_refused_at(program, "MER_TAR_008", "(ROW, k) | (k, ROW)");
    assert!(
        diagnostic.message.contains("not a value of type 'Array'"),
        "{diagnostic:#?}"
    );
}
