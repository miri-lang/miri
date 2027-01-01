// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{
    optional_argument, parser_error_test, parser_test, type_list_expr, type_map_expr,
    type_statement_test, type_tuple_expr,
};
use miri::ast::factory::{
    func, generic_type, let_variable, out_parameter, parameter, type_array, type_bool, type_custom,
    type_expr_non_null, type_expr_option, type_f32, type_f64, type_float, type_function,
    type_future, type_i128, type_i16, type_i32, type_i64, type_i8, type_int, type_list, type_map,
    type_result, type_set, type_string, type_tuple, type_u128, type_u16, type_u32, type_u64,
    type_u8, variable_statement,
};
use miri::ast::type_arguments::type_argument;
use miri::ast::{opt_expr, MemberVisibility};
use miri::error::syntax::SyntaxErrorKind;

#[test]
fn test_parse_list_type_in_variable() {
    type_statement_test("[int]", type_expr_non_null(type_list(type_int())));
}

#[test]
fn test_fixed_size_array_type() {
    type_statement_test("[int; 3]", type_expr_non_null(type_array(type_int(), 3)));
}

#[test]
fn test_parse_nullable_map_type_in_parameter() {
    parser_test(
        "
fn process_data(data {String: bool}?)
    // body
",
        vec![func("process_data")
            .params(vec![parameter(
                "data".into(),
                type_expr_option(type_map(type_string(), type_bool())),
                None,
                None,
            )])
            .build_empty_body()],
    );
}

#[test]
fn test_parse_tuple_type_as_return_type() {
    parser_test(
        "
fn get_coordinates() (float, float?, float)?
    // body
",
        vec![func("get_coordinates")
            .return_type(type_expr_option(type_tuple_expr(vec![
                type_argument(type_float()),
                optional_argument(type_float()),
                type_argument(type_float()),
            ])))
            .build_empty_body()],
    );
}

#[test]
fn test_parse_generic_result_type() {
    type_statement_test(
        "Result<int, String>",
        type_expr_non_null(type_result(type_int(), type_string())),
    );
}

#[test]
fn test_parse_generic_custom_type_with_nesting() {
    parser_test(
        "
fn get_data() MyContainer<[int]?, Future<String>>
    // body
",
        vec![func("get_data")
            .return_type(type_expr_non_null(type_custom(
                "MyContainer",
                Some(vec![
                    optional_argument(type_list(type_int())),  // [int]?
                    type_argument(type_future(type_string())), // future<string>
                ]),
            )))
            .build_empty_body()],
    );
}

#[test]
fn test_parse_set_type() {
    type_statement_test("{i64}", type_expr_non_null(type_set(type_i64())));
}

#[test]
fn test_error_unclosed_list_type() {
    parser_error_test("let my_list [int", &SyntaxErrorKind::UnexpectedEOF);
}

#[test]
fn test_error_malformed_map_type() {
    parser_error_test(
        "let my_map {String, int}",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "}".to_string(),
            found: ",".to_string(),
        },
    );
}

#[test]
fn test_error_incomplete_generic_type() {
    parser_error_test(
        "let my_generic MyType<int,",
        &SyntaxErrorKind::UnexpectedEOF,
    );
}

#[test]
fn test_error_empty_generic_parameters() {
    parser_error_test(
        "let my_generic MyType<>",
        &SyntaxErrorKind::InvalidTypeDeclaration {
            expected: "Generic type".to_string(),
        },
    );
}

#[test]
fn test_deeply_nested_collection_type() {
    type_statement_test(
        "[[{String: (int?, bool)}]?]?",
        type_expr_option(
            // The outer list is nullable: `[...]`?
            type_list_expr(optional_argument(
                // The inner list is nullable: `[{...}]?`
                type_list_expr(type_argument(type_map_expr(
                    // The map itself is not nullable
                    type_argument(type_string()),
                    type_argument(type_tuple_expr(vec![
                        optional_argument(type_int()), // int?
                        type_argument(type_bool()),
                    ])),
                ))),
            )),
        ),
    );
}

#[test]
fn test_grouping_parentheses_in_type() {
    type_statement_test("(String)", type_expr_non_null(type_string()));
}

#[test]
fn test_single_element_tuple_with_trailing_comma() {
    type_statement_test(
        "(String,)",
        type_expr_non_null(type_tuple(vec![type_string()])),
    );
}

#[test]
fn test_multi_element_tuple_with_trailing_comma() {
    type_statement_test(
        "(int, bool,)",
        type_expr_non_null(type_tuple(vec![type_int(), type_bool()])),
    );
}

#[test]
fn test_nullable_function_type() {
    type_statement_test(
        "(fn(s String) bool)?",
        type_expr_option(type_function(
            None,
            vec![parameter(
                "s".into(),
                type_expr_non_null(type_string()),
                None,
                None,
            )],
            opt_expr(type_expr_non_null(type_bool())),
        )),
    );
}

