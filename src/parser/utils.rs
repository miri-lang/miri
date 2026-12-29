// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::*;
use crate::error::foreign_syntax::ForeignForm;
use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};
use crate::lexer::{token_to_string, Token, TokenSpan};

use super::Parser;

impl<'source> Parser<'source> {
    pub(crate) fn current_token_span(&self) -> Span {
        self.lookahead.as_ref().map_or(
            Span::new(self.source.len(), self.source.len()),
            |(_, span)| *span,
        )
    }

    pub(crate) fn eat(
        &mut self,
        expected: impl Fn(&Token) -> bool,
        expected_str: impl FnOnce() -> String,
    ) -> Result<TokenSpan, SyntaxError> {
        let token = &self.lookahead;

        match token {
            Some((ref t, ref span)) if expected(t) => {
                let result = (t.clone(), *span);
                // Layout tokens — indent, dedent, end of statement — are
                // zero-width and sit at the start of the line that follows the
                // construct they close. Letting one extend the reach would push
                // a statement's recorded range onto the next line.
                if span.end > span.start {
                    self.last_consumed_end = self.last_consumed_end.max(span.end);
                }
                self.last_consumed_closes_block = matches!(t, Token::Dedent);
                self.lookahead = self.lexer.next().transpose()?;
                Ok(result)
            }
            Some((found, span)) => Err(SyntaxError::new(
                SyntaxErrorKind::UnexpectedToken {
                    expected: expected_str(),
                    found: token_to_string(found).into_owned(),
                },
                *span,
            )),
            None => {
                if expected(&Token::ExpressionStatementEnd) {
                    // Special case for end of expression
                    self.lookahead = None;
                    return Ok((Token::ExpressionStatementEnd, Span::new(0, 0)));
                }

                Err(self.error_eof())
            }
        }
    }

    pub(crate) fn eat_token(&mut self, expected: &Token) -> Result<TokenSpan, SyntaxError> {
        let expected_clone = expected.clone();
        self.eat(
            |t| t == expected,
            move || token_to_string(&expected_clone).into_owned(),
        )
    }

    pub(crate) fn eat_binary_op(
        &mut self,
        match_token: fn(&Token) -> bool,
    ) -> Result<TokenSpan, SyntaxError> {
        self.eat(match_token, || "binary operator".to_string())
    }

    pub(crate) fn match_lookahead_type(&self, match_token: fn(&Token) -> bool) -> bool {
        if let Some((token, _)) = &self.lookahead {
            match_token(token)
        } else {
            false
        }
    }

    /// Whether the lookahead is an operator, matched by `is_operator`, that
    /// continues the operand just parsed.
    ///
    /// An operand that ended by closing an indented block (a block `match`, a
    /// multi-line `if`/`else`, a lambda with a block body) ended at that
    /// block's dedent, so an operator opening the next line begins a statement
    /// of its own: `-1` below a block match is a value, not `match … - 1`.
    pub(crate) fn lookahead_continues_operand(&self, is_operator: fn(&Token) -> bool) -> bool {
        !self.last_consumed_closes_block && self.match_lookahead_type(is_operator)
    }

    pub(crate) fn lookahead_is_assignment_op(&self) -> bool {
        self.match_lookahead_type(is_assignment_op)
    }

    pub(crate) fn lookahead_is_literal(&self) -> bool {
        self.match_lookahead_type(is_literal)
    }

    pub(crate) fn lookahead_is_colon(&self) -> bool {
        self.match_lookahead_type(is_colon)
    }

    pub(crate) fn lookahead_is_comma(&self) -> bool {
        self.match_lookahead_type(is_comma)
    }

    pub(crate) fn lookahead_is_expression_end(&self) -> bool {
        self.match_lookahead_type(is_expression_end)
    }

    pub(crate) fn lookahead_is_else(&self) -> bool {
        self.match_lookahead_type(is_else)
    }

    /// True at `return`, `break` or `continue`: a statement that leaves.
    pub(crate) fn lookahead_is_jump(&self) -> bool {
        self.match_lookahead_type(|t| matches!(t, Token::Return | Token::Break | Token::Continue))
    }

