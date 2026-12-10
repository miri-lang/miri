// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` holds a number, a bool, a string, or an array or tuple literal
//! whose every element is itself a constant. Each read is the value, as if the
//! literal were written where it is read; any other initializer is refused at
//! the declaration.

use crate::integration::utils::{
    assert_compiler_error, assert_project_runs_with_output, assert_refused_at,
    assert_runs_with_output,
};

#[test]
fn const_array_is_read_by_a_function() {
    assert_runs_with_output(
        r#"
use system.io

const MOVES = [1, 2]

fn first() int
    MOVES[0]

fn main()
    println(f"{first()}")
"#,
        "1",
    );
}

#[test]
fn const_array_of_tuples_is_iterated_by_a_function() {
    assert_runs_with_output(
        r#"
use system.io

const KNIGHT = [(2, 1), (1, 2), (-1, 2), (-2, -1), (2, -1)]

fn reach() int
    var total = 0
    for (dx, dy) in KNIGHT
        total += dx * 10 + dy
    total

fn main()
    println(f"{reach()} {KNIGHT.length()}")
"#,
        "23 5",
    );
}

#[test]
fn const_tuple_is_read_by_a_function() {
    assert_runs_with_output(
        r#"
use system.io

const ORIGIN = (3, "home", true)

fn describe() String
    let (x, name, open) = ORIGIN
    f"{x} {name} {open}"

fn main()
    println(describe())
"#,
        "3 home true",
    );
}

#[test]
fn const_aggregate_reads_other_constants() {
    assert_runs_with_output(
        r#"
use system.io

const SIDE = 3
const ROW = [SIDE, SIDE * 2, -SIDE]
const GRID = [ROW, ROW]

fn corner() int
    GRID[1][1] + GRID[0][2]

fn main()
    println(f"{corner()}")
"#,
        "3",
    );
}

#[test]
fn const_aggregate_takes_its_declared_type() {
    assert_runs_with_output(
        r#"
use system.io

const STEPS [(i8, f32); 2] = [(1, 0.5), (-2, 2.0)]

fn last() f32
    STEPS[1].1 * (STEPS[1].0 as f32)

fn main()
    println(f"{last()}")
"#,
        "-4",
    );
}

#[test]
fn const_array_of_strings_is_read_by_a_function() {
    assert_runs_with_output(
        r#"
use system.io

const NAMES = ["north", "east"]

fn second() String
    NAMES[1]

fn main()
    println(second())
"#,
        "east",
    );
}

/// Each read is its own value: writing a copy leaves the constant as declared.
#[test]
fn const_array_copy_written_leaves_the_constant() {
    assert_runs_with_output(
        r#"
use system.io

const MOVES = [1, 2]

fn main()
    var m = MOVES
    m[0] = 9
    println(f"{m[0]} {MOVES[0]}")
"#,
        "9 1",
    );
}

/// An aggregate a library declares, built from a constant the library keeps
/// private, is read where it is imported.
#[test]
fn const_aggregate_is_read_across_modules() {
    assert_project_runs_with_output(
        &[
            (
                "main.mi",
                concat!(
                    "use system.io\n",
                    "use local.board.moves\n",
                    "fn step() int\n",
                    "    DIRECTIONS[1].0 + DIRECTIONS[1].1\n",
                    "println(f'{step()}')\n",
                ),
            ),
            (
                "board/moves.mi",
                concat!(
                    "const REACH = 2\n",
                    "public const DIRECTIONS = [(REACH, 0), (0, -REACH * 3)]\n",
                ),
            ),
        ],
        "-6",
    );
}

#[test]
fn const_bound_to_a_call_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn seven() int
    var s = 0
    for i in 0..7
        s += 1
    s

const X = seven()

fn read() int
    X

fn main()
    println(f"{read()}")
"#;
    let diagnostic = assert_refused_at(code, "MER_TYP_096", "const X");
    assert!(
        diagnostic.message.contains("'X'") && diagnostic.message.contains("compile time"),
        "the refusal names the constant and the rule: {diagnostic:#?}"
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("fn") && !help.contains("literal or a constant expression"),
        "the help points at a function, never at the literal: {help}"
    );
}

#[test]
fn const_bound_to_a_collection_constructor_is_refused_at_the_declaration() {
    let code = r#"
use system.io
use system.collections.list

const L = List([1, 2])

fn main()
    println(f"{L.length()}")
"#;
    let diagnostic = assert_refused_at(code, "MER_TYP_096", "const L");
    assert!(
        diagnostic.message.contains("'L'"),
        "the refusal names the constant: {diagnostic:#?}"
    );
}

#[test]
fn const_array_reading_a_parameter_is_refused_at_the_declaration() {
    let code = r#"
use system.io

fn first(n int) int
    const PAIR = [n, 1]
    PAIR[0]

fn main()
    println(f"{first(4)}")
"#;
    assert_refused_at(code, "MER_TYP_096", "const PAIR");
}

/// The refusal at the declaration is the only one: no read of the constant is
/// reported again as an undefined variable.
#[test]
fn const_refused_at_the_declaration_is_not_reported_at_its_reads() {
    let code = r#"
use system.io
use system.collections.list

const L = List([1, 2])

fn size() int
    L.length()

fn main()
    println(f"{size()}")
"#;
    assert_compiler_error(code, "MER_TYP_096");
    let output = crate::utils::miri_run(code).output();
    assert!(
        !output.contains("MER_MIR_003") && output.matches("error[").count() == 1,
        "one refusal, at the declaration:\n{output}"
    );
}