#[test]
fn test_error_ambiguous_nullable_function_return() {
    parser_test(
        "let x fn() int?",
        vec![variable_statement(
            vec![let_variable(
                "x",
                opt_expr(type_expr_non_null(type_function(
                    None,
                    vec![],
                    opt_expr(type_expr_option(type_int())), // The `?` applies to the return type, not the function itself.
                ))),
                None,
            )],
            MemberVisibility::Public,
        )],
    );
}

#[test]
fn test_simple_nullable_built_in_type() {
    type_statement_test("int?", type_expr_option(type_int()));
}

#[test]
fn test_error_map_missing_value_type() {
    parser_error_test(
        "let x {String:}",
        &SyntaxErrorKind::InvalidTypeDeclaration {
            expected: "Map value type".to_string(),
        },
    );
}

#[test]
fn test_error_result_type_missing_parameter() {
    parser_error_test(
        "let x Result<int>",
        &SyntaxErrorKind::UnexpectedToken {
            expected: ",".to_string(),
            found: ">".to_string(),
        },
    );
}

#[test]
fn test_error_double_nullable() {
    parser_error_test(
        "let x int??",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "an expression".to_string(),
            found: "??".to_string(),
        },
    );
}

#[test]
fn test_system_types() {
    let type_map = vec![
        ("int", type_int()),
        ("i8", type_i8()),
        ("i16", type_i16()),
        ("i32", type_i32()),
        ("i64", type_i64()),
        ("i128", type_i128()),
        ("u8", type_u8()),
        ("u16", type_u16()),
        ("u32", type_u32()),
        ("u64", type_u64()),
        ("u128", type_u128()),
        ("float", type_float()),
        ("f32", type_f32()),
        ("f64", type_f64()),
        ("String", type_string()),
        ("bool", type_bool()),
        (
            "Result<int, String>",
            type_result(type_int(), type_string()),
        ),
        ("List<float>", type_list(type_float())),
        ("Map<String, int>", type_map(type_string(), type_int())),
        ("Set<String>", type_set(type_string())),
        ("Future<String>", type_future(type_string())),
        (
            "Tuple<String, int, float>",
            type_tuple(vec![type_string(), type_int(), type_float()]),
        ),
        ("Array<String, 3>", type_array(type_string(), 3)),
    ];

    for (name, mapped_type) in type_map {
        type_statement_test(name, type_expr_non_null(mapped_type.clone()));
        type_statement_test(
            format!("{}?", name).as_str(),
            type_expr_option(mapped_type.clone()),
        );
    }
}

#[test]
fn test_function_type_with_named_parameters() {
    type_statement_test(
        "fn(x int, y String?) bool",
        type_expr_non_null(type_function(
            None, // no generics
            vec![
                parameter("x".into(), type_expr_non_null(type_int()), None, None),
                parameter("y".into(), type_expr_option(type_string()), None, None),
            ],
            opt_expr(type_expr_non_null(type_bool())),
        )),
    );
}

#[test]
fn test_function_type_returning_function_type() {
    // A function type that returns another function type.
    // Note: The inner function type must also have named parameters per current parser rules.
    type_statement_test(
        "fn() fn(x int) bool",
        type_expr_non_null(type_function(
            None,
            vec![],
            opt_expr(type_expr_non_null(type_function(
                None,
                vec![parameter(
                    "x".into(),
                    type_expr_non_null(type_int()),
                    None,
                    None,
                )],
                opt_expr(type_expr_non_null(type_bool())),
            ))),
        )),
    );
}

#[test]
fn test_list_of_function_types() {
    type_statement_test(
        "[fn(s String) bool]",
        type_expr_non_null(type_list(type_function(
            None,
            vec![parameter(
                "s".into(),
                type_expr_non_null(type_string()),
                None,
                None,
            )],
            opt_expr(type_expr_non_null(type_bool())),
        ))),
    );
}

#[test]
fn test_function_type_with_generics() {
    type_statement_test(
        "fn<T>(item T) T",
        type_expr_non_null(type_function(
            Some(vec![generic_type("T", None)]),
            vec![parameter(
                "item".into(),
                type_expr_non_null(type_custom("T", None)),
                None,
                None,
            )],
            opt_expr(type_expr_non_null(type_custom("T", None))),
        )),
    );
}

#[test]
fn test_crazy_nested_function_type() {
    type_statement_test(
        "fn<T>(cb fn(item T) bool, items [T]?) (fn() T)?",
        type_expr_non_null(type_function(
            Some(vec![generic_type("T", None)]), // generics: <T>
            vec![
                // parameters
                parameter(
                    "cb".into(),
                    type_expr_non_null(type_function(
                        None,
                        vec![parameter(
                            "item".into(),
                            type_expr_non_null(type_custom("T", None)),
                            None,
                            None,
                        )],
                        opt_expr(type_expr_non_null(type_bool())),
                    )),
                    None,
                    None,
                ),
                parameter(
                    "items".into(),
                    type_expr_option(type_list(type_custom("T", None))),
                    None,
                    None,
                ),
            ],
            // return type: (fn() T)?
            opt_expr(type_expr_option(type_function(
                // <-- This is now a nullable function, not a tuple
                None,
                vec![],
                opt_expr(type_expr_non_null(type_custom("T", None))),
            ))),
        )),
    );
}

