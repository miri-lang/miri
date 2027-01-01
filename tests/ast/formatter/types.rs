// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A type rendered from the tree alone is spelled the way a program writes
//! it, and the spelling parses back to the type it was rendered from: a
//! diagnostic or a repair that shows a type shows one a reader can copy.

use miri::ast::expression::ExpressionKind;
use miri::ast::factory::{
    out_parameter, parameter, type_array, type_bool, type_custom, type_expr_non_null,
    type_expr_option, type_f32, type_function, type_future, type_int, type_list, type_map,
    type_open_argument, type_option, type_result, type_set, type_string, type_tuple,
};
use miri::ast::formatter::types::type_text;
use miri::ast::statement::StatementKind;
use miri::ast::type_arguments::{marked_type_argument, type_argument, value_argument};
use miri::ast::types::{is_same_type, Type, TypeKind, VALUE_GENERIC_MARKER};
use miri::error::syntax::Span;
use miri::lexer::Lexer;
use miri::parser::Parser;

/// The type `let x <text>` declares, as the parser reads it.
fn parsed(text: &str) -> Type {
    let source = format!("let x {text}\n");
    let mut lexer = Lexer::new(&source);
    let mut parser = Parser::new(&mut lexer, &source);
    let program = parser
        .parse()
        .unwrap_or_else(|error| panic!("'{text}' does not parse: {error:?}"));
    let Some(StatementKind::Variable(declarations, _)) = program.body.first().map(|s| &s.node)
    else {
        panic!("'{text}' declares no binding");
    };
    let Some(ExpressionKind::Type(ty, nullable)) = declarations[0].typ.as_ref().map(|t| &t.node)
    else {
        panic!("'{text}' names no type");
    };
    if *nullable {
        type_option((**ty).clone())
    } else {
        (**ty).clone()
    }
}

/// Asserts `ty` is spelled `expected`, and that the spelling parses back to
/// `ty`.
fn assert_spelled_and_parsed_back(ty: Type, expected: &str) {
    let text = type_text(&ty.kind);
    assert_eq!(text, expected, "{ty:?}");
    let back = parsed(&text);
    assert!(
        is_same_type(&ty, &back),
        "'{text}' parses back to {back:?}, not {ty:?}"
    );
}

/// `fn(<params>) <result>`, each parameter written as its type alone.
fn function(params: Vec<Type>, result: Option<Type>) -> Type {
    let params = (params.into_iter())
        .map(|ty| parameter(String::new(), type_expr_non_null(ty), None, None))
        .collect();
    type_function(None, params, result.map(type_expr_non_null).map(Box::new))
}

#[test]
fn scalars_are_spelled_by_their_names() {
    assert_spelled_and_parsed_back(type_int(), "int");
    assert_spelled_and_parsed_back(type_f32(), "f32");
    assert_spelled_and_parsed_back(type_bool(), "bool");
    assert_spelled_and_parsed_back(type_string(), "String");
}

#[test]
fn a_list_is_spelled_in_brackets() {
    assert_spelled_and_parsed_back(type_list(type_int()), "[int]");
}

#[test]
fn an_array_is_spelled_with_its_size() {
    let point = type_custom("Point", None);
    assert_spelled_and_parsed_back(type_array(point, 1), "[Point; 1]");
}

#[test]
fn a_set_and_a_map_are_spelled_in_braces() {
    assert_spelled_and_parsed_back(type_set(type_string()), "{String}");
    assert_spelled_and_parsed_back(type_map(type_string(), type_int()), "{String: int}");
}

#[test]
fn a_tuple_is_spelled_in_parentheses() {
    let pair = type_tuple(vec![type_list(type_int()), type_int()]);
    assert_spelled_and_parsed_back(pair.clone(), "([int], int)");
    assert_spelled_and_parsed_back(type_list(pair), "[([int], int)]");
}

#[test]
fn a_tuple_of_one_element_keeps_the_comma_that_makes_it_a_tuple() {
    assert_spelled_and_parsed_back(type_tuple(vec![type_int()]), "(int,)");
}

#[test]
fn an_optional_is_spelled_with_a_question_mark() {
    assert_spelled_and_parsed_back(type_option(type_int()), "int?");
    let element = marked_type_argument(type_int(), true, Span::default());
    let list = type_custom("List", Some(vec![element]));
    assert_spelled_and_parsed_back(list, "[int?]");
}

/// A bare `None` and an empty array literal name no type. A reader is shown
/// the value the program wrote, never a payload or a parameter it did not.
#[test]
fn a_type_nothing_named_is_spelled_as_the_value_that_left_it_open() {
    let none = type_option(Type::new(TypeKind::Void, Span::default()));
    assert_eq!(type_text(&none.kind), "None");
    assert_eq!(type_text(&type_list(none).kind), "[None]");
    let empty = type_array(type_open_argument("T"), 0);
    assert_eq!(type_text(&empty.kind), "[]");
}

#[test]
fn a_function_type_is_spelled_as_a_program_writes_it() {
    let unary = function(vec![type_int()], Some(type_int()));
    assert_spelled_and_parsed_back(unary, "fn(int) int");
    assert_spelled_and_parsed_back(function(vec![], None), "fn()");
    let optional_result = type_function(
        None,
        vec![parameter(
            String::new(),
            type_expr_non_null(type_int()),
            None,
            None,
        )],
        Some(Box::new(type_expr_option(type_int()))),
    );
    assert_spelled_and_parsed_back(optional_result, "fn(int) int?");
}

/// The `out` changes how the argument is passed, so a type spelled without it
/// would be another type.
#[test]
fn a_function_type_is_spelled_with_the_out_of_each_parameter() {
    let out = |ty| out_parameter(String::new(), type_expr_non_null(ty), None, None);
    let lent = |ty| parameter(String::new(), type_expr_non_null(ty), None, None);
    assert_spelled_and_parsed_back(
        type_function(None, vec![out(type_int()), lent(type_string())], None),
        "fn(out int, String)",
    );
    let step = type_function(None, vec![out(type_list(type_int()))], None);
    assert_spelled_and_parsed_back(type_list(step), "[fn(out [int])]");
}

#[test]
fn an_optional_function_is_grouped_so_the_mark_is_not_its_result() {
    let optional = type_option(function(vec![type_int()], Some(type_int())));
    assert_spelled_and_parsed_back(optional, "(fn(int) int)?");
}

#[test]
fn a_generic_class_is_spelled_with_angle_brackets() {
    let boxed = type_custom("Box", Some(vec![type_argument(type_int())]));
    assert_spelled_and_parsed_back(boxed, "Box<int>");
    assert_spelled_and_parsed_back(
        type_result(type_int(), type_string()),
        "Result<int, String>",
    );
    assert_spelled_and_parsed_back(type_future(type_int()), "Future<int>");
}

#[test]
fn a_value_argument_is_spelled_as_its_value() {
    let wrap = type_custom(
        "Wrap",
        Some(vec![type_argument(type_int()), value_argument(3)]),
    );
    assert_spelled_and_parsed_back(wrap, "Wrap<int, 3>");
    let marker = TypeKind::Custom(
        VALUE_GENERIC_MARKER.to_string(),
        Some(vec![value_argument(3)]),
    );
    assert_eq!(type_text(&marker), "3");
}

#[test]
fn a_type_parameter_is_spelled_by_the_name_it_is_written_with() {
    assert_eq!(type_text(&type_open_argument("T").kind), "T");
}

#[test]
fn a_private_type_is_spelled_by_the_name_its_declaration_writes() {
    assert_eq!(
        type_text(&TypeKind::Custom("shapes.Point".to_string(), None)),
        "Point"
    );
}
