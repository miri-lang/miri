// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{parse_program, parser_error_test, parser_test};
use miri::ast::call_arguments::CallArguments;
use miri::ast::factory::{
    binary, call, call_with_span, expression_statement, identifier, index, int_literal_expression,
    member, named_argument,
};
use miri::ast::{BinaryOp, Expression, ExpressionKind, Statement, StatementKind};
use miri::error::syntax::{Span, SyntaxErrorKind};

#[test]
fn test_member_access_simple() {
    parser_test(
        "obj.field",
        vec![expression_statement(member(
            identifier("obj"),
            identifier("field"),
        ))],
    );
}

#[test]
fn test_index_access_simple() {
    parser_test(
        "arr[0]",
        vec![expression_statement(index(
            identifier("arr"),
            int_literal_expression(0),
        ))],
    );
}

#[test]
fn test_call_access_no_args() {
    parser_test(
        "f()",
        vec![expression_statement(call(identifier("f"), vec![]))],
    );
}

#[test]
fn test_call_access_with_args() {
    parser_test(
        "f(1, 2)",
        vec![expression_statement(call(
            identifier("f"),
            vec![int_literal_expression(1), int_literal_expression(2)],
        ))],
    );
}

#[test]
fn test_chained_member_and_index() {
    // obj.field[0]
    parser_test(
        "obj.field[0]",
        vec![expression_statement(index(
            member(identifier("obj"), identifier("field")),
            int_literal_expression(0),
        ))],
    );
}

#[test]
fn test_chained_call_and_member() {
    // f().method()
    parser_test(
        "f().method()",
        vec![expression_statement(call(
            member(call(identifier("f"), vec![]), identifier("method")),
            vec![],
        ))],
    );
}

#[test]
fn test_tuple_field_access_single() {
    // `t.0` tokenizes as Identifier then Float(.0) and is rewritten into
    // member access with an integer property.
    parser_test(
        "t.0",
        vec![expression_statement(member(
            identifier("t"),
            int_literal_expression(0),
        ))],
    );
}

#[test]
fn test_tuple_field_access_nested() {
    // `t.0.1` nests two tuple-field rewrites.
    parser_test(
        "t.0.1",
        vec![expression_statement(member(
            member(identifier("t"), int_literal_expression(0)),
            int_literal_expression(1),
        ))],
    );
}

#[test]
fn test_cast_access_simple() {
    let result = super::utils::parse_program("x as int");
    assert_eq!(result.body.len(), 1);
    let StatementKind::Expression(expression) = &result.body[0].node else {
        panic!(
            "Expected expression statement, got {:?}",
            result.body[0].node
        );
    };
    let ExpressionKind::Cast(value, target_type) = &expression.node else {
        panic!("Expected cast expression, got {:?}", expression.node);
    };
    assert!(matches!(&value.node, ExpressionKind::Identifier(..)));
    assert!(
        matches!(&target_type.node, ExpressionKind::Type(..)),
        "Expected type expression as cast target, got {:?}",
        target_type.node
    );
}

#[test]
fn test_whitespace_comparison_not_generic() {
    // a < b (with whitespace) should parse as comparison, not generic
    parser_test(
        "a < b",
        vec![expression_statement(binary(
            identifier("a"),
            BinaryOp::LessThan,
            identifier("b"),
        ))],
    );
}

#[test]
fn test_member_access_error_dangling_dot() {
    parser_error_test(
        "obj.",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".to_string(),
            found: "end of file".to_string(),
        },
    );
}

#[test]
fn test_index_access_error_unterminated() {
    parser_error_test("arr[", &SyntaxErrorKind::UnexpectedEOF);
}

#[test]
fn test_call_access_error_unterminated() {
    parser_error_test("f(", &SyntaxErrorKind::UnexpectedEOF);
}

#[test]
fn test_cast_access_error_dangling() {
    parser_error_test(
        "5 as",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "type".to_string(),
            found: "after 'as'".to_string(),
        },
    );
}

#[test]
fn test_call_member_dangling_less_than_reports_missing_expression() {
    // `a <` opens a comparison / generic-argument position that is never closed;
    // the block's `}` arrives where an operand is required, so the parser reports
    // the missing expression rather than panicking.
    parser_error_test(
        "fn foo() { a < }",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "an expression".to_string(),
            found: "}".to_string(),
        },
    );
}

