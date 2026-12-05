// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A backslash in a string literal starts an escape, and only the escapes the
//! language defines are accepted. Anything else is refused where it is written,
//! never kept as the two characters the author did not mean.

use super::utils::*;

#[test]
fn every_known_escape_reads_as_its_character() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let text = "n\nt\tr\rb\\z\0s\'d\""
    println(f"{text.length()}")
    println(f"braces \{x\}")
    println("q\'s \"x\" \\ end")
"#,
        "14\nbraces {x}\nq's \"x\" \\ end",
    );
}

#[test]
fn an_unknown_letter_escape_is_refused_where_it_is_written() {
    let source = r#"
use system.io

fn main()
    let unknown = "a\qb"
    println(unknown)
"#;
    let diagnostic = assert_refused_at(source, "MER_LEX_014", r#""a\qb""#);
    let column = diagnostic.column.expect("the refusal has a column");
    let line = source
        .lines()
        .find(|l| l.contains(r#""a\qb""#))
        .unwrap_or("");
    assert_eq!(
        line.get(column - 1..column + 1),
        Some(r"\q"),
        "the refusal points at the escape itself: {diagnostic:#?}"
    );
    assert_eq!(diagnostic.length, Some(2), "{diagnostic:#?}");
    assert!(diagnostic.message.contains(r"\q"), "{diagnostic:#?}");
    let help = diagnostic.help.unwrap_or_default();
    assert!(
        help.contains(r"\\q"),
        "help shows the escaped backslash: {help}"
    );
    assert!(help.contains(r"\n"), "help lists the escapes: {help}");
}

#[test]
fn a_code_point_escape_is_refused_and_names_from_code_point() {
    for (escape, literal) in [(r"\u", r#""e\u{301}""#), (r"\x", r#""\x41""#)] {
        let source = format!("use system.io\n\nfn main()\n    println({literal})\n");
        let diagnostic = assert_refused_at(&source, "MER_LEX_014", literal);
        assert!(diagnostic.message.contains(escape), "{diagnostic:#?}");
        let help = diagnostic.help.unwrap_or_default();
        assert!(
            help.contains("String.from_code_point"),
            "{escape}: help names the way to build the character: {help}"
        );
    }
}

#[test]
fn an_unknown_escape_in_an_f_string_text_part_is_refused() {
    assert_refused_at(
        r#"
use system.io

fn main()
    let n = 3
    println(f"{n} items\q")
"#,
        "MER_LEX_014",
        r#"items\q"#,
    );
}

#[test]
fn an_unknown_escape_in_a_single_quoted_string_is_refused() {
    assert_refused_at(
        r#"
use system.io

fn main()
    println('a\db')
"#,
        "MER_LEX_014",
        r#"'a\db'"#,
    );
}
