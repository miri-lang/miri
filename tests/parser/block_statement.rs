// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An indented block exists only where a line opens one.

use miri::ast::{Statement, StatementKind};
use miri::error::syntax::SyntaxErrorKind;

use super::utils::parse;

/// The line and column (both 1-based) the refusal of `source` points at.
fn refusal_position(source: &str) -> (usize, usize) {
    let error = match parse(source) {
        Ok(_) => panic!("an over-indented line must be refused:\n{source}"),
        Err(error) => error,
    };
    assert_eq!(
        error.kind,
        SyntaxErrorKind::IndentationMismatch,
        "wrong refusal for:\n{source}"
    );
    let before = &source[..error.span.start];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (line, column)
}

fn function_body(statement: &Statement) -> &[Statement] {
    let StatementKind::FunctionDeclaration(declaration) = &statement.node else {
        panic!("expected a function declaration, got {:?}", statement.node);
    };
    let Some(body) = &declaration.body else {
        panic!("the function has a body");
    };
    let StatementKind::Block(statements) = &body.node else {
        panic!("a function body is a block, got {:?}", body.node);
    };
    statements
}

#[test]
fn test_line_indented_under_an_expression_statement_is_refused() {
    let source = "fn solve() int\n    var n = 0\n    n + 1\n        n += 1\n    n\n";
    assert_eq!(refusal_position(source), (4, 9));
}

#[test]
fn test_line_indented_under_an_unknown_word_is_refused_at_the_indented_line() {
    let source = "fn solve() int\n    var n = 0\n    loop\n        n += 1\n    n\n";
    assert_eq!(refusal_position(source), (4, 9));
}

#[test]
fn test_line_indented_under_a_top_level_declaration_is_refused() {
    let source = "let x = 1\n    let y = 2\nlet z = 3\n";
    assert_eq!(refusal_position(source), (2, 5));
}

#[test]
fn test_line_indented_under_a_let_inside_a_body_is_refused() {
    let source = "fn f()\n    let a = 1\n        let b = 2\n";
    assert_eq!(refusal_position(source), (3, 9));
}

#[test]
fn test_line_indented_under_a_nested_body_statement_is_refused() {
    let source = "fn f()\n    if true\n        let a = 1\n            a\n";
    assert_eq!(refusal_position(source), (4, 13));
}

#[test]
fn test_uniformly_indented_file_is_read_as_top_level_statements() {
    let source = "\n    let x = 1\n    let y = x\n";
    let program = parse(source).expect("a uniformly indented file parses");
    assert_eq!(program.body.len(), 2, "{:?}", program.body);
    assert!(program
        .body
        .iter()
        .all(|statement| matches!(statement.node, StatementKind::Variable(..))));
}

#[test]
fn test_uniformly_indented_function_keeps_its_body() {
    let source = "\n    fn f() int\n        let a = 1\n        a\n    f()\n";
    let program = parse(source).expect("a uniformly indented file parses");
    assert_eq!(program.body.len(), 2, "{:?}", program.body);
    assert_eq!(function_body(&program.body[0]).len(), 2);
}

#[test]
fn test_line_dedented_past_the_first_line_of_an_indented_file_is_refused() {
    let source = "\n    let x = 1\nlet y = 2\n";
    assert_eq!(refusal_position(source), (3, 1));
}

#[test]
fn test_whitespace_after_the_last_line_opens_no_block() {
    let source = "fn f()\n    let a = 1\n        ";
    let program = parse(source).expect("trailing whitespace parses");
    assert_eq!(function_body(&program.body[0]).len(), 1);
}

/// The line and column (both 1-based) at which `source` is refused for a
/// header that opens a block and holds nothing.
fn missing_body_position(source: &str) -> (usize, usize) {
    let error = match parse(source) {
        Ok(program) => panic!("a header with no body must be refused:\n{source}\n{program:?}"),
        Err(error) => error,
    };
    assert_eq!(
        error.kind,
        SyntaxErrorKind::MissingBody,
        "wrong refusal for:\n{source}"
    );
    let before = &source[..error.span.start];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (line, column)
}

#[test]
fn test_while_with_its_body_written_at_its_own_level_is_refused_at_the_header() {
    let source = "fn solve() int\n    var n = 0\n    while n < 3\n    n += 1\n    n\n";
    assert_eq!(missing_body_position(source), (3, 16));
}

#[test]
fn test_header_with_nothing_below_it_is_refused() {
    let cases = [
        (
            "fn f(n int) int\n    if n < 3\n    return 1\n    0\n",
            (2, 13),
        ),
        ("fn f(n int)\n    unless n < 3\n    n\n", (2, 17)),
        (
            "fn f()\n    var s = 0\n    for x in [1, 2]\n    s += x\n",
            (3, 20),
        ),
        ("fn f()\n    forever\n    let a = 1\n", (2, 12)),
        ("fn f(n int)\n    until n > 3\n", (2, 16)),
        ("fn f(n int)\n    do\n    while n > 3\n", (2, 7)),
        (
            "fn f(n int?)\n    while let Some(x) = n\n    n = None\n",
            (2, 26),
        ),
        ("fn f(n int?)\n    if let Some(x) = n\n    x\n", (2, 23)),
        (
            "fn f(n int) int\n    if n < 3\n        return 1\n    else\n    return 0\n",
            (4, 9),
        ),
    ];
    for (source, position) in cases {
        assert_eq!(missing_body_position(source), position, "{source}");
    }
}

#[test]
fn test_header_whose_colon_is_followed_by_nothing_is_refused() {
    let cases = [
        ("fn f(n int)\n    while n < 3:\n    n\n", (2, 17)),
        ("fn f(n int)\n    while n < 3: \n", (2, 17)),
        ("fn f(n int) int\n    if n < 3: else: 0\n", (2, 14)),
    ];
    for (source, position) in cases {
        assert_eq!(missing_body_position(source), position, "{source}");
    }
}

#[test]
fn test_block_lambda_with_nothing_below_it_is_refused() {
    assert_eq!(
        missing_body_position("fn main()\n    let f = fn(x int)\n"),
        (2, 22)
    );
    assert_eq!(
        missing_body_position("fn main()\n    let f = fn(x int):\n    f(1)\n"),
        (2, 23)
    );
}

#[test]
fn test_empty_body_spelled_as_unit_parses() {
    let source = "fn f(n int)\n    while n < 3: ()\n    for x in [1]: ()\n";
    parse(source).expect("a body of `()` is a body");
}

#[test]
fn test_function_declared_without_a_body_parses() {
    let program = parse("fn noop()\n\nfn main()\n    noop()\n").expect("a fn may omit its body");
    assert_eq!(program.body.len(), 2, "{:?}", program.body);
}