    /// True at `if` or `unless`: the start of a conditional.
    pub(crate) fn lookahead_opens_conditional(&self) -> bool {
        self.match_lookahead_type(|t| matches!(t, Token::If | Token::Unless))
    }

    pub(crate) fn lookahead_is_indent(&self) -> bool {
        self.match_lookahead_type(is_indent)
    }

    pub(crate) fn lookahead_is_dedent(&self) -> bool {
        self.match_lookahead_type(is_dedent)
    }

    // TODO: a token that has text is named here by its kind ("identifier",
    // "int", and "none" for the `None` keyword), so a parser message does not
    // show the text the author wrote. Quote that text instead, as
    // `error_inline_else_without_colon` already does, and keep the names only
    // for tokens with no text (end of file, new line, indent).
    pub(crate) fn lookahead_as_string(&self) -> String {
        self.lookahead.as_ref().map_or_else(
            || "end of file".to_string(),
            |(t, _)| token_to_string(t).into_owned(),
        )
    }

    pub(crate) fn lookahead_is_guard(&self) -> bool {
        self.match_lookahead_type(is_guard)
    }

    pub(crate) fn lookahead_is_in(&self) -> bool {
        self.match_lookahead_type(is_in)
    }

    pub(crate) fn lookahead_is_rparen(&self) -> bool {
        self.match_lookahead_type(is_rparen)
    }

    pub(crate) fn lookahead_is_lparen(&self) -> bool {
        self.match_lookahead_type(is_lparen)
    }

    pub(crate) fn lookahead_is_less_than(&self) -> bool {
        self.match_lookahead_type(is_less_than)
    }

    pub(crate) fn lookahead_is_member_expression_boundary(&self) -> bool {
        self.match_lookahead_type(is_member_expression_boundary)
    }

    pub(crate) fn lookahead_is_inheritance_modifier(&self) -> bool {
        self.match_lookahead_type(is_inheritance_modifier)
    }

    pub(crate) fn lookahead_is_function_modifier(&self) -> bool {
        self.match_lookahead_type(is_function_modifier)
    }

