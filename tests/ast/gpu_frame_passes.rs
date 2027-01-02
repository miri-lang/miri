// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The flattening the `gpu frame` checker and lowering share.

use miri::ast::expression::{Expression, ExpressionKind};
use miri::ast::gpu_frame_passes::{flatten_frame_steps, FrameStep};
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
    flatten_frame_steps(&parse(source).body, &literal_value)
        .err()
        .map(|(msg, _)| msg)
}

#[test]
fn passes_are_returned_in_source_order() {
    let program = parse("gpu forall i in 0..4\n    a[i] = 1\ngpu forall i in 0..4\n    b[i] = 2\n");
    let passes =
        flatten_frame_steps(&program.body, &literal_value).expect("both children are passes");
    assert_eq!(passes.len(), 2);
    assert!(matches!(passes[0], FrameStep::Pass(pass) if std::ptr::eq(pass, &program.body[0])));
    assert!(matches!(passes[1], FrameStep::Pass(pass) if std::ptr::eq(pass, &program.body[1])));
}

/// A call standing as a statement may exchange two buffers, so it keeps its
/// place among the passes; which function it calls is the checker's to judge.
#[test]
fn a_call_keeps_its_place_between_the_passes() {
    let program = parse(concat!(
        "gpu forall i in 0..4\n    b[i] = a[i]\n",
        "swap(out a, out b)\n",
        "gpu forall i in 0..4\n    c[i] = a[i]\n",
    ));
    let steps = flatten_frame_steps(&program.body, &literal_value).expect("the block is steps");
    assert_eq!(steps.len(), 3);
    assert!(matches!(steps[0], FrameStep::Pass(_)));
    assert!(matches!(steps[1], FrameStep::Exchange(call) if std::ptr::eq(call, &program.body[1])));
    assert!(matches!(steps[2], FrameStep::Pass(_)));
}

/// An exchange inside a repeat happens once per iteration, after the passes
/// written before it.
#[test]
fn a_repeat_expands_to_one_exchange_per_iteration() {
    let program = parse(concat!(
        "for _ in 0..3\n",
        "    gpu forall i in 0..4\n",
        "        b[i] = a[i]\n",
        "    swap(out a, out b)\n",
    ));
    let steps = flatten_frame_steps(&program.body, &literal_value).expect("the block is steps");
    let order: Vec<bool> = steps
        .iter()
        .map(|step| matches!(step, FrameStep::Exchange(_)))
        .collect();
    assert_eq!(order, [false, true, false, true, false, true]);
}

/// A branch has no single place in the frame's sequence.
#[test]
fn a_branch_around_an_exchange_is_refused() {
    let msg = refusal("if ready\n    swap(out a, out b)\n").expect("a branch is no step");
    assert!(msg.contains("'swap(out a, out b)'"), "{msg}");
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
        flatten_frame_steps(&program.body, &literal_value).expect("the repeat is well formed");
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
        flatten_frame_steps(&program.body, &literal_value)
            .expect("the repeat is well formed")
            .len()
    };
    assert_eq!(count("for _ in 5..2"), 3);
    assert_eq!(count("for _ in 0..=3"), 4);
    assert_eq!(count("for _ in 2..=0"), 3);
    assert_eq!(count("for _ in -2..1"), 3);
    assert_eq!(count("for _ in 4..4"), 0);
}
