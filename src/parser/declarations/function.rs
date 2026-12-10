// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::common::RuntimeKind;
use crate::ast::factory as ast;
use crate::ast::*;
use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};
use crate::lexer::Token;

use super::super::statements::Body;
use super::super::utils::is_guard;
use super::super::Parser;
use super::class::BodyMode;

impl<'source> Parser<'source> {
    /// Parses function modifier tokens (`async`, `parallel`, `gpu`, `static`) and validates
    /// that the resulting combination is legal.
    pub(crate) fn function_modifiers(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<FunctionProperties, SyntaxError> {
        let mut properties = FunctionProperties {
            is_async: false,
            is_parallel: false,
            is_gpu: false,
            is_static: false,
            visibility,
        };

        // Check for contextual `static` keyword (only valid in class context)
        if self.is_contextual_static_keyword() {
            self.eat_token(&Token::Identifier)?;
            properties.is_static = true;
        }

        while self.lookahead_is_function_modifier() {
            match &self.lookahead {
                Some((Token::Async, _)) => {
                    self.eat_token(&Token::Async)?;
                    properties.is_async = true;
                }
                Some((Token::Parallel, _)) => {
                    self.eat_token(&Token::Parallel)?;
                    properties.is_parallel = true;
                }
                Some((Token::Gpu, _)) => {
                    self.eat_token(&Token::Gpu)?;
                    properties.is_gpu = true;
                }
                _ => {
                    return Err(self.error_unexpected_lookahead_token(
                        "function modifier (async, parallel, gpu or static)",
                    ));
                }
            }
        }

        if properties.is_async && properties.is_gpu {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "async gpu".to_string(),
                    reason: "GPU kernels are inherently asynchronous.".to_string(),
                },
                self.current_token_span(),
            ));
        }
        if properties.is_async && properties.is_parallel {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "async parallel".to_string(),
                    reason: "Parallel functions represent a different execution model and cannot be async.".to_string(),
                },
                self.current_token_span(),
            ));
        }
        if properties.is_static && properties.is_async {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "static async".to_string(),
                    reason: "Static methods cannot be async.".to_string(),
                },
                self.current_token_span(),
            ));
        }
        if properties.is_static && properties.is_gpu {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "static gpu".to_string(),
                    reason: "Static methods cannot be GPU kernels.".to_string(),
                },
                self.current_token_span(),
            ));
        }

        Ok(properties)
    }

    pub(crate) fn function_declaration(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        self.function_declaration_with_mode(visibility, BodyMode::Required)
    }

    pub(crate) fn runtime_function_declaration(&mut self) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Runtime)?;

        let runtime_kind = if self.match_lookahead_type(|t| matches!(t, Token::String)) {
            let token = self.eat_token(&Token::String)?;
            let raw = &self.source[token.1.start..token.1.end];
            // The lexer guarantees both quotes; guard the slice so a malformed
            // token surfaces as a syntax error instead of a panic.
            let Some(name) = raw.get(1..raw.len().saturating_sub(1)) else {
                return Err(SyntaxError::new(
                    SyntaxErrorKind::InvalidStringLiteral,
                    token.1,
                ));
            };
            RuntimeKind::from_name(name).ok_or_else(|| {
                SyntaxError::new(
                    SyntaxErrorKind::UnknownRuntime {
                        name: name.to_string(),
                    },
                    token.1,
                )
            })?
        } else {
            RuntimeKind::Core
        };

        self.eat_token(&Token::Fn)?;

        let name = self.simple_identifier()?;
        let generic_types = self.generic_types_expression()?;
        let parameters = self.function_params_expression()?;
        let return_type = self.return_type_expression()?;

        self.eat_statement_end()?;

        Ok(ast::runtime_function_declaration(
            runtime_kind,
            &name,
            generic_types,
            parameters,
            return_type,
        ))
    }

    pub(crate) fn intrinsic_function_declaration(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Intrinsic)?;
        self.eat_token(&Token::Fn)?;

        let name = self.simple_identifier()?;
        let generic_types = self.generic_types_expression()?;
        let parameters = self.function_params_expression()?;
        let return_type = self.return_type_expression()?;

        self.eat_statement_end()?;

        Ok(ast::intrinsic_function_declaration(
            &name,
            generic_types,
            parameters,
            return_type,
            visibility,
        ))
    }

    /// Parses a function declaration. `mode` controls whether an empty body
    /// is treated as an abstract declaration (allowed in traits and abstract
    /// classes) or rejected.
    pub(crate) fn function_declaration_with_mode(
        &mut self,
        visibility: MemberVisibility,
        mode: BodyMode,
    ) -> Result<Statement, SyntaxError> {
        let properties = self.function_modifiers(visibility)?;
        self.function_declaration_after_modifiers(mode, properties)
    }

    /// Parses everything past the function modifiers: the `fn` keyword, the
    /// name (or anonymous lambda), generics, parameter list, return type and
    /// body. Callers that have already consumed one or more modifiers (e.g.
    /// the `gpu forall` vs `gpu fn` disambiguator) feed the partially-built
    /// [`FunctionProperties`] through this entry point.
    pub(crate) fn function_declaration_after_modifiers(
        &mut self,
        mode: BodyMode,
        properties: FunctionProperties,
    ) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Fn)?;

        let (name, name_span) = self.function_name()?;
        let generic_types = self.generic_types_expression()?;
        let parameters = self.function_params_expression()?;
        let return_type = self.return_type_expression()?;

        if name.is_empty() {
            return self.finish_lambda(generic_types, parameters, return_type, properties);
        }

        // A function is the one header whose body may be left out: a trait's
        // or abstract class's method declares only its signature, and a
        // function with nothing to do is written as one.
        let body = match self.optional_statement_body()? {
            Body::Written(body) => body,
            Body::Missing { .. } => ast::empty_statement(),
        };
        if matches!(mode, BodyMode::Optional) && matches!(body.node, StatementKind::Empty) {
            return Ok(Self::with_name_span(
                ast::abstract_function_declaration(
                    &name,
                    generic_types,
                    parameters,
                    return_type,
                    properties,
                ),
                name_span,
            ));
        }
        Ok(Self::with_name_span(
            ast::function_declaration(
                &name,
                generic_types,
                parameters,
                return_type,
                body,
                properties,
            ),
            name_span,
        ))
    }

    /// Parse the declared name, returning it with its source range. An
    /// anonymous function (a lambda, which starts at `<` or `(`) yields an
    /// empty name and an empty span.
    fn function_name(&mut self) -> Result<(String, Span), SyntaxError> {
        match &self.lookahead {
            Some((Token::Identifier, _)) => {
                let token = self.eat_token(&Token::Identifier)?;
                Ok((self.source[token.1.start..token.1.end].to_string(), token.1))
            }
            Some((Token::LessThan, _)) | Some((Token::LParen, _)) => {
                Ok((String::new(), Span::new(0, 0)))
            }
            _ => Err(self.error_unexpected_lookahead_token("a function name, '(' or '<'")),
        }
    }

    /// Record the declared name's source range on a freshly built function
    /// declaration. The AST factory has no access to source text, so the span
    /// is attached here, where the name token was read.
    fn with_name_span(mut declaration: Statement, name_span: Span) -> Statement {
        if let StatementKind::FunctionDeclaration(data) = &mut declaration.node {
            data.name_span = name_span;
        }
        declaration
    }

    fn finish_lambda(
        &mut self,
        generic_types: Option<Vec<Expression>>,
        parameters: Vec<Parameter>,
        return_type: Option<Box<Expression>>,
        properties: FunctionProperties,
    ) -> Result<Statement, SyntaxError> {
        let body = if self.lookahead_is_colon() {
            self.eat_token(&Token::Colon)?;
            let expr = self.expression()?;
            ast::expression_statement(expr)
        } else {
            self.statement_body()?
        };

        Ok(ast::expression_statement(ast::lambda_expression(
            generic_types,
            parameters,
            return_type,
            body,
            properties,
        )))
    }

    pub(crate) fn parameter_list(&mut self) -> Result<Vec<Parameter>, SyntaxError> {
        let mut parameters = vec![self.parameter()?];

        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            if self.lookahead_is_rparen() {
                break;
            }
            let parameter = self.parameter()?;
            refuse_repeated_parameter(&parameters, &parameter)?;
            parameters.push(parameter);
        }

        Ok(parameters)
    }

    pub(crate) fn parameter(&mut self) -> Result<Parameter, SyntaxError> {
        // `out` is a contextual keyword reserved only in parameter position: it
        // is the `name out Type` out-parameter marker, so it cannot also name a
        // parameter. Elsewhere `out` parses as an ordinary identifier.
        if self.match_lookahead_type(|t| matches!(t, Token::Out)) {
            return Err(self.error_unexpected_token("identifier", "out"));
        }
        let name_span = self
            .lookahead
            .as_ref()
            .map(|(_, span)| *span)
            .unwrap_or_default();
        let name = self.simple_identifier()?;

        let is_out = if self.match_lookahead_type(|t| matches!(t, Token::Out)) {
            self.eat_token(&Token::Out)?;
            true
        } else {
            false
        };

        let residency = if self.match_lookahead_type(|t| matches!(t, Token::Gpu)) {
            self.eat_token(&Token::Gpu)?;
            Some(crate::ast::statement::BindingResidency::Gpu)
        } else if self.is_contextual_host_keyword() {
            // "host" is a contextual residency keyword (only in parameter position).
            // Consume it as an annotation. Non-annotation uses of "host" (as a variable/type name)
            // are handled by NOT matching this condition (they'll be parsed as regular identifiers/types).
            self.eat_token(&Token::Identifier)?;
            Some(crate::ast::statement::BindingResidency::Host)
        } else {
            None
        };

        let typ = match self.type_expression()? {
            Some(typ) => Box::new(typ),
            None if name == "self" => {
                // `fn drop(self)` — bare self synthesizes the enclosing `Self` type.
                Box::new(ast::type_expr_non_null(ast::make_type(
                    crate::ast::types::TypeKind::Custom("Self".to_string(), None),
                )))
            }
            None => return Err(self.error_missing_type_expression()),
        };

        let guard = if self.lookahead.is_some() && self.lookahead_is_guard() {
            opt_expr(self.guard_expression()?)
        } else {
            None
        };

        let default_value = if self.match_lookahead_type(|t| t == &Token::Assign) {
            self.eat_token(&Token::Assign)?;
            Some(Box::new(self.expression()?))
        } else {
            None
        };

        Ok(Parameter {
            name,
            name_span,
            typ,
            guard,
            default_value,
            is_out,
            residency,
        })
    }

    pub(crate) fn guard_expression(&mut self) -> Result<Expression, SyntaxError> {
        let mut guard_op = match &self.lookahead {
            Some((Token::GreaterThan, _)) => GuardOp::GreaterThan,
            Some((Token::GreaterThanEqual, _)) => GuardOp::GreaterThanEqual,
            Some((Token::LessThan, _)) => GuardOp::LessThan,
            Some((Token::LessThanEqual, _)) => GuardOp::LessThanEqual,
            Some((Token::In, _)) => GuardOp::In,
            Some((Token::Not, _)) => GuardOp::Not,
            _ => return Err(self.error_unexpected_lookahead_token("guard operator")),
        };

        self.eat(is_guard, || "guard operator".to_string())?;
        if self.lookahead.is_some() && self.lookahead_is_in() {
            self.eat_token(&Token::In)?;
            guard_op = GuardOp::NotIn;
        }

        let expression = self.expression()?;
        Ok(ast::guard(guard_op, expression))
    }

    /// Checks if the lookahead is the contextual keyword "host" in parameter-annotation position.
    /// "host" is only treated as a residency keyword here; elsewhere it's a regular identifier.
    fn is_contextual_host_keyword(&self) -> bool {
        if let Some((Token::Identifier, span)) = &self.lookahead {
            &self.source[span.start..span.end] == "host"
        } else {
            false
        }
    }

    /// Checks if the lookahead is the contextual keyword "static" in function-declaration position.
    /// "static" is only treated as a method modifier here; elsewhere it's a regular identifier.
    fn is_contextual_static_keyword(&self) -> bool {
        if let Some((Token::Identifier, span)) = &self.lookahead {
            &self.source[span.start..span.end] == "static"
        } else {
            false
        }
    }
}

/// Refuses `parameter` when an earlier one in its list carries its name. Only
/// one of the two could ever be read in the body, so the list says something
/// other than what its author meant. `_` names nothing and may repeat.
fn refuse_repeated_parameter(
    earlier: &[Parameter],
    parameter: &Parameter,
) -> Result<(), SyntaxError> {
    if parameter.name == "_" || earlier.iter().all(|other| other.name != parameter.name) {
        return Ok(());
    }
    Err(SyntaxError::new(
        SyntaxErrorKind::DuplicateParameter {
            name: parameter.name.clone(),
        },
        parameter.name_span,
    ))
}
