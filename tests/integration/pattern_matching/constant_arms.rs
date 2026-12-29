// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name in a match arm that names a `const` in scope compares the matched
//! value with that constant, as the literal it holds would; any other name
//! binds the value.

use super::utils::*;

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

#[test]
fn a_constant_array_is_refused_as_a_pattern() {
    let program = "
const ROW = [1, 2]

fn first(row [int; 2]) int
    match row
        ROW: 1
        _: 0

println(f\"{first([1, 2])}\")
";
    let diagnostic = assert_refused_at(program, "MER_TYP_062", "ROW: 1");
    assert!(
        diagnostic.message.contains("'ROW'"),
        "the refusal names the constant: {diagnostic:#?}"
    );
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
