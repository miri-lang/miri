// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::{
    error::syntax::SyntaxErrorKind,
    lexer::{Lexer, RegexToken, Token},
};

use super::utils::{lexer_error_test, lexer_token_test, run_lexer_error_tests, run_lexer_tests};

#[test]
fn test_strings() {
    lexer_token_test(
        "'single quote' \"double quote\"",
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_empty_strings() {
    lexer_token_test("'' \"\"", vec![Token::String, Token::String]);
}

#[test]
fn test_strings_with_escapes() {
    lexer_token_test(
        r#"'string with \' quote' "string with \" quote""#,
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_string_with_uncommon_escapes() {
    // Test escapes for backslash and different quote types
    lexer_token_test(
        r#""a \\ b" 'c \' d' "e \" f""#,
        vec![Token::String, Token::String, Token::String],
    );
}

#[test]
fn test_multiline_strings() {
    lexer_token_test(
        "'line1\nline2' \"line1\nline2\"",
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_mixed_quotes_in_strings() {
    lexer_token_test(
        r#"'string with "double" quotes' "string with 'single' quotes""#,
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_unicode_strings() {
    lexer_token_test(
        r#""Hello 世界" "🚀 rocket""#,
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_nested_strings() {
    lexer_token_test(r#"" \"inner\" 'inner' ""#, vec![Token::String]);

    lexer_token_test(r#"' \'inner\' "inner" '"#, vec![Token::String]);
}

#[test]
fn test_unclosed_string_literal() {
    // An unclosed string should likely be tokenized up to the end of the line
    // and not consume the rest of the file.
    lexer_error_test("'unclosed string", &SyntaxErrorKind::InvalidToken);
}

#[test]
fn test_unclosed_double_quoted_string_literal() {
    lexer_error_test(r#""unclosed string"#, &SyntaxErrorKind::InvalidToken);
}

#[test]
fn test_string_ending_in_a_backslash_is_unclosed() {
    // The trailing backslash escapes the closing quote, so the literal never
    // terminates: both quote styles must fail rather than swallow the rest.
    run_lexer_error_tests(
        vec![r#""tail\"#, r#"'tail\"#],
        &SyntaxErrorKind::InvalidToken,
    );
}

#[test]
fn test_unclosed_formatted_string_is_an_invalid_token() {
    run_lexer_error_tests(
        vec![r#"f"unclosed"#, r#"f'unclosed"#],
        &SyntaxErrorKind::InvalidToken,
    );
}

#[test]
fn test_string_with_complex_escapes() {
    lexer_token_test(r#""a \\\" b""#, vec![Token::String]);
    lexer_token_test(r#"'a \\\' b'"#, vec![Token::String]);
}

#[test]
fn test_f_string() {
    lexer_token_test(
        r#"f"val={x+1} and more {y+2}""#,
        vec![
            Token::FormattedStringStart(Box::new("val=".to_string())),
            Token::Identifier,
            Token::Plus,
            Token::Int,
            Token::FormattedStringMiddle(Box::new(" and more ".to_string())),
            Token::Identifier,
            Token::Plus,
            Token::Int,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_empty() {
    lexer_token_test(
        r#"f"" f''"#,
        vec![
            Token::FormattedStringStart(Box::new("".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
            Token::FormattedStringStart(Box::new("".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_no_expressions() {
    lexer_token_test(
        r#"f"this is just a string""#,
        vec![
            Token::FormattedStringStart(Box::new("this is just a string".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_starts_with_expression() {
    lexer_token_test(
        r#"f"{x} starts here""#,
        vec![
            Token::FormattedStringStart(Box::new("".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new(" starts here".to_string())),
        ],
    );
}

#[test]
fn test_f_string_ends_with_expression() {
    lexer_token_test(
        r#"f"ends with {x}""#,
        vec![
            Token::FormattedStringStart(Box::new("ends with ".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_adjacent_expressions() {
    lexer_token_test(
        r#"f"{x}{y}""#,
        vec![
            Token::FormattedStringStart(Box::new("".to_string())),
            Token::Identifier,
            Token::FormattedStringMiddle(Box::new("".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_escaped_braces() {
    lexer_token_test(
        r#"f"Literal braces: \{ and \}""#,
        vec![
            Token::FormattedStringStart(Box::new("Literal braces: \\{ and \\}".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_escaped_braces_and_expression() {
    lexer_token_test(
        r#"f"\{ not code \} but {x} is""#,
        vec![
            Token::FormattedStringStart(Box::new("\\{ not code \\} but ".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new(" is".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_nested_braces_in_expression() {
    lexer_token_test(
        r#"f"A map: {{'key': 'value'}}""#,
        vec![
            Token::FormattedStringStart(Box::new("A map: ".to_string())),
            Token::LBrace,
            Token::String,
            Token::Colon,
            Token::String,
            Token::RBrace,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_single_quotes() {
    lexer_token_test(
        r#"f'hello {name}'"#,
        vec![
            Token::FormattedStringStart(Box::new("hello ".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_string_literal_in_expression() {
    lexer_token_test(
        r#"f"path: {'/home/' + user}""#,
        vec![
            Token::FormattedStringStart(Box::new("path: ".to_string())),
            Token::String,
            Token::Plus,
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_nested_string_literal() {
    lexer_error_test(
        r#"f"Greeting: {\"hello \" + name}""#,
        &SyntaxErrorKind::BackslashInFStringExpression,
    );
}

#[test]
fn test_f_string_error_unclosed_brace() {
    lexer_error_test(
        r#"f"unclosed {x""#,
        &SyntaxErrorKind::InvalidFormattedStringExpression,
    );
}

#[test]
fn test_f_string_with_nested_f_string() {
    lexer_token_test(
        r#"f"Outer value: {f'inner value: {x + 1}'}""#,
        vec![
            Token::FormattedStringStart(Box::new("Outer value: ".to_string())),
            // Start of inner f-string
            Token::FormattedStringStart(Box::new("inner value: ".to_string())),
            Token::Identifier,
            Token::Plus,
            Token::Int,
            Token::FormattedStringEnd(Box::new("".to_string())),
            // End of outer f-string
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_regex_inside() {
    lexer_token_test(
        r#"f"The pattern is {re'a-z'i}""#,
        vec![
            Token::FormattedStringStart(Box::new("The pattern is ".to_string())),
            Token::Regex(Box::new(RegexToken {
                body: "a-z".to_string(),
                ignore_case: true,
                global: false,
                multiline: false,
                dot_all: false,
                unicode: false,
            })),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_complex_escapes_in_expression() {
    lexer_error_test(
        r#"f"Command: {\"echo \\\"hello world\\\"\"}""#,
        &SyntaxErrorKind::BackslashInFStringExpression,
    );
}

#[test]
fn test_f_string_with_escaped_backslash_before_quote() {
    lexer_error_test(
        r#"f"Path: {\"C:\\\\Users\\\\\"}""#,
        &SyntaxErrorKind::BackslashInFStringExpression,
    );
}

#[test]
fn test_f_string_with_regex() {
    lexer_error_test(
        r#"f"Pattern: {re'^\d+$'}""#,
        &SyntaxErrorKind::BackslashInFStringExpression,
    );
}

#[test]
fn test_f_string_with_empty_expression() {
    lexer_token_test(
        r#"f"Empty: {}""#,
        vec![
            Token::FormattedStringStart(Box::new("Empty: ".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_escaped_backslash_before_brace() {
    lexer_token_test(
        r#"f"Literal backslash: \\{1+1}""#,
        vec![
            Token::FormattedStringStart(Box::new("Literal backslash: \\\\".to_string())),
            Token::Int,
            Token::Plus,
            Token::Int,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_double_braces() {
    lexer_token_test(
        r#"f"Literal backslash: \\{{'a': 1}}""#,
        vec![
            Token::FormattedStringStart(Box::new("Literal backslash: \\\\".to_string())),
            Token::LBrace,
            Token::String,
            Token::Colon,
            Token::Int,
            Token::RBrace,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_keyword_in_formatted_string() {
    lexer_token_test(
        r#"f"The value is {if x: 1 else: 0}""#,
        vec![
            Token::FormattedStringStart(Box::new("The value is ".to_string())),
            Token::If,
            Token::Identifier,
            Token::Colon,
            Token::Int,
            Token::Else,
            Token::Colon,
            Token::Int,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_error_unclosed_string() {
    run_lexer_error_tests(
        vec![r#"f"this is not closed"#, r#"f"unclosed with expr {x}"#],
        &SyntaxErrorKind::InvalidToken,
    );
}

#[test]
fn test_f_string_with_whitespace_expression() {
    lexer_token_test(
        r#"f"Whitespace: { }""#,
        vec![
            Token::FormattedStringStart(Box::new("Whitespace: ".to_string())),
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
}

#[test]
fn test_f_string_with_multibyte_char_before_brace() {
    // Regression: `is_escaped` previously byte-sliced `body[i-1..i]`, which
    // panicked when the byte before `{` was a UTF-8 continuation byte.
    lexer_token_test(
        r#"f"📌{x}""#,
        vec![
            Token::FormattedStringStart(Box::new("📌".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("".to_string())),
        ],
    );
    lexer_token_test(
        r#"f"中文{y}尾""#,
        vec![
            Token::FormattedStringStart(Box::new("中文".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new("尾".to_string())),
        ],
    );
}

#[test]
fn test_string_and_identifier_boundaries() {
    run_lexer_tests(vec![
        (r#""hello"world"#, vec![Token::String, Token::Identifier]),
        (r#""value"if"#, vec![Token::String, Token::If]),
    ]);
}

/// The byte range an f-string's tokens cover, from the first to the last.
///
/// Only the tokens carrying text are measured. A layout token is written where
/// the lexer needs a boundary and spans nothing, so counting one would let the
/// range reach a byte no token actually holds — which is the very thing being
/// asserted against.
fn covered_range(source: &str) -> (usize, usize) {
    let spans: Vec<_> = Lexer::new(source)
        .map(|next| next.expect("the source lexes").1)
        .filter(|span| span.end > span.start)
        .collect();
    let start = spans
        .iter()
        .map(|span| span.start)
        .min()
        .expect("the source holds at least one token");
    let end = spans
        .iter()
        .map(|span| span.end)
        .max()
        .expect("the source holds at least one token");
    (start, end)
}

#[test]
fn test_an_f_strings_tokens_span_the_whole_literal() {
    // A caller that maps a token range back onto the file — `miri patch` does —
    // reads a range the tokens do not cover as bytes it may replace. Leaving
    // the `f"` opening or the closing quote outside every span puts such a
    // replacement inside the literal.
    for literal in [
        r#"f"v={a}""#,
        r#"f"{a}""#,
        r#"f"plain""#,
        r#"f"{a}{b}""#,
        r#"f'v={a}'"#,
        r#"f"""#,
    ] {
        assert_eq!(
            covered_range(literal),
            (0, literal.len()),
            "the tokens of {} do not span it",
            literal
        );
    }
}

#[test]
fn test_an_invalid_literal_inside_an_interpolation_is_reported_where_it_is_written() {
    let source = "x = f\"{g(0xFG)}\"";
    let error = Lexer::new(source)
        .find_map(Result::err)
        .expect("0xFG is not a hex literal");
    assert_eq!(error.kind, SyntaxErrorKind::InvalidHexLiteral);
    assert_eq!(&source[error.span.start..error.span.end], "0xFG");
}

#[test]
fn test_every_known_escape_lexes_as_a_string() {
    lexer_token_test(
        r#""\n \t \r \\ \0 \' \" \{ \}" '\n \t \r \\ \0 \' \" \{ \}'"#,
        vec![Token::String, Token::String],
    );
}

#[test]
fn test_an_unknown_escape_is_refused_at_the_escape() {
    for (source, escape) in [
        (r#"x = "a\qb""#, 'q'),
        (r#"x = 'e\u{301}'"#, 'u'),
        (r#"x = "\x41""#, 'x'),
        (r#"x = "\u{}""#, 'u'),
        (r#"x = f"{n} items\d""#, 'd'),
        (r#"x = f"\a{n}""#, 'a'),
    ] {
        let error = Lexer::new(source)
            .find_map(Result::err)
            .unwrap_or_else(|| panic!("{source} lexes without an error"));
        assert_eq!(
            error.kind,
            SyntaxErrorKind::UnknownEscape { escape },
            "{source}"
        );
        assert_eq!(
            &source[error.span.start..error.span.end],
            format!("\\{escape}"),
            "{source}"
        );
    }
}

#[test]
fn test_an_escaped_backslash_before_a_letter_is_not_an_escape_of_the_letter() {
    lexer_token_test(r#""C:\\qdir" f"\\d{n}""#, {
        vec![
            Token::String,
            Token::FormattedStringStart(Box::new(r"\\d".to_string())),
            Token::Identifier,
            Token::FormattedStringEnd(Box::new(String::new())),
        ]
    });
}

#[test]
fn test_a_regex_literal_keeps_its_own_escapes() {
    lexer_token_test(
        r#"re"\d+\s""#,
        vec![Token::Regex(Box::new(super::utils::regex_token(
            r"\d+\s", "",
        )))],
    );
}