    pub(crate) fn eat_additive_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_additive_op)?;
        match token.0 {
            Token::Plus => Ok(BinaryOp::Add),
            Token::Minus => Ok(BinaryOp::Sub),
            Token::Pipe => Ok(BinaryOp::BitwiseOr),
            Token::Ampersand => Ok(BinaryOp::BitwiseAnd),
            Token::Caret => Ok(BinaryOp::BitwiseXor),
            _ => Err(self.error_unexpected_operator(token, "+, -, |, &, ^")),
        }
    }

    pub(crate) fn eat_relational_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_relational_op)?;
        match token.0 {
            Token::LessThan => Ok(BinaryOp::LessThan),
            Token::LessThanEqual => Ok(BinaryOp::LessThanEqual),
            Token::GreaterThanEqual => Ok(BinaryOp::GreaterThanEqual),
            Token::GreaterThan => Ok(BinaryOp::GreaterThan),
            Token::In => Ok(BinaryOp::In),
            _ => Err(self.error_unexpected_operator(token, "<, <=, >, >=, in")),
        }
    }

    pub(crate) fn eat_equality_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_equality_op)?;
        match token.0 {
            Token::Equal => Ok(BinaryOp::Equal),
            Token::NotEqual => Ok(BinaryOp::NotEqual),
            _ => Err(self.error_unexpected_operator(token, "=, !=")),
        }
    }

    pub(crate) fn eat_logical_and_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_logical_and_op)?;
        match token.0 {
            Token::And => Ok(BinaryOp::And),
            _ => Err(self.error_unexpected_operator(token, "and")),
        }
    }

    pub(crate) fn eat_logical_or_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_logical_or_op)?;
        match token.0 {
            Token::Or => Ok(BinaryOp::Or),
            _ => Err(self.error_unexpected_operator(token, "or")),
        }
    }

    pub(crate) fn eat_null_coalesce_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_null_coalesce_op)?;
        match token.0 {
            Token::QuestionQuestion => Ok(BinaryOp::NullCoalesce),
            _ => Err(self.error_unexpected_operator(token, "??")),
        }
    }

    pub(crate) fn eat_multiplicative_op(&mut self) -> Result<BinaryOp, SyntaxError> {
        let token = self.eat_binary_op(is_multiplicative_op)?;
        match token.0 {
            Token::Star => Ok(BinaryOp::Mul),
            Token::Slash => Ok(BinaryOp::Div),
            Token::Percent => Ok(BinaryOp::Mod),
            _ => Err(self.error_unexpected_operator(token, "*, /, %")),
        }
    }

    pub(crate) fn eat_expression_end(&mut self) -> Result<TokenSpan, SyntaxError> {
        self.eat_token(&Token::ExpressionStatementEnd)
    }

    pub(crate) fn try_eat_expression_end(&mut self) -> Result<(), SyntaxError> {
        if self.lookahead_is_expression_end() {
            self.eat_expression_end()?;
        }
        Ok(())
    }

    pub(crate) fn eat_statement_end(&mut self) -> Result<(), SyntaxError> {
        // A statement must be followed by a token that can validly end it.
        // This includes a newline, the end of the file, the end of a block (Dedent),
        // or a keyword that starts a new clause (like `else`).
        match &self.lookahead {
            // Valid terminators that we consume.
            Some((Token::ExpressionStatementEnd, _)) => {
                self.eat_expression_end()?;
            }
            // Valid terminators that we DON'T consume, as they belong to other parsers.
            None
            | Some((Token::Dedent, _))
            | Some((Token::Else, _))
            | Some((Token::While, _))
            | Some((Token::Until, _)) => {
                // Do nothing, the token is a valid boundary.
            }
            // A statement whose last part is an indented block ended at that
            // block's dedent; whatever follows starts the next statement.
            _ if self.last_consumed_closes_block => {}
            // Check for foreign forms at this point, when lookahead is still unconsumed
            // Anything else is an error.
            _ => {
                return Err(self.error_statement_end());
            }
        }
        Ok(())
    }

    pub(crate) fn error_unexpected_operator(
        &self,
        token: TokenSpan,
        expected: &str,
    ) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::UnexpectedToken {
                expected: expected.to_string(),
                found: self.lookahead_as_string(),
            },
            Span::new(token.1.start, token.1.end),
        )
    }

    pub(crate) fn error_unexpected_token(&self, expected: &str, found: &str) -> SyntaxError {
        self.error_unexpected_token_with_span(expected, found, self.current_token_span())
    }

    pub(crate) fn error_invalid_inheritance_identifier(&self) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::InvalidInheritanceIdentifier,
            self.current_token_span(),
        )
    }

    pub(crate) fn error_unexpected_token_with_span(
        &self,
        expected: &str,
        found: &str,
        span: Span,
    ) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::UnexpectedToken {
                expected: expected.to_string(),
                found: found.to_string(),
            },
            span,
        )
    }

    pub(crate) fn error_unexpected_lookahead_token(&self, expected: &str) -> SyntaxError {
        self.error_unexpected_token(expected, &self.lookahead_as_string())
    }

    /// Reports a line indented under a line that opens no block.
    ///
    /// The `Indent` token sits at the start of the line, before its
    /// whitespace; the fault is pointed at the first token written on the
    /// line, where the reader sees the indentation that is wrong.
    pub(crate) fn error_over_indented_line(&mut self) -> SyntaxError {
        let indent_span = self.current_token_span();
        if let Err(error) = self.eat_token(&Token::Indent) {
            return error;
        }
        let span = match self.lookahead {
            Some(_) => self.current_token_span(),
            None => indent_span,
        };
        SyntaxError::new(SyntaxErrorKind::IndentationMismatch, span)
    }

    /// Reports a statement that runs on past where it may end.
    ///
    /// `elif` and `impl` lex as ordinary identifiers, so a line opening with
    /// either has already been consumed as an expression by the time the
    /// statement fails to end. The word the line opens with is what still names
    /// the construct, and blaming it reads better than blaming the token that
    /// happened to follow it.
    fn error_statement_end(&self) -> SyntaxError {
        let error = self.error_unexpected_lookahead_token("an end of statement");
        // The span stays on the token that could not follow the statement, which
        // is the token the caret belongs under. The recognised construct only
        // adds the help; moving the caret onto the opening word would report a
        // position the parser did not fail at.
        match self.line_leading_foreign_form() {
            Some(form) => error.with_foreign_form(form),
            None => error,
        }
    }

    /// The foreign construct the line under the cursor opens with, if any.
    ///
    /// This reads the source rather than a token because the word it looks for
    /// has already been consumed: both constructs lex as ordinary identifiers
    /// and parse as an expression before the statement fails to end. Nothing in
    /// the grammar depends on the answer — it only decides which help is shown.
    fn line_leading_foreign_form(&self) -> Option<ForeignForm> {
        let offending = self.current_token_span().start;
        let text_before = self.source.get(..offending)?;
        let line_start = text_before.rfind('\n').map_or(0, |newline| newline + 1);
        let line = text_before.get(line_start..)?;

        let word = line.split_whitespace().next()?;

        match word {
            "elif" => Some(ForeignForm::Elif),
            "impl" => Some(ForeignForm::ImplBlock),
            _ => None,
        }
    }

    /// The error for a body that should open here, naming `then` when the
    /// author closed the condition with it.
    pub(crate) fn error_missing_body_opener(&self, expected: &str) -> SyntaxError {
        let error = self.error_unexpected_lookahead_token(expected);
        let span = self.current_token_span();
        if self.source.get(span.start..span.end) == Some("then") {
            error.with_foreign_form(ForeignForm::ThenKeyword {
                then_start: span.start,
            })
        } else {
            error
        }
    }

    /// Reports a header that opens a block and holds nothing, at the end of
    /// the header's line.
    pub(crate) fn error_missing_body(header_end: usize) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::MissingBody,
            Span::new(header_end, header_end),
        )
    }

    /// Reports an inline `else` whose body follows it with no `:` between them.
    ///
    /// The token found is quoted as written rather than named by its kind: the
    /// kind of `None` prints as "none" and the kind of `2` as "int", and neither
    /// is the text the author has to look for on the line.
    pub(crate) fn error_inline_else_without_colon(&self, else_start: usize) -> SyntaxError {
        let span = self.current_token_span();
        let found = match self.source.get(span.start..span.end) {
            Some(written) if !written.is_empty() => format!("`{written}`"),
            _ => self.lookahead_as_string(),
        };
        self.error_unexpected_token("`:` after an inline `else`", &found)
            .with_foreign_form(ForeignForm::InlineElseWithoutColon { else_start })
    }

    /// True when the token after an `else` starts its body on the same line
    /// without the `:` that opens it, as in `if c: a else b`.
    ///
    /// A new line, a chained `if` or `unless`, and a brace are other shapes,
    /// each with its own diagnosis, so none of them counts here.
    pub(crate) fn lookahead_is_else_body_without_colon(&self) -> bool {
        self.lookahead.is_some()
            && !self.lookahead_is_colon()
            && !self.lookahead_is_expression_end()
            && !self
                .match_lookahead_type(|t| matches!(t, Token::If | Token::Unless | Token::LBrace))
    }

    pub(crate) fn error_missing_match_branches(&self, span: crate::error::Span) -> SyntaxError {
        SyntaxError::new(SyntaxErrorKind::MissingMatchBranches, span)
    }

    pub(crate) fn error_duplicate_match_pattern(&self, span: crate::error::Span) -> SyntaxError {
        SyntaxError::new(SyntaxErrorKind::DuplicateMatchPattern, span)
    }

    pub(crate) fn error_eof(&self) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::UnexpectedEOF,
            Span::new(self.source.len(), self.source.len()),
        )
    }

    pub(crate) fn error_invalid_left_hand_side_expression(&self) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::InvalidLeftHandSideExpression,
            self.current_token_span(),
        )
    }

    pub(crate) fn error_invalid_type_declaration(&self, expected: &str) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::InvalidTypeDeclaration {
                expected: expected.to_string(),
            },
            self.current_token_span(),
        )
    }

    pub(crate) fn error_missing_struct_member_type(&self, span: crate::error::Span) -> SyntaxError {
        SyntaxError::new(SyntaxErrorKind::MissingStructMemberType, span)
    }

    pub(crate) fn error_missing_members(
        &self,
        kind: SyntaxErrorKind,
        span: crate::error::Span,
    ) -> SyntaxError {
        SyntaxError::new(kind, span)
    }

    pub(crate) fn error_missing_type_expression(&self) -> SyntaxError {
        SyntaxError::new(
            SyntaxErrorKind::MissingTypeExpression,
            self.current_token_span(),
        )
    }
}

