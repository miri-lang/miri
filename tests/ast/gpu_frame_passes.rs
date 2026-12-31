// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The flattening the `gpu frame` checker and lowering share.

use miri::ast::expression::{Expression, ExpressionKind};
use miri::ast::gpu_frame_passes::flatten_frame_passes;
use miri::ast::literal::Literal;
use miri::ast::operator::UnaryOp;
use miri::ast::program::Program;
use miri::lexer::Lexer;
use miri::parser::Parser;

fn parse(source: &str) -> Program {
    let mut lexer = Lexer::new(source);
    Parser::new(&mut lexer, source)
        .parse()
        .expect("the source parses")
}

/// The value of a bound written as an integer literal or the negation of
/// one, standing in for the type checker's fold: every other bound is known
/// only at run time here.
fn literal_value(bound: &Expression) -> Option<i128> {
    match &bound.node {
        ExpressionKind::Literal(Literal::Integer(value)) => Some(value.to_i128()),
        ExpressionKind::Unary(UnaryOp::Negate, inner) => literal_value(inner)?.checked_neg(),
        _ => None,
    }
}

/// The error message flattening reports for `source`, if any.
fn refusal(source: &str) -> Option<String> {
    flatten_frame_passes(&parse(source).body, &literal_value)
        .err()
        .map(|(msg, _)| msg)
}

#[test]
fn passes_are_returned_in_source_order() {
    let program = parse("gpu forall i in 0..4\n    a[i] = 1\ngpu forall i in 0..4\n    b[i] = 2\n");
    let passes =
        flatten_frame_passes(&program.body, &literal_value).expect("both children are passes");
    assert_eq!(passes.len(), 2);
    assert!(std::ptr::eq(passes[0], &program.body[0]));
    assert!(std::ptr::eq(passes[1], &program.body[1]));
}

#[test]
fn a_repeat_expands_to_one_copy_of_its_passes_per_iteration() {
    let program = parse(concat!(
        "for _ in 2..5\n",
        "    gpu forall i in 0..4\n",
        "        b[i] = a[i]\n",
        "    gpu forall i in 0..4\n",
        "        a[i] = b[i]\n",
    ));
    let passes =
        flatten_frame_passes(&program.body, &literal_value).expect("the repeat is well formed");
    assert_eq!(passes.len(), 6);
}

#[test]
fn a_child_that_is_not_a_pass_is_refused() {
    let msg = refusal("let x = 1\n").expect("a declaration is not a pass");
    assert!(
        msg.contains("may only contain 'gpu forall' passes"),
        "{msg}"
    );
}

#[test]
fn a_repeat_over_a_bound_with_no_value_is_refused() {
    let msg = refusal("for _ in 0..n\n    gpu forall i in 0..4\n        a[i] = 1\n")
        .expect("a bound with no value has no count");
    assert!(
        msg.contains("must be integers known when the program is checked"),
        "{msg}"
    );
}

/// A repeat is a `for` loop: it runs once per value of its range, whichever
/// way the range runs, and an inclusive range counts its end.
#[test]
fn a_repeat_runs_once_per_value_of_its_range_in_either_direction() {
    let count = |header: &str| {
        let program = parse(&format!(
            "{header}\n    gpu forall i in 0..4\n        a[i] = 1\n"
        ));
        flatten_frame_passes(&program.body, &literal_value)
            .expect("the repeat is well formed")
            .len()
    };
    assert_eq!(count("for _ in 5..2"), 3);
    assert_eq!(count("for _ in 0..=3"), 4);
    assert_eq!(count("for _ in 2..=0"), 3);
    assert_eq!(count("for _ in -2..1"), 3);
    assert_eq!(count("for _ in 4..4"), 0);
}
