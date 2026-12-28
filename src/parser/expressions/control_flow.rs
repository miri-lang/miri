// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::factory as ast;
use crate::ast::*;
use crate::error::syntax::{Span, SyntaxError};
use crate::lexer::Token;

use super::super::Parser;

/// How a match lays out its arms, which decides where a body written on an
/// arm's own line ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmLayout {
    /// `match x: A: a, B: b`: an arm's body ends at the comma.
    Inline,
    /// One arm per line: an arm's body ends with its line.
    Block,
}

impl<'source> Parser<'source> {
    pub(crate) fn conditional_expression(&mut self) -> Result<Expression, SyntaxError> {
        self.enter_recursion()?;
        let res = self.conditional_expression_inner();
        self.exit_recursion();
        res
    }

    fn conditional_expression_inner(&mut self) -> Result<Expression, SyntaxError> {
        let expression = self.null_coalesce_expression()?;

        // A match, or any expression that ends by closing an indented block,
        // can't take a postfix `if`/`unless`; the following `if` starts a new
        // statement.
        if matches!(expression.node, ExpressionKind::Match(..)) || self.last_consumed_closes_block {
            return Ok(expression);
        }

        if !self.match_lookahead_type(|t| t == &Token::If || t == &Token::Unless) {
            return Ok(expression);
        }

        let if_statement_type = self.conditional_keyword()?;
        let condition = self.conditional_expression()?;

        let else_branch = if self.lookahead_is_else() {
            self.eat_token(&Token::Else)?;
            Some(self.postfix_else_branch()?)
        } else {
            None
        };

        let span = Span::new(
            expression.span.start,
            if let Some(ref e) = else_branch {
                e.span.end
            } else {
                condition.span.end
            },
        );
        Ok(ast::conditional_with_span(
            expression,
            condition,
            else_branch,
            if_statement_type,
            span,
        ))
    }

    /// The `if` or `unless` that opens a conditional, consumed.
    pub(crate) fn conditional_keyword(&mut self) -> Result<IfStatementType, SyntaxError> {
        if self.match_lookahead_type(|t| t == &Token::Unless) {
            self.eat_token(&Token::Unless)?;
            return Ok(IfStatementType::Unless);
        }
        self.eat_token(&Token::If)?;
        Ok(IfStatementType::If)
    }

    /// The alternative after a postfix `else`: an expression on the same
    /// line, or the indented block below it, as a prefix `else` takes.
    fn postfix_else_branch(&mut self) -> Result<Expression, SyntaxError> {
        if !self.lookahead_is_expression_end() {
            return self.conditional_expression();
        }
        self.eat_expression_end()?;
        if self.lookahead_is_indent() {
            return self.block_expression_body();
        }
        Err(self.error_unexpected_lookahead_token("an expression or an indented block"))
    }

    /// Parses an indented block where the last expression is the block's value.
    fn block_expression_body(&mut self) -> Result<Expression, SyntaxError> {
        self.eat_token(&Token::Indent)?;

        let mut statements: Vec<Statement> = Vec::new();

        loop {
            if self.lookahead_is_dedent() {
                break;
            }

            let is_statement_start = matches!(
                &self.lookahead,
                Some((Token::Let, _)) | Some((Token::Var, _)) | Some((Token::Const, _))
            );

            if is_statement_start {
                let stmt = self.statement()?;
                self.try_eat_expression_end()?;
                statements.push(stmt);
            } else {
                let expr = self.expression()?;
                self.try_eat_expression_end()?;

                if self.lookahead_is_dedent() {
                    self.eat_token(&Token::Dedent)?;
                    if statements.is_empty() {
                        return Ok(expr);
                    }
                    let span = expr.span;
                    return Ok(ast::expr_with_span(
                        ExpressionKind::Block(statements, Box::new(expr)),
                        span,
                    ));
                }

                statements.push(ast::expression_statement(expr));
            }
        }

        self.eat_token(&Token::Dedent)?;
        Err(self.error_unexpected_lookahead_token("an expression as the last line of the block"))
    }

    /// Parses a prefix `if`/`unless` expression. Inline form: `if c: v else: v`.
    /// Block form: `if c\n  v\nelse\n  v`.
    pub(crate) fn prefix_if_expression(&mut self) -> Result<Expression, SyntaxError> {
        let if_type = self.conditional_keyword()?;
        let condition = self.expression()?;
        let then_expr = self.if_expression_branch()?;
        self.prefix_if_alternative(if_type, condition, then_expr)
    }