pub(crate) fn is_additive_op(token: &Token) -> bool {
    matches!(
        token,
        Token::Plus | Token::Minus | Token::Pipe | Token::Ampersand | Token::Caret
    )
}

pub(crate) fn is_relational_op(token: &Token) -> bool {
    matches!(
        token,
        Token::LessThan
            | Token::LessThanEqual
            | Token::GreaterThanEqual
            | Token::GreaterThan
            | Token::In
    )
}

pub(crate) fn is_equality_op(token: &Token) -> bool {
    matches!(token, Token::Equal | Token::NotEqual)
}

pub(crate) fn is_logical_and_op(token: &Token) -> bool {
    matches!(token, Token::And)
}

pub(crate) fn is_logical_or_op(token: &Token) -> bool {
    matches!(token, Token::Or)
}

pub(crate) fn is_multiplicative_op(token: &Token) -> bool {
    matches!(token, Token::Star | Token::Slash | Token::Percent)
}

pub(crate) fn is_assignment_op(token: &Token) -> bool {
    matches!(
        token,
        Token::Assign
            | Token::AssignAdd
            | Token::AssignSub
            | Token::AssignMul
            | Token::AssignDiv
            | Token::AssignMod
            | Token::AssignBitwiseAnd
            | Token::AssignBitwiseOr
            | Token::AssignBitwiseXor
    )
}

