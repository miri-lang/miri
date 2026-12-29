// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{assignment_expression_test, run_parser_error_tests};
use miri::ast::factory::{assign, binary, identifier, int_literal_expression, lhs_identifier};
use miri::ast::{AssignmentOp, BinaryOp};
use miri::error::syntax::SyntaxErrorKind;

#[test]
fn test_parse_assignment_expression() {
    assignment_expression_test(
        "x = 123",
        lhs_identifier("x"),
        AssignmentOp::Assign,
        int_literal_expression(123),
    );
}

#[test]
fn test_parse_chained_assignment_expression() {
    assignment_expression_test(
        "x = y = 123",
        lhs_identifier("x"),
        AssignmentOp::Assign,
        assign(
            lhs_identifier("y"),
            AssignmentOp::Assign,
            int_literal_expression(123),
        ),
    );
}

#[test]
fn test_parse_increment_assignment_expression() {
    assignment_expression_test(
        "x += 100",
        lhs_identifier("x"),
        AssignmentOp::AssignAdd,
        int_literal_expression(100),
    );
}

#[test]
fn test_parse_decrement_assignment_expression() {
    assignment_expression_test(
        "x -= 200",
        lhs_identifier("x"),
        AssignmentOp::AssignSub,
        int_literal_expression(200),
    );
}

#[test]
fn test_parse_multiplication_assignment_expression() {
    assignment_expression_test(
        "x *= 10",
        lhs_identifier("x"),
        AssignmentOp::AssignMul,
        int_literal_expression(10),
    );
}

#[test]
fn test_parse_division_assignment_expression() {
    assignment_expression_test(
        "x /= 10",
        lhs_identifier("x"),
        AssignmentOp::AssignDiv,
        int_literal_expression(10),
    );
}

#[test]
fn test_parse_modulo_assignment_expression() {
    assignment_expression_test(
        "x %= 10",
        lhs_identifier("x"),
        AssignmentOp::AssignMod,
        int_literal_expression(10),
    );
}

#[test]
fn test_parse_bitwise_and_assignment_expression() {
    assignment_expression_test(
        "x &= 12",
        lhs_identifier("x"),
        AssignmentOp::AssignBitwiseAnd,
        int_literal_expression(12),
    );
}

#[test]
fn test_parse_bitwise_or_assignment_expression() {
    assignment_expression_test(
        "x |= 12",
        lhs_identifier("x"),
        AssignmentOp::AssignBitwiseOr,
        int_literal_expression(12),
    );
}

#[test]
fn test_parse_bitwise_xor_assignment_expression() {
    assignment_expression_test(
        "x ^= 12",
        lhs_identifier("x"),
        AssignmentOp::AssignBitwiseXor,
        int_literal_expression(12),
    );
}

#[test]
fn test_parse_bitwise_xor_assignment_takes_a_whole_bitwise_expression() {
    assignment_expression_test(
        "x ^= y | 1",
        lhs_identifier("x"),
        AssignmentOp::AssignBitwiseXor,
        binary(
            identifier("y"),
            BinaryOp::BitwiseOr,
            int_literal_expression(1),
        ),
    );
}

#[test]
fn test_parse_increment_chained_assignment_expression() {
    assignment_expression_test(
        "x = y = z += 100",
        lhs_identifier("x"),
        AssignmentOp::Assign,
        assign(
            lhs_identifier("y"),
            AssignmentOp::Assign,
            assign(
                lhs_identifier("z"),
                AssignmentOp::AssignAdd,
                int_literal_expression(100),
            ),
        ),
    );
}

#[test]
fn test_parse_invalid_assignment_target() {
    run_parser_error_tests(
        vec![
            "x + 1 = 10",
            "get_x() = 10",
            "123 = 10",
            r#""hello" = 10"#,
            "await x = 5",
        ],
        &SyntaxErrorKind::InvalidLeftHandSideExpression,
    );
}

#[test]
fn test_assignment_precedence_with_binary_expression() {
    assignment_expression_test(
        "x = 1 + 2",
        lhs_identifier("x"),
        AssignmentOp::Assign,
        binary(
            int_literal_expression(1),
            BinaryOp::Add,
            int_literal_expression(2),
        ),
    );
}
