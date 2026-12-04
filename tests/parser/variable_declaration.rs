// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{parser_error_test, parser_test, variable_declaration_test};
use miri::ast::factory::{
    assign, int_literal_expression, let_variable, lhs_identifier, string_literal_expression,
    type_array, type_expr_non_null, type_float, type_int, var, variable_statement,
};
use miri::ast::{
    opt_expr, AssignmentOp, MemberVisibility, StatementKind, VariableDeclaration,
    VariableDeclarationType,
};
use miri::error::syntax::SyntaxErrorKind;

#[test]
fn test_parse_variable_declaration() {
    variable_declaration_test(
        "let x",
        vec![let_variable("x", None, None)],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_variable_declaration_with_initializer() {
    variable_declaration_test(
        "let x = 5",
        vec![let_variable("x", None, opt_expr(int_literal_expression(5)))],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_typed_variable_declaration() {
    variable_declaration_test(
        "let x float",
        vec![let_variable(
            "x",
            opt_expr(type_expr_non_null(type_float())),
            None,
        )],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_typed_variable_declaration_with_initializer() {
    variable_declaration_test(
        "let x int = 5",
        vec![let_variable(
            "x",
            opt_expr(type_expr_non_null(type_int())),
            opt_expr(int_literal_expression(5)),
        )],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_invalid_variable_declaration() {
    // A literal cannot be a variable name.
    parser_error_test(
        "let 123 = 456",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".into(),
            found: "int".into(),
        },
    );
}

#[test]
fn test_parse_mutable_variable_declaration() {
    variable_declaration_test(
        "var text = \"Hello, World!\"",
        vec![var(
            "text",
            None,
            opt_expr(string_literal_expression("Hello, World!")),
        )],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_multiple_variable_declaration_no_initializer() {
    variable_declaration_test(
        "let x, y, z",
        vec![
            let_variable("x", None, None),
            let_variable("y", None, None),
            let_variable("z", None, None),
        ],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_multiple_variable_declaration_mixed_initializer() {
    variable_declaration_test(
        "let x, y = 10, z",
        vec![
            let_variable("x", None, None),
            let_variable("y", None, opt_expr(int_literal_expression(10))),
            let_variable("z", None, None),
        ],
        MemberVisibility::Public,
    );
}

#[test]
fn test_parse_variable_declaration_and_assignment() {
    parser_test(
        "
var bar = 100
let foo = bar = 200
",
        vec![
            variable_statement(
                vec![var("bar", None, opt_expr(int_literal_expression(100)))],
                MemberVisibility::Public,
            ),
            variable_statement(
                vec![let_variable(
                    "foo",
                    None,
                    opt_expr(assign(
                        lhs_identifier("bar"),
                        AssignmentOp::Assign,
                        int_literal_expression(200),
                    )),
                )],
                MemberVisibility::Public,
            ),
        ],
    );
}

#[test]
fn test_public_variable() {
    variable_declaration_test(
        "public let x = 1",
        vec![let_variable("x", None, opt_expr(int_literal_expression(1)))],
        MemberVisibility::Public,
    );
}

#[test]
fn test_private_variable() {
    variable_declaration_test(
        "private var y",
        vec![var("y", None, None)],
        MemberVisibility::Private,
    );
}

#[test]
fn test_error_modifier_order_variable() {
    // This is not a valid statement start.
    parser_error_test(
        "let public x = 1",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".to_string(),
            found: "public".to_string(),
        },
    );
}

#[test]
fn test_error_on_trailing_comma_in_declaration() {
    parser_error_test(
        "let x, y,",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".to_string(),
            found: "end of file".to_string(),
        },
    );
}

#[test]
fn test_error_on_missing_variable_name() {
    parser_error_test(
        "let = 5",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".to_string(),
            found: "=".to_string(),
        },
    );

    parser_error_test(
        "let x, = 10",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "identifier".to_string(),
            found: "=".to_string(),
        },
    );
}

#[test]
fn test_parse_shared_variable_declaration() {
    // Shared variable: shared name type
    // Syntax: shared cache [float; 256]

    let expected_decl = VariableDeclaration {
        name: "cache".into(),
        name_span: Default::default(),
        typ: Some(Box::new(type_expr_non_null(type_array(type_float(), 256)))),
        initializer: None,
        declaration_type: VariableDeclarationType::Mutable, // Shared is mutable
        is_shared: true,
        residency: miri::ast::statement::BindingResidency::Host,
        parts: Vec::new(),
    };

    parser_test(
        "shared cache [float; 256]",
        vec![variable_statement(
            vec![expected_decl],
            MemberVisibility::Public,
        )],
    );
}

/// The names each binding of `source`'s first statement binds, in order, after
/// the post-parse pass, with the kind of binding each is.
fn expanded_bindings(source: &str) -> Vec<(String, VariableDeclarationType)> {
    let program = super::utils::parse_program(source);
    let Some(StatementKind::Variable(declarations, _)) =
        program.body.first().map(|statement| &statement.node)
    else {
        panic!("`{source}` does not open with a binding");
    };
    declarations
        .iter()
        .map(|declaration| {
            (
                declaration.name.clone(),
                declaration.declaration_type.clone(),
            )
        })
        .collect()
}

#[test]
fn test_a_destructuring_binding_expands_to_the_tuple_then_each_part() {
    use VariableDeclarationType::{Immutable, Mutable};
    assert_eq!(
        expanded_bindings("var (a, (b, _), c) = t"),
        vec![
            ("(a, (b, _), c)".to_string(), Immutable),
            ("a".to_string(), Mutable),
            ("(b, _)".to_string(), Immutable),
            ("b".to_string(), Mutable),
            ("c".to_string(), Mutable),
        ]
    );
}

#[test]
fn test_a_destructuring_binding_keeps_its_parts_for_the_type_checker() {
    let program = super::utils::parse_program("let (a, (b, c)) = t");
    let Some(StatementKind::Variable(declarations, _)) =
        program.body.first().map(|statement| &statement.node)
    else {
        panic!("expected a binding");
    };
    let whole = &declarations[0];
    assert!(whole.destructures());
    let names: Vec<&str> = whole
        .bound_names()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, vec!["a", "b", "c"]);
    assert_eq!(whole.parts.len(), 2);
}