pub(crate) fn is_literal(token: &Token) -> bool {
    matches!(
        token,
        Token::Int
            | Token::BinaryNumber
            | Token::HexNumber
            | Token::OctalNumber
            | Token::Float
            | Token::True
            | Token::False
            | Token::String
            | Token::Regex(_)
            | Token::None
    )
}

pub(crate) fn is_colon(token: &Token) -> bool {
    matches!(token, Token::Colon)
}

pub(crate) fn is_comma(token: &Token) -> bool {
    matches!(token, Token::Comma)
}

pub(crate) fn is_expression_end(token: &Token) -> bool {
    matches!(token, Token::ExpressionStatementEnd)
}

pub(crate) fn is_else(token: &Token) -> bool {
    matches!(token, Token::Else)
}

pub(crate) fn is_indent(token: &Token) -> bool {
    matches!(token, Token::Indent)
}

pub(crate) fn is_dedent(token: &Token) -> bool {
    matches!(token, Token::Dedent)
}

pub(crate) fn is_guard(token: &Token) -> bool {
    matches!(
        token,
        Token::GreaterThan
            | Token::GreaterThanEqual
            | Token::LessThan
            | Token::LessThanEqual
            | Token::In
            | Token::Not
            | Token::NotEqual
    )
}

pub(crate) fn is_in(token: &Token) -> bool {
    matches!(token, Token::In)
}

pub(crate) fn is_rparen(token: &Token) -> bool {
    matches!(token, Token::RParen)
}

pub(crate) fn is_lparen(token: &Token) -> bool {
    matches!(token, Token::LParen)
}

pub(crate) fn is_less_than(token: &Token) -> bool {
    matches!(token, Token::LessThan)
}

pub(crate) fn is_member_expression_boundary(token: &Token) -> bool {
    matches!(
        token,
        Token::LBracket | Token::Dot | Token::LParen | Token::LessThan | Token::Float | Token::As
    )
}

pub(crate) fn is_inheritance_modifier(token: &Token) -> bool {
    matches!(token, Token::Extends | Token::Includes | Token::Implements)
}

pub(crate) fn is_function_modifier(token: &Token) -> bool {
    matches!(token, Token::Async | Token::Gpu | Token::Parallel)
}

pub(crate) fn is_null_coalesce_op(token: &Token) -> bool {
    matches!(token, Token::QuestionQuestion)
}