    /// The block form of a prefix `if` whose condition's line has ended and
    /// whose first branch is the indented block now ahead.
    pub(crate) fn block_if_expression(
        &mut self,
        if_type: IfStatementType,
        condition: Expression,
    ) -> Result<Expression, SyntaxError> {
        let then_expr = self.block_expression_body()?;
        self.prefix_if_alternative(if_type, condition, then_expr)
    }

    /// The rest of a prefix `if` once its first branch is read: the optional
    /// `else` branch, and the conditional the two make.
    fn prefix_if_alternative(
        &mut self,
        if_type: IfStatementType,
        condition: Expression,
        then_expr: Expression,
    ) -> Result<Expression, SyntaxError> {
        self.try_eat_expression_end()?;
        let else_expr = self.optional_else_branch()?;

        let span = Span::new(
            condition.span.start,
            if let Some(ref e) = else_expr {
                e.span.end
            } else {
                then_expr.span.end
            },
        );

        Ok(ast::conditional_with_span(
            then_expr, condition, else_expr, if_type, span,
        ))
    }

    fn if_expression_branch(&mut self) -> Result<Expression, SyntaxError> {
        if self.lookahead_is_colon() {
            self.eat_token(&Token::Colon)?;
            return self.expression();
        }
        if self.lookahead_is_expression_end() {
            self.eat_expression_end()?;
            if self.lookahead_is_indent() {
                return self.block_expression_body();
            }
            return Err(self.error_unexpected_lookahead_token("an indented block"));
        }
        Err(self.error_missing_body_opener("':' or newline after if condition"))
    }

    fn optional_else_branch(&mut self) -> Result<Option<Expression>, SyntaxError> {
        if !self.lookahead_is_else() {
            return Ok(None);
        }
        let else_start = self.current_token_span().start;
        self.eat_token(&Token::Else)?;

        if self.lookahead_is_colon() {
            self.eat_token(&Token::Colon)?;
            return Ok(Some(self.expression()?));
        }
        if self.lookahead_is_expression_end() {
            self.eat_expression_end()?;
            if self.lookahead_is_indent() {
                return Ok(Some(self.block_expression_body()?));
            }
            return Ok(None);
        }
        if self.match_lookahead_type(|t| t == &Token::If || t == &Token::Unless) {
            return Ok(Some(self.prefix_if_expression()?));
        }
        Err(self.error_inline_else_without_colon(else_start))
    }

    pub(crate) fn match_expression(&mut self) -> Result<Expression, SyntaxError> {
        let match_span = self.eat_token(&Token::Match)?.1;
        let value = self.expression()?;
        let mut branches: Vec<MatchBranch> = Vec::new();

        if self.lookahead_is_colon() {
            self.eat_token(&Token::Colon)?;
            if self.lookahead.is_some() {
                branches.extend(self.inline_match_branches()?);
            }
        } else if self.lookahead_is_expression_end() {
            self.eat_expression_end()?;
            if self.lookahead_is_indent() {
                self.eat_token(&Token::Indent)?;
                branches.extend(self.block_match_branches()?);
                self.eat_token(&Token::Dedent)?;
            }
        } else {
            return Err(self.error_unexpected_lookahead_token(
                "':' for an inline match or a new line for a block match",
            ));
        }

        if branches.is_empty() {
            return Err(self.error_missing_match_branches(match_span));
        }

        self.reject_duplicate_branches(&branches)?;

        let span = self.span_from(match_span.start);
        Ok(ast::match_expression_with_span(value, branches, span))
    }

    fn reject_duplicate_branches(&self, branches: &[MatchBranch]) -> Result<(), SyntaxError> {
        let mut seen = std::collections::HashSet::new();
        for branch in branches {
            for (index, pattern) in branch.patterns.iter().enumerate() {
                if seen.insert((pattern, &branch.guard)) {
                    continue;
                }
                let span = branch.pattern_span(index).unwrap_or_default();
                return Err(self.error_duplicate_match_pattern(span));
            }
        }
        Ok(())
    }

