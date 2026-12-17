// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A struct declares each field name once. Of two fields under one name only
//! the first could ever be read.

use super::utils::*;
use crate::utils::miri_check_json;

const REPEATED: &str = "MER_TYP_098";

#[test]
fn a_struct_field_declared_twice_is_refused_at_the_second() {
    let diagnostic = assert_only_refusal(
        REPEATED,
        r#"
struct S
    x int
    y int
    x String

fn main()
    let s = S(3, 4, "a")
    println(f"{s.x}")
"#,
        "    x String",
        "'S' declares the field 'x' twice",
    );
    let note = (diagnostic.related.first()).expect("a note at the first declaration");
    assert_eq!(note.line, Some(3), "{note:#?}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("a struct declares each field once"), "{help}");
}

#[test]
fn a_struct_field_declared_twice_at_one_type_is_refused() {
    assert_only_refusal(
        REPEATED,
        r#"
struct S
    x int
    x int // again

fn main()
    println(f"{S(3, 4).x}")
"#,
        "// again",
        "'S' declares the field 'x' twice",
    );
}

/// The name was passed, so nothing is missing; and which of the two types
/// the program meant is not known, so neither is held against it.
#[test]
fn a_construction_and_a_read_of_a_repeated_field_add_no_report() {
    for body in [
        "let s = S(x: 3)\n    println(f\"{s.x}\")",
        "let s = S(x: \"a\")\n    println(s.x)",
        "var s = S(3, \"a\")\n    s.x = \"b\"\n    let n int = s.x\n    println(f\"{n}\")",
        "let s = S(x: \"a\")\n    println(f\"{s.x.length()} {s == s}\")",
    ] {
        assert_only_refusal(
            REPEATED,
            &format!("\nstruct S\n    x int\n    x String\n\nfn main()\n    {body}\n"),
            "    x String",
            "'S' declares the field 'x' twice",
        );
    }
}

#[test]
fn a_repeated_field_of_a_generic_struct_is_refused() {
    assert_only_refusal(
        REPEATED,
        r#"
struct Pair<T>
    item T
    item [T]

fn main()
    let p = Pair<int>(item: 3)
    println(f"{p.item}")
"#,
        "    item [T]",
        "'Pair' declares the field 'item' twice",
    );
}

#[test]
fn each_further_declaration_of_a_field_is_refused_against_the_first() {
    let reported: Vec<_> = miri_check_json(
        r#"
struct S
    x int
    x int
    y int
    x int

fn main()
    println("unreached")
"#,
    )
    .diagnostics
    .into_iter()
    .map(|found| {
        let first = found.related.first().and_then(|note| note.line);
        (found.line, first)
    })
    .collect();
    assert_eq!(reported, [(Some(4), Some(3)), (Some(6), Some(3))]);
}

#[test]
fn a_repeated_field_in_a_condition_or_under_an_operator_adds_no_report() {
    assert_only_refusal(
        REPEATED,
        r#"
struct S
    x int
    x bool

fn main()
    let s = S(1, true)
    if s.x: println("if")
    if s.x == 1: println("compared")
    while not s.x: println("while")
    println(f"{-s.x} {s.x as i32}")
"#,
        "    x bool",
        "'S' declares the field 'x' twice",
    );
}

#[test]
fn a_device_binding_of_a_struct_with_a_repeated_field_adds_no_report() {
    assert_only_refusal(
        REPEATED,
        r#"
struct P
    x f32
    x f32 // again

fn main()
    gpu let points = [P(1.0, 2.0), P(3.0, 4.0)]
"#,
        "// again",
        "'P' declares the field 'x' twice",
    );
}

/// A missing argument is still reported for a field declared once.
#[test]
fn a_missing_argument_beside_a_repeated_field_is_still_reported() {
    let messages: Vec<_> = miri_check_json(
        r#"
struct S
    x int
    x String
    y int

fn main()
    println(f"{S(x: 3).y}")
"#,
    )
    .diagnostics
    .into_iter()
    .map(|found| found.message)
    .collect();
    assert_eq!(
        messages,
        [
            "'S' declares the field 'x' twice",
            "Missing argument for field 'y'"
        ]
    );
}

#[test]
fn a_repeated_field_in_an_imported_module_is_refused() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                "\nuse local.shapes\n\nfn main()\n    println(f\"{Size(1, 2).wide}\")\n",
            ),
            (
                "shapes.mi",
                "\npublic struct Size\n    wide int\n    wide int\n",
            ),
        ],
        "'Size' declares the field 'wide' twice",
    );
}

#[test]
fn two_structs_may_each_have_a_field_of_one_name() {
    assert_runs_with_output(
        r#"
struct A
    x int

struct B
    x String
    X int

fn main()
    let b = B("b", 2)
    println(f"{A(1).x} {b.x} {b.X}")
"#,
        "1 b 2",
    );
}
