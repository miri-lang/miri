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