    fn inline_match_branches(&mut self) -> Result<Vec<MatchBranch>, SyntaxError> {
        let mut branches = vec![self.match_branch(ArmLayout::Inline)?];
        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            branches.push(self.match_branch(ArmLayout::Inline)?);
        }
        Ok(branches)
    }

    fn block_match_branches(&mut self) -> Result<Vec<MatchBranch>, SyntaxError> {
        let mut branches = vec![self.match_branch(ArmLayout::Block)?];

        while self.lookahead.is_some() && !self.lookahead_is_dedent() {
            self.try_eat_expression_end()?;
            if self.lookahead.is_none() || self.lookahead_is_dedent() {
                break;
            }
            if self.lookahead_is_indent() {
                // Trailing INDENT/DEDENT pairs leak through from empty blocks
                // (e.g. comment-only lines). Skip them silently.
                self.eat_token(&Token::Indent)?;
                self.eat_token(&Token::Dedent)?;
                continue;
            }
            branches.push(self.match_branch(ArmLayout::Block)?);
        }

        Ok(branches)
    }

    fn match_branch(&mut self, layout: ArmLayout) -> Result<MatchBranch, SyntaxError> {
        let (patterns, pattern_spans) = self.match_branch_patterns()?;
        let guard = self.match_branch_guard()?;
        let body = self.match_branch_body(layout)?;
        self.try_eat_expression_end()?;

        Ok(MatchBranch {
            patterns,
            pattern_spans,
            guard,
            body: Box::new(body),
            is_mutable: false,
        })
    }

    fn match_branch_patterns(&mut self) -> Result<(Vec<Pattern>, Vec<Span>), SyntaxError> {
        let pattern_span = self.current_token_span();
        let mut patterns = vec![self.pattern()?];
        let mut pattern_spans = vec![pattern_span];

        while self.match_lookahead_type(|t| t == &Token::Pipe) {
            self.eat_token(&Token::Pipe)?;
            let next_span = self.current_token_span();
            patterns.push(self.pattern()?);
            pattern_spans.push(next_span);
        }

        Ok((patterns, pattern_spans))
    }

    fn match_branch_guard(&mut self) -> Result<Option<Box<Expression>>, SyntaxError> {
        if self.match_lookahead_type(|t| t == &Token::If) {
            self.eat_token(&Token::If)?;
            Ok(Some(Box::new(self.expression()?)))
        } else {
            Ok(None)
        }
    }

    fn match_branch_body(&mut self, layout: ArmLayout) -> Result<Statement, SyntaxError> {
        let body_error = self.error_unexpected_lookahead_token(
            "a body after ':' on this line, or an indented block on the lines below",
        );
        match &self.lookahead {
            Some((Token::Colon, _)) => {
                self.eat_token(&Token::Colon)?;
                // A colon introduces the body on the same line, or an indented
                // block on the lines below — the same two spellings `if`,
                // `while` and a function signature accept, handled there by
                // `statement_body`. Reading only the first would leave the
                // match arm as the one construct where a reader has to
                // remember which colon may end a line.
                if self.lookahead_is_expression_end() {
                    return self.indented_match_branch_body(body_error);
                }
                // A body on the arm's line is a statement, so an arm can
                // leave with `None: return 0` exactly as `if c: return 0` can.
                if self.lookahead_is_jump() {
                    return self.statement();
                }
                // An `if` on an arm's own line is the `if` statement the same
                // line under the arm would be: its body may leave or assign,
                // and with an `else` it still gives the arm its value. In an
                // inline match the arm ends at a comma, where a statement
                // cannot, so there it is an `if` value whose branches are
                // values.
                // TODO: a statement cannot end at an inline match's comma, so
                // `match x: Some(v): return v, None: return 0` is refused, and
                // so is an `if` holding a statement in such an arm.
                if self.lookahead_opens_conditional() && layout == ArmLayout::Block {
                    return self.statement();
                }
                let expr = self.expression()?;
                Ok(ast::expression_statement(expr))
            }
            Some((Token::ExpressionStatementEnd, _)) => self.indented_match_branch_body(body_error),
            _ => Err(body_error),
        }
    }

    /// The block that opens on the line after an arm's pattern.
    ///
    /// Reached from both spellings of the arm header, so `pattern:` and a bare
    /// `pattern` produce the same body rather than two shapes a later pass
    /// would have to tell apart.
    fn indented_match_branch_body(
        &mut self,
        body_error: SyntaxError,
    ) -> Result<Statement, SyntaxError> {
        self.eat_expression_end()?;
        if self.lookahead_is_indent() {
            self.block_statement()
        } else {
            Err(body_error)
        }
    }
}