/// A call to `f` handed each of `args`, those with `true` written after `out`.
fn call_to_f(args: Vec<(Expression, bool)>) -> Vec<Statement> {
    let mut written = CallArguments::default();
    for (arg, is_out) in args {
        written.push(arg, is_out.then(Span::default));
    }
    vec![expression_statement(call_with_span(
        identifier("f"),
        written,
        Span::default(),
    ))]
}

#[test]
fn test_an_argument_written_after_out_is_marked_and_its_value_is_the_place() {
    parser_test("f(out k)", call_to_f(vec![(identifier("k"), true)]));
    parser_test(
        "f(out k, 1, out g[0].n)",
        call_to_f(vec![
            (identifier("k"), true),
            (int_literal_expression(1), false),
            (
                member(
                    index(identifier("g"), int_literal_expression(0)),
                    identifier("n"),
                ),
                true,
            ),
        ]),
    );
}

#[test]
fn test_out_marks_the_argument_written_on_the_next_line() {
    parser_test(
        "f(\n    1,\n    out k\n)",
        call_to_f(vec![
            (int_literal_expression(1), false),
            (identifier("k"), true),
        ]),
    );
}

#[test]
fn test_out_marks_an_argument_named_out() {
    parser_test("f(out out)", call_to_f(vec![(identifier("out"), true)]));
}

/// `out` is a word only in front of an argument, so a binding may carry it,
/// and a call handing that binding over marks nothing.
#[test]
fn test_a_binding_named_out_is_an_ordinary_argument() {
    let out = || identifier("out");
    for (source, value) in [
        ("f(out)", out()),
        ("f(out[0])", index(out(), int_literal_expression(0))),
        ("f(out.x)", member(out(), identifier("x"))),
        (
            "f(out + 1)",
            binary(out(), BinaryOp::Add, int_literal_expression(1)),
        ),
        ("f(out(k))", call(out(), vec![identifier("k")])),
    ] {
        parser_test(source, call_to_f(vec![(value, false)]));
    }
}

#[test]
fn test_two_calls_differ_when_only_one_marks_its_argument() {
    assert_ne!(
        parse_program("f(out k)").body,
        parse_program("f(k)").body,
        "the mark is part of what a call says"
    );
}

#[test]
fn test_out_after_the_name_marks_a_named_argument() {
    let named = |name: &str, value| named_argument(name.to_string(), value);
    parser_test(
        "f(count: out k)",
        call_to_f(vec![(named("count", identifier("k")), true)]),
    );
    parser_test(
        "f(1, step: 2, count: out g[0].n,)",
        call_to_f(vec![
            (int_literal_expression(1), false),
            (named("step", int_literal_expression(2)), false),
            (
                named(
                    "count",
                    member(
                        index(identifier("g"), int_literal_expression(0)),
                        identifier("n"),
                    ),
                ),
                true,
            ),
        ]),
    );
    parser_test(
        "f(\n    count:\n        out k\n)",
        call_to_f(vec![(named("count", identifier("k")), true)]),
    );
    parser_test(
        "f(count: out out)",
        call_to_f(vec![(named("count", identifier("out")), true)]),
    );
}

/// After a name as before one, `out` is a word only in front of a value.
#[test]
fn test_a_named_argument_hands_over_a_binding_named_out() {
    let out = || identifier("out");
    for (source, value) in [
        ("f(n: out)", out()),
        ("f(n: out, m: 1)", out()),
        ("f(n: out[0])", index(out(), int_literal_expression(0))),
        (
            "f(n: out + 1)",
            binary(out(), BinaryOp::Add, int_literal_expression(1)),
        ),
        ("f(n: out(k))", call(out(), vec![identifier("k")])),
    ] {
        let mut expected = vec![(named_argument("n".to_string(), value), false)];
        if source.contains("m: 1") {
            let second = named_argument("m".to_string(), int_literal_expression(1));
            expected.push((second, false));
        }
        parser_test(source, call_to_f(expected));
    }
}

#[test]
fn test_a_mark_before_the_name_is_refused_with_the_right_spelling() {
    for source in [
        "f(out count: k)",
        "f(1, out count: k)",
        "f(out count: out k)",
    ] {
        parser_error_test(
            source,
            &SyntaxErrorKind::UnexpectedToken {
                expected: "`out` after the name, as in `count: out value`".to_string(),
                found: "out".to_string(),
            },
        );
    }
}

#[test]
fn test_a_marked_place_is_no_name_of_an_argument() {
    parser_error_test(
        "f(out xs[0]: 1)",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier for named argument".to_string(),
            found: ":".to_string(),
        },
    );
}
