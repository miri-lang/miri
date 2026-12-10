// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::factory as ast;
use crate::ast::*;
use crate::error::syntax::{Span, SyntaxError};
use crate::lexer::Token;

use super::super::Parser;

impl<'source> Parser<'source> {
    /// An anonymous function. Its span covers the signature, from its first
    /// modifier or `fn` through the result type: a refusal of the function as
    /// a value is about what the signature promises, not the body.
    pub(crate) fn lambda_expression(&mut self) -> Result<Expression, SyntaxError> {
        let start = self.lookahead.as_ref().map_or(0, |(_, span)| span.start);
        let properties = self.function_modifiers(MemberVisibility::Public)?;

        self.eat_token(&Token::Fn)?;

        let generic_types = self.generic_types_expression()?;
        let parameters = self.function_params_expression()?;
        let return_type = self.return_type_expression()?;
        let signature = Span::new(start, self.last_consumed_end);

        let body = match &self.lookahead {
            Some((Token::Colon, _)) => {
                self.eat_token(&Token::Colon)?;
                // A colon takes the body on this line or an indented block on
                // the lines below, the same two spellings every other block
                // header accepts.
                if self.lookahead_is_expression_end() {
                    self.indented_lambda_body()?
                } else {
                    ast::expression_statement(self.expression()?)
                }
            }
            Some((Token::ExpressionStatementEnd, _)) => self.indented_lambda_body()?,
            _ => {
                return Err(self.error_unexpected_lookahead_token(
                    "a body after ':' on this line, or an indented block on the lines below",
                ))
            }
        };

        let mut lambda =
            ast::lambda_expression(generic_types, parameters, return_type, body, properties);
        lambda.span = signature;
        Ok(lambda)
    }

    /// The block that opens on the line after an anonymous function's
    /// signature.
    ///
    /// Reached from both spellings of the signature, so `fn() int:` and a bare
    /// `fn() int` produce the same body, and both are refused when nothing is
    /// indented below them.
    fn indented_lambda_body(&mut self) -> Result<Statement, SyntaxError> {
        let header_end = self.last_consumed_end;
        self.eat_expression_end()?;
        if self.lookahead_is_indent() {
            self.block_statement()
        } else {
            Err(Self::error_missing_body(header_end))
        }
    }
}
