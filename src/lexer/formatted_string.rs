// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::escape::refuse_unknown_escape;
use super::token::{Token, TokenSpan};
use crate::error::foreign_syntax::ForeignForm;
use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};
use crate::lexer::Lexer;
use logos::Lexer as LogosLexer;

/// Lexes an f-string literal, splitting it into string parts and interpolated expressions.
pub fn lex_formatted_string(
    lexer: &mut LogosLexer<Token>,
    pending_tokens_stack: &mut Vec<TokenSpan>,
    quote_character: char,
) -> Result<(), SyntaxError> {
    let body_offsets = locate_body(lexer.slice(), quote_character)
        .ok_or_else(|| error_here(lexer, SyntaxErrorKind::InvalidFormattedString))?;
    let string_body = &lexer.slice()[body_offsets.start..body_offsets.end];
    // Two bytes for the leading `f"` / `f'`.
    let token_offset = lexer.span().start + 2;

    let mut tokens: Vec<TokenSpan> = Vec::new();
    let mut cursor = 0;
    let mut is_first_part = true;

    while cursor < string_body.len() {
        let Some(brace_pos) = find_next_unescaped_brace(string_body, cursor) else {
            break;
        };

        refuse_unknown_escape(&string_body[cursor..brace_pos], token_offset + cursor)?;
        push_literal_part(
            &mut tokens,
            &string_body[cursor..brace_pos],
            Span::new(token_offset + cursor, token_offset + brace_pos),
            &mut is_first_part,
        );

        let expr_start = brace_pos + 1;
        let expr_end = find_matching_close_brace(string_body, expr_start).ok_or_else(|| {
            unclosed_interpolation_error(lexer, token_offset + expr_start, quote_character)
        })?;
        let expression_slice = &string_body[expr_start..expr_end];

        if let Some(backslash_pos) = expression_slice.find('\\') {
            let abs = token_offset + expr_start + backslash_pos;
            return Err(SyntaxError::new(
                SyntaxErrorKind::BackslashInFStringExpression,
                Span::new(abs, abs + 1),
            ));
        }

        match format_spec_colon(expression_slice) {
            Some(colon) => {
                lex_expression_into(
                    &expression_slice[..colon],
                    token_offset + expr_start,
                    &mut tokens,
                )?;
                let spec_start = token_offset + expr_start + colon + 1;
                tokens.push((
                    Token::FormatSpec(Box::new(expression_slice[colon + 1..].to_string())),
                    Span::new(spec_start, token_offset + expr_end),
                ));
            }
            None => lex_expression_into(expression_slice, token_offset + expr_start, &mut tokens)?,
        }

        cursor = expr_end + 1;
    }

    refuse_unknown_escape(&string_body[cursor..], token_offset + cursor)?;
    push_trailing_part(
        &mut tokens,
        &string_body[cursor..],
        Span::new(token_offset + cursor, token_offset + string_body.len()),
        is_first_part,
    );

    cover_the_delimiters(&mut tokens, &lexer.span());

    for (token, span) in tokens.into_iter().rev() {
        pending_tokens_stack.push((token, span));
    }

    Ok(())
}

/// Widen the outermost tokens to the bytes the literal actually occupies.
///
/// The parts are cut out of the body, so between them they span everything
/// between the quotes and nothing outside them. A caller mapping a token range
/// back onto the file — `miri patch` anchors an edit that way — reads bytes no
/// token covers as bytes that belong to whatever comes next, and would splice a
/// replacement between the `f"` and the text it opens. The delimiters belong to
/// the literal, so the first and last tokens carry them.
fn cover_the_delimiters(tokens: &mut [TokenSpan], literal: &std::ops::Range<usize>) {
    if let Some((_, span)) = tokens.first_mut() {
        span.start = literal.start;
    }
    if let Some((_, span)) = tokens.last_mut() {
        span.end = literal.end;
    }
}

struct BodyOffsets {
    start: usize,
    end: usize,
}

/// Locates the body offsets inside the raw `f"..."` / `f'...'` slice, excluding the `f` prefix
/// byte and the surrounding quotes.
fn locate_body(slice: &str, quote_character: char) -> Option<BodyOffsets> {
    let without_prefix = &slice[1..];
    let start = without_prefix.find(quote_character)?;
    let end = without_prefix.rfind(quote_character)?;
    if start == end {
        return None;
    }
    Some(BodyOffsets {
        start: start + 2, // +1 for `f` prefix dropped above, +1 for opening quote.
        end: end + 1,
    })
}

fn find_next_unescaped_brace(body: &str, cursor: usize) -> Option<usize> {
    let mut search_cursor = cursor;
    while let Some(pos) = body[search_cursor..].find('{') {
        let absolute_pos = search_cursor + pos;
        if is_escaped(body, absolute_pos) {
            search_cursor = absolute_pos + 1;
            continue;
        }
        return Some(absolute_pos);
    }
    None
}