#[test]
fn test_function_type_with_trailing_comma() {
    parser_test(
        "let x fn(a int,)",
        vec![variable_statement(
            vec![let_variable(
                "x",
                opt_expr(type_expr_non_null(type_function(
                    None,
                    vec![parameter(
                        "a".into(),
                        type_expr_non_null(type_int()),
                        None,
                        None,
                    )],
                    None,
                ))),
                None,
            )],
            MemberVisibility::Public,
        )],
    );
}

/// A value argument written as `value`.
fn value(value: miri::ast::type_arguments::ValueArg) -> miri::ast::type_arguments::TypeArgument {
    miri::ast::node::IdNode::new(
        0,
        miri::ast::type_arguments::TypeArgKind::Value(value),
        miri::error::syntax::Span::default(),
    )
}

#[test]
fn a_value_argument_written_as_arithmetic_keeps_its_operator_and_operands() {
    use miri::ast::type_arguments::{ArithOp, ValueArg};
    type_statement_test(
        "Buf<int, Size * 2>",
        type_expr_non_null(type_custom(
            "Buf",
            Some(vec![
                type_argument(type_int()),
                value(ValueArg::Binary(
                    ArithOp::Mul,
                    Box::new(ValueArg::Name("Size".to_string())),
                    Box::new(ValueArg::Int(2)),
                )),
            ]),
        )),
    );
}

#[test]
fn a_negated_value_argument_is_the_negative_integer() {
    use miri::ast::type_arguments::ValueArg;
    type_statement_test(
        "Buf<int, -1>",
        type_expr_non_null(type_custom(
            "Buf",
            Some(vec![type_argument(type_int()), value(ValueArg::Int(-1))]),
        )),
    );
}

#[test]
fn a_value_argument_past_the_signed_range_is_kept_for_the_type_checker_to_refuse() {
    use miri::ast::type_arguments::ValueArg;
    let magnitude = i128::MAX as u128 + 1;
    type_statement_test(
        "Buf<int, 170141183460469231731687303715884105728>",
        type_expr_non_null(type_custom(
            "Buf",
            Some(vec![
                type_argument(type_int()),
                value(ValueArg::OutOfRange {
                    negative: false,
                    magnitude,
                }),
            ]),
        )),
    );
    type_statement_test(
        "Buf<int, -170141183460469231731687303715884105729>",
        type_expr_non_null(type_custom(
            "Buf",
            Some(vec![
                type_argument(type_int()),
                value(ValueArg::OutOfRange {
                    negative: true,
                    magnitude: magnitude + 1,
                }),
            ]),
        )),
    );
}

#[test]
fn the_most_negative_value_argument_is_an_integer() {
    use miri::ast::type_arguments::ValueArg;
    type_statement_test(
        "Buf<int, -170141183460469231731687303715884105728>",
        type_expr_non_null(type_custom(
            "Buf",
            Some(vec![
                type_argument(type_int()),
                value(ValueArg::Int(i128::MIN)),
            ]),
        )),
    );
}

#[test]
fn an_argument_that_is_neither_a_type_nor_a_value_is_refused() {
    for written in ["let b Buf<int, \"four\">", "let b Buf<int, true>"] {
        parser_error_test(
            written,
            &SyntaxErrorKind::InvalidTypeDeclaration {
                expected: "a type, or an integer, a constant or arithmetic over them".to_string(),
            },
        );
    }
}

/// `fn(<params>)` as the parser reads it.
fn function_type(params: Vec<miri::ast::common::Parameter>) -> miri::ast::expression::Expression {
    type_expr_non_null(type_function(None, params, None))
}

#[test]
fn a_function_type_declares_an_out_parameter() {
    let out = |name: &str| out_parameter(name.into(), type_expr_non_null(type_int()), None, None);
    let lent = |name: &str| parameter(name.into(), type_expr_non_null(type_int()), None, None);
    type_statement_test("fn(out int)", function_type(vec![out("")]));
    type_statement_test("fn(n out int)", function_type(vec![out("n")]));
    type_statement_test(
        "fn(int, out int, n out int, m int,)",
        function_type(vec![lent(""), out(""), out("n"), lent("m")]),
    );
}

#[test]
fn an_out_parameter_of_a_function_type_takes_any_type() {
    let out = |ty| out_parameter(String::new(), ty, None, None);
    type_statement_test(
        "fn(out [int], out fn(out int), out int?)",
        function_type(vec![
            out(type_expr_non_null(type_list(type_int()))),
            out(function_type(vec![out(type_expr_non_null(type_int()))])),
            out(type_expr_option(type_int())),
        ]),
    );
}

#[test]
fn an_out_in_a_function_type_needs_the_type_it_writes() {
    for written in ["let f fn(out)", "let f fn(n out)", "let f fn(n out, int)"] {
        parser_error_test(written, &SyntaxErrorKind::MissingTypeExpression);
    }
}

#[test]
fn an_out_before_the_name_in_a_function_type_is_refused_as_in_a_declaration() {
    parser_error_test(
        "let f fn(out n int)",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "the name before `out`, as in `n out int`".to_string(),
            found: "out".to_string(),
        },
    );
}
