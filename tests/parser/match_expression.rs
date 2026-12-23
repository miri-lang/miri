// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{parse_program, parser_error_test, parser_test};
use miri::ast::factory::{
    binary, block, call, enum_statement, enum_value, expression_statement, identifier, int_literal,
    int_literal_expression, let_variable, match_expression, member, string_literal_expression,
    type_expr_non_null, type_string, variable_statement,
};
use miri::ast::{opt_expr, BinaryOp, MatchBranch, MemberVisibility, Pattern};
use miri::error::syntax::SyntaxErrorKind;
use miri::lexer::RegexToken;

#[test]
fn test_match_expression_block() {
    parser_test(
        "
match x
    1: print('one')
    2
        print('two')
    default: print('other')
",
        vec![expression_statement(match_expression(
            identifier("x"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(1))],
                    guard: None,
                    body: Box::new(expression_statement(call(
                        identifier("print"),
                        vec![string_literal_expression("one")],
                    ))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(2))],
                    guard: None,
                    body: Box::new(block(vec![expression_statement(call(
                        identifier("print"),
                        vec![string_literal_expression("two")],
                    ))])),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Default],
                    guard: None,
                    body: Box::new(expression_statement(call(
                        identifier("print"),
                        vec![string_literal_expression("other")],
                    ))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_expression_fully_inline() {
    parser_test(
        "match x: 1: 'one', 2: 'two', default: 'other'",
        vec![expression_statement(match_expression(
            identifier("x"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(1))],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("one"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(2))],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("two"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Default],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("other"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_with_guard() {
    parser_test(
        "
match num
    x if x > 10: 'large'
    x: 'small'
",
        vec![expression_statement(match_expression(
            identifier("num"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("x".to_string())],
                    guard: Some(Box::new(binary(
                        identifier("x"),
                        BinaryOp::GreaterThan,
                        int_literal_expression(10),
                    ))),
                    body: Box::new(expression_statement(string_literal_expression("large"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("x".to_string())],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("small"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_with_multiple_patterns() {
    parser_test(
        "
match code
    200 | 201 | 204: 'Success'
    404: 'Not Found'
",
        vec![expression_statement(match_expression(
            identifier("code"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![
                        Pattern::Literal(int_literal(200)),
                        Pattern::Literal(int_literal(201)),
                        Pattern::Literal(int_literal(204)),
                    ],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("Success"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(404))],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("Not Found"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_with_tuple_pattern() {
    parser_test(
        "
match point
    (0, 0): 'origin'
    (x, 0): 'on x-axis'
",
        vec![expression_statement(match_expression(
            identifier("point"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Tuple(vec![
                        Pattern::Literal(int_literal(0)),
                        Pattern::Literal(int_literal(0)),
                    ])],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("origin"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Tuple(vec![
                        Pattern::Identifier("x".to_string()),
                        Pattern::Literal(int_literal(0)),
                    ])],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("on x-axis"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_with_regex_pattern() {
    parser_test(
        r#"
match text
    re"^\d+$": 'digits only'
    re"^[a-z]+$": 'lowercase only'
"#,
        vec![expression_statement(match_expression(
            identifier("text"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Regex(RegexToken {
                        body: "^\\d+$".to_string(),
                        ignore_case: false,
                        global: false,
                        multiline: false,
                        dot_all: false,
                        unicode: false,
                    })],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression(
                        "digits only",
                    ))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Regex(RegexToken {
                        body: "^[a-z]+$".to_string(),
                        ignore_case: false,
                        global: false,
                        multiline: false,
                        dot_all: false,
                        unicode: false,
                    })],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression(
                        "lowercase only",
                    ))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_error_match_missing_body() {
    parser_error_test(
        "
match x
    1
",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "a body after ':' on this line, or an indented block on the lines below"
                .to_string(),
            found: "end of expression".to_string(),
        },
    );
}

#[test]
fn test_error_match_invalid_guard() {
    // Guard must be a valid expression, `1 2` is not.
    parser_error_test(
        "
match x
    y if 1 2: 'invalid'
",
        &SyntaxErrorKind::UnexpectedToken {
            expected: "a body after ':' on this line, or an indented block on the lines below"
                .to_string(),
            found: "int".to_string(),
        },
    );
}

#[test]
fn test_error_duplicate_patterns() {
    parser_error_test(
        "
match x
    1: 'one'
    1: 'duplicate'
",
        &SyntaxErrorKind::DuplicateMatchPattern,
    );
}

#[test]
fn test_error_duplicate_patterns_with_guard() {
    parser_error_test(
        "
match x
    x if x > 0: 'one'
    x if x > 0: 'duplicate'
",
        &SyntaxErrorKind::DuplicateMatchPattern,
    );
}

#[test]
fn test_duplicate_patterns_with_different_guard() {
    parser_test(
        "
match x
    x if x > 0: 'one'
    x if x < 0: 'no duplicate'
",
        vec![expression_statement(match_expression(
            identifier("x"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("x".to_string())],
                    guard: opt_expr(binary(
                        identifier("x"),
                        BinaryOp::GreaterThan,
                        int_literal_expression(0),
                    )),
                    body: Box::new(expression_statement(string_literal_expression("one"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("x".to_string())],
                    guard: opt_expr(binary(
                        identifier("x"),
                        BinaryOp::LessThan,
                        int_literal_expression(0),
                    )),
                    body: Box::new(expression_statement(string_literal_expression(
                        "no duplicate",
                    ))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_with_complex_subject() {
    // The subject of a match can be any expression, not just an identifier.
    parser_test(
        "
match get_value() + 1
    1: 'one'
    _: 'other'
",
        vec![expression_statement(match_expression(
            binary(
                call(identifier("get_value"), vec![]),
                BinaryOp::Add,
                int_literal_expression(1),
            ),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(1))],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("one"))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("_".to_string())],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("other"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_match_as_return_value() {
    // A match expression can be used as the value in a variable assignment or return.
    parser_test(
        "
let result = match x: 1: 'one', _: 'other'
",
        vec![variable_statement(
            vec![let_variable(
                "result",
                None,
                opt_expr(match_expression(
                    identifier("x"),
                    vec![
                        MatchBranch {
                            pattern_spans: Vec::new(),
                            patterns: vec![Pattern::Literal(int_literal(1))],
                            guard: None,
                            body: Box::new(expression_statement(string_literal_expression("one"))),
                            is_mutable: false,
                        },
                        MatchBranch {
                            pattern_spans: Vec::new(),
                            patterns: vec![Pattern::Identifier("_".to_string())],
                            guard: None,
                            body: Box::new(expression_statement(string_literal_expression(
                                "other",
                            ))),
                            is_mutable: false,
                        },
                    ],
                )),
            )],
            MemberVisibility::Public,
        )],
    );
}

#[test]
fn test_nested_match_expression() {
    // The body of a match branch can contain another match expression.
    parser_test(
        "
match a
    1: match b
        2: 'inner'
        _: 'other inner'
    _: 'outer'
",
        vec![expression_statement(match_expression(
            identifier("a"),
            vec![
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Literal(int_literal(1))],
                    guard: None,
                    body: Box::new(expression_statement(match_expression(
                        identifier("b"),
                        vec![
                            MatchBranch {
                                pattern_spans: Vec::new(),
                                patterns: vec![Pattern::Literal(int_literal(2))],
                                guard: None,
                                body: Box::new(expression_statement(string_literal_expression(
                                    "inner",
                                ))),
                                is_mutable: false,
                            },
                            MatchBranch {
                                pattern_spans: Vec::new(),
                                patterns: vec![Pattern::Identifier("_".to_string())],
                                guard: None,
                                body: Box::new(expression_statement(string_literal_expression(
                                    "other inner",
                                ))),
                                is_mutable: false,
                            },
                        ],
                    ))),
                    is_mutable: false,
                },
                MatchBranch {
                    pattern_spans: Vec::new(),
                    patterns: vec![Pattern::Identifier("_".to_string())],
                    guard: None,
                    body: Box::new(expression_statement(string_literal_expression("outer"))),
                    is_mutable: false,
                },
            ],
        ))],
    );
}

#[test]
fn test_error_on_empty_match() {
    // A match expression must have at least one branch.
    parser_error_test("match x:", &SyntaxErrorKind::MissingMatchBranches);
    parser_error_test("match x\n    \n", &SyntaxErrorKind::MissingMatchBranches);
}

#[test]
fn test_match_enum() {
    parser_test(
        "
enum Color: Red, Green, Blue
let c = Color.Red
match c
    Color.Red: 1
    Color.Green: 2
    Color.Blue: 3
",
        vec![
            enum_statement(
                identifier("Color"),
                None,
                vec![
                    enum_value("Red", vec![]),
                    enum_value("Green", vec![]),
                    enum_value("Blue", vec![]),
                ],
                vec![],
                MemberVisibility::Public,
                Vec::new(),
            ),
            variable_statement(
                vec![let_variable(
                    "c",
                    None,
                    opt_expr(member(identifier("Color"), identifier("Red"))),
                )],
                MemberVisibility::Public,
            ),
            expression_statement(match_expression(
                identifier("c"),
                vec![
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::Member(
                            Box::new(Pattern::Identifier("Color".to_string())),
                            "Red".to_string(),
                        )],
                        guard: None,
                        body: Box::new(expression_statement(int_literal_expression(1))),
                        is_mutable: false,
                    },
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::Member(
                            Box::new(Pattern::Identifier("Color".to_string())),
                            "Green".to_string(),
                        )],
                        guard: None,
                        body: Box::new(expression_statement(int_literal_expression(2))),
                        is_mutable: false,
                    },
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::Member(
                            Box::new(Pattern::Identifier("Color".to_string())),
                            "Blue".to_string(),
                        )],
                        guard: None,
                        body: Box::new(expression_statement(int_literal_expression(3))),
                        is_mutable: false,
                    },
                ],
            )),
        ],
    );
}

#[test]
fn test_match_enum_with_binding() {
    parser_test(
        "
enum Color: Red(String), Green(String), Blue(String)
let c = Color.Red('#ff0000')
match c
    Color.Red(x): x
    Color.Green(x): x
    Color.Blue(x): x
",
        vec![
            enum_statement(
                identifier("Color"),
                None,
                vec![
                    enum_value("Red", vec![type_expr_non_null(type_string())]),
                    enum_value("Green", vec![type_expr_non_null(type_string())]),
                    enum_value("Blue", vec![type_expr_non_null(type_string())]),
                ],
                vec![],
                MemberVisibility::Public,
                Vec::new(),
            ),
            variable_statement(
                vec![let_variable(
                    "c",
                    None,
                    opt_expr(call(
                        member(identifier("Color"), identifier("Red")),
                        vec![string_literal_expression("#ff0000")],
                    )),
                )],
                MemberVisibility::Public,
            ),
            expression_statement(match_expression(
                identifier("c"),
                vec![
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::EnumVariant(
                            Box::new(Pattern::Member(
                                Box::new(Pattern::Identifier("Color".to_string())),
                                "Red".to_string(),
                            )),
                            vec![Pattern::Identifier("x".to_string())],
                        )],
                        guard: None,
                        body: Box::new(expression_statement(identifier("x"))),
                        is_mutable: false,
                    },
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::EnumVariant(
                            Box::new(Pattern::Member(
                                Box::new(Pattern::Identifier("Color".to_string())),
                                "Green".to_string(),
                            )),
                            vec![Pattern::Identifier("x".to_string())],
                        )],
                        guard: None,
                        body: Box::new(expression_statement(identifier("x"))),
                        is_mutable: false,
                    },
                    MatchBranch {
                        pattern_spans: Vec::new(),
                        patterns: vec![Pattern::EnumVariant(
                            Box::new(Pattern::Member(
                                Box::new(Pattern::Identifier("Color".to_string())),
                                "Blue".to_string(),
                            )),
                            vec![Pattern::Identifier("x".to_string())],
                        )],
                        guard: None,
                        body: Box::new(expression_statement(identifier("x"))),
                        is_mutable: false,
                    },
                ],
            )),
        ],
    );
}

#[test]
fn test_a_colon_takes_an_indented_arm_body_like_every_other_block_header() {
    // `if x:`, `while x:` and `fn f() int:` all accept their body on the lines
    // below. An arm that accepted only a same-line body would leave the match
    // the one construct where a reader has to remember which colon may end a
    // line, so the two spellings have to parse to the same tree.
    let with_colon = parse_program(
        "
match x
    1:
        print('one')
    default:
        print('other')
",
    );
    let without_colon = parse_program(
        "
match x
    1
        print('one')
    default
        print('other')
",
    );

    assert_eq!(with_colon, without_colon);
}

#[test]
fn test_an_indented_arm_body_may_hold_more_than_one_statement() {
    let program = parse_program(
        "
match x
    1:
        print('one')
        print('again')
    default:
        print('other')
",
    );

    assert_eq!(program.body.len(), 1, "the match is one statement");
}

#[test]
fn test_a_guard_may_precede_a_colon_that_opens_a_block() {
    let with_colon = parse_program(
        "
match x
    n if n > 0:
        print('positive')
    default:
        print('other')
",
    );
    let without_colon = parse_program(
        "
match x
    n if n > 0
        print('positive')
    default
        print('other')
",
    );

    assert_eq!(with_colon, without_colon);
}

#[test]
fn test_an_operator_opening_the_line_after_a_block_match_starts_a_statement() {
    // The match ends at its dedent, so `-1` below it is a statement of its
    // own rather than the right operand of a subtraction from the match.
    for operator_line in ["-1", "+1"] {
        let program = parse_program(&format!(
            "
let m = match x
    1: 5
    _: 6
{operator_line}
"
        ));

        assert_eq!(program.body.len(), 2, "{operator_line}: {program:#?}");
    }
}