fn is_escaped(body: &str, position: usize) -> bool {
    // Byte comparison so a non-ASCII char immediately before the brace does not
    // panic the slice — `&str[a..b]` requires both bounds on UTF-8 boundaries.
    let bytes = body.as_bytes();
    let mut backslash_count = 0;
    let mut i = position;
    while i > 0 && bytes[i - 1] == b'\\' {
        backslash_count += 1;
        i -= 1;
    }
    backslash_count % 2 == 1
}

fn find_matching_close_brace(body: &str, expr_start: usize) -> Option<usize> {
    let mut depth = 1;
    for (i, c) in body[expr_start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(expr_start + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Where the `:` that opens a format spec sits in `interpolation`, if one does.
///
/// It is the last `:` outside brackets and string literals, so a named
/// argument or a lambda inside a call keeps its own. Two shapes keep the colon
/// as part of the expression: an inline `if c: a else: b`, whose last colon
/// follows `else`, and anything followed by whitespace, which no spec holds.
fn format_spec_colon(interpolation: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut last = None;
    for (at, c) in interpolation.char_indices() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, ':') if depth == 0 => last = Some(at),
            (None, _) => {}
        }
    }
    let colon = last?;
    let before = interpolation[..colon].trim_end();
    let spec = &interpolation[colon + 1..];
    let after_else = before
        .strip_suffix("else")
        .is_some_and(|rest| rest.is_empty() || rest.ends_with(char::is_whitespace));
    let expression_missing = before.is_empty();
    if after_else || expression_missing || spec.chars().any(char::is_whitespace) {
        return None;
    }
    Some(colon)
}

fn push_literal_part(
    tokens: &mut Vec<TokenSpan>,
    literal: &str,
    span: Span,
    is_first_part: &mut bool,
) {
    let token = if *is_first_part {
        Token::FormattedStringStart(Box::new(literal.to_string()))
    } else {
        Token::FormattedStringMiddle(Box::new(literal.to_string()))
    };
    tokens.push((token, span));
    *is_first_part = false;
}

fn push_trailing_part(tokens: &mut Vec<TokenSpan>, literal: &str, span: Span, is_first_part: bool) {
    if is_first_part {
        tokens.push((
            Token::FormattedStringStart(Box::new(literal.to_string())),
            span,
        ));
        // Empty End token marks the boundary so the parser knows the f-string closed.
        tokens.push((
            Token::FormattedStringEnd(Box::default()),
            Span::new(span.end, span.end),
        ));
    } else {
        tokens.push((
            Token::FormattedStringEnd(Box::new(literal.to_string())),
            span,
        ));
    }
}

fn lex_expression_into(
    expression: &str,
    absolute_start: usize,
    tokens: &mut Vec<TokenSpan>,
) -> Result<(), SyntaxError> {
    for token_result in Lexer::new(expression) {
        // The expression is lexed on its own, so an error's span is relative to
        // it until it is moved back onto the file.
        let (token, span) = token_result.map_err(|mut error| {
            error.span = Span::new(
                absolute_start + error.span.start,
                absolute_start + error.span.end,
            );
            error
        })?;
        tokens.push((
            token,
            Span::new(absolute_start + span.start, absolute_start + span.end),
        ));
    }
    Ok(())
}

/// The error for an interpolation the f-string ended inside of.
///
/// When the braces close further along the line, the f-string ended at a quote
/// between them: a literal written with the quote that opened it. That form is
/// named, with the swap that repairs it when the swap is unambiguous.
fn unclosed_interpolation_error(
    lexer: &LogosLexer<Token>,
    expr_start: usize,
    quote: char,
) -> SyntaxError {
    let error = error_here(lexer, SyntaxErrorKind::InvalidFormattedStringExpression);
    match interpolation_end_on_line(lexer.source(), expr_start) {
        Some(expr_end) => error.with_foreign_form(ForeignForm::NestedInterpolationQuote {
            start: expr_start,
            end: expr_end,
            quote,
        }),
        None => error,
    }
}

/// Where the braces opened just before `expr_start` close, reading the raw
/// line past any quote, or `None` when they do not close on this line.
fn interpolation_end_on_line(source: &str, expr_start: usize) -> Option<usize> {
    let mut depth = 1;
    for (offset, c) in source.get(expr_start..)?.char_indices() {
        match c {
            '\n' => return None,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(expr_start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn error_here(lexer: &LogosLexer<Token>, kind: SyntaxErrorKind) -> SyntaxError {
    SyntaxError::new(kind, Span::new(lexer.span().start, lexer.span().end))
}
