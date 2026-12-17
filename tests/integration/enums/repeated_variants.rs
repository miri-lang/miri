// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An enum declares each variant name once. A second declaration would
//! replace the first, and the values the first describes could not be built.

use super::utils::*;
use crate::utils::miri_check_json;

const REPEATED: &str = "MER_TYP_038";

#[test]
fn a_variant_declared_twice_is_refused_at_the_second() {
    let diagnostic = assert_only_refusal(
        REPEATED,
        r#"
enum E
    A(int)
    B
    A(String)

fn main()
    let e = E.A("q")
    match e
        E.A(v): println(f"{v}")
        E.B: println("b")
"#,
        "    A(String)",
        "'E' declares the variant 'A' twice",
    );
    let note = (diagnostic.related.first()).expect("a note at the first declaration");
    assert_eq!(note.line, Some(3), "{note:#?}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains("an enum declares each variant once"),
        "{help}"
    );
}

#[test]
fn a_payload_less_variant_declared_twice_is_refused() {
    assert_only_refusal(
        REPEATED,
        r#"
enum Color
    Red
    Green
    Red // again

fn main()
    let c = Color.Red
    match c
        Color.Red: println("red")
        Color.Green: println("green")
"#,
        "// again",
        "'Color' declares the variant 'Red' twice",
    );
}

/// Which payload the program meant is not known, so a value or a pattern
/// written for either says nothing more.
#[test]
fn a_value_and_a_pattern_of_a_repeated_variant_add_no_report() {
    for (first, second, value, pattern) in [
        ("A(int)", "A(int, int)", "E.A(1)", "E.A(n)"),
        ("A(int)", "A(int, int)", "E.A(1, 2)", "E.A(n, _)"),
        ("A", "A(int)", "E.A(1)", "E.A(n)"),
        ("A(String)", "A", "E.A", "E.A"),
        ("A(int)", "A(String)", "E.A(\"a\")", "E.A(n)"),
    ] {
        let code = format!(
            "\nenum E\n    {first}\n    {second} // again\n    B\n\nfn main()\n    let e E = {value}\n    \
             match e\n        {pattern}: println(\"a\")\n        E.B: println(\"b\")\n"
        );
        assert_only_refusal(
            REPEATED,
            &code,
            "// again",
            "'E' declares the variant 'A' twice",
        );
    }
}

#[test]
fn a_repeated_variant_of_a_generic_enum_is_refused() {
    assert_only_refusal(
        REPEATED,
        r#"
enum Tree<T>
    Leaf(T)
    Leaf(T, int)
    Empty

fn size(t Tree<String>) int
    match t
        Tree.Leaf(v, n): n
        Tree.Empty: 0

fn main()
    let count = size(Tree.Leaf("a", 1))
    println(f"{count}")
"#,
        "    Leaf(T, int)",
        "'Tree' declares the variant 'Leaf' twice",
    );
}

#[test]
fn each_further_declaration_of_a_variant_is_refused_against_the_first() {
    let reported: Vec<_> = miri_check_json(
        r#"
enum E
    A
    A
    B
    A(int)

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
fn a_repeated_variant_in_a_method_and_a_comparison_adds_no_report() {
    assert_only_refusal(
        REPEATED,
        r#"
enum E
    A(int)
    A(String)
    B

    fn size(self) int
        match self
            E.A(v) if v > 1: v
            E.A(_): 1
            E.B: 0

fn same(e E) bool: e == E.A(1)

fn main()
    let e = E.A(1)
    if e == E.B: println("b")
    if same(e): println(f"{e} {e.size()}")
"#,
        "    A(String)",
        "'E' declares the variant 'A' twice",
    );
}

/// A variant named without the payload it carries is refused, unless what it
/// carries is itself unknown.
#[test]
fn a_repeated_variant_read_as_a_value_adds_no_report() {
    assert_only_refusal(
        REPEATED,
        r#"
enum E
    A(int)
    A(String)

fn main()
    let e = E.A
    println(f"{e}")
"#,
        "    A(String)",
        "'E' declares the variant 'A' twice",
    );
}

/// The variants declared once are checked as before.
#[test]
fn a_wrong_use_of_another_variant_is_still_reported() {
    let messages: Vec<_> = miri_check_json(
        r#"
enum E
    A
    A(int)
    B(int)

fn main()
    match E.B(1)
        E.B(x, y): println("b")
        E.A: println("a")
"#,
    )
    .diagnostics
    .into_iter()
    .map(|found| found.message)
    .collect();
    assert_eq!(
        messages,
        [
            "'E' declares the variant 'A' twice",
            "Enum variant 'B' expects 1 bindings, got 2"
        ]
    );
}

#[test]
fn a_repeated_variant_in_an_imported_module_is_refused() {
    assert_project_compiler_error(
        &[
            (
                "main.mi",
                "\nuse local.colors\n\nfn main()\n    let c = Color.Red\n    println(\"x\")\n",
            ),
            (
                "colors.mi",
                "\npublic enum Color\n    Red\n    Green\n    Red\n",
            ),
        ],
        "'Color' declares the variant 'Red' twice",
    );
}

#[test]
fn two_enums_may_each_have_a_variant_of_one_name() {
    assert_runs_with_output(
        r#"
enum Light
    On
    Off

enum Motor
    On(int)
    Off

fn main()
    let light = Light.On
    match light
        Light.On: println("light")
        Light.Off: println("dark")
    match Motor.On(3)
        Motor.On(speed): println(f"{speed}")
        Motor.Off: println("still")
"#,
        "light\n3",
    );
}
