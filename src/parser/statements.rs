// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::factory as ast;
use crate::ast::*;
use crate::error::foreign_syntax::ForeignForm;
use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};
use crate::lexer::{BufferedComment, Token};

use super::literals::unescape_string;
use super::Parser;

/// The mutability marker other languages place after `let`. Miri has no such
/// keyword — `var` carries the meaning — so a binding named `mut` and followed
/// by another identifier is that spelling rather than a name and its type.
const MUT_BINDING: &str = "mut";

impl<'source> Parser<'source> {
    /// Parses a sequence of attributes at the start of a statement.
    /// Each attribute is on its own line and starts with `@`.
    /// Returns an empty Vec if no attributes are present.
    pub(crate) fn attributes(&mut self) -> Result<Vec<Attribute>, SyntaxError> {
        let mut attrs = Vec::new();

        while self.match_lookahead_type(|t| t == &Token::At) {
            let Some((_, marker_span)) = self.lookahead else {
                return Err(self.error_unexpected_lookahead_token("an attribute"));
            };
            self.eat_token(&Token::At)?;

            let name = self.attribute_name()?;
            let argument = self.attribute_argument()?;

            attrs.push(Attribute::new(
                name,
                argument,
                marker_span,
                AttributeSpelling::Attribute,
            ));

            if !self.lookahead_is_expression_end() {
                break;
            }
            self.try_eat_expression_end()?;
        }

        Ok(attrs)
    }

    /// The identifier following `@`. Keywords that name a registered attribute
    /// are accepted here so `@must_use` spells the same as the keyword it replaces.
    fn attribute_name(&mut self) -> Result<String, SyntaxError> {
        let Some((token, span)) = self.lookahead.clone() else {
            return Err(self.error_unexpected_lookahead_token("attribute name"));
        };
        match token {
            Token::Identifier | Token::MustUse => {
                self.eat_token(&token)?;
            }
            _ => return Err(self.error_unexpected_lookahead_token("attribute name")),
        }
        let Some(text) = self.source.get(span.start..span.end) else {
            return Err(self.error_unexpected_token("attribute name", "invalid source range"));
        };
        Ok(text.to_string())
    }

    /// Records attributes on the declaration they precede.
    ///
    /// Only enums, traits, functions and classes carry attributes. Any other
    /// statement is rejected here rather than silently dropping them, so an
    /// attribute never becomes a no-op.
    pub(crate) fn attach_attributes(
        &self,
        mut statement: Statement,
        attributes: Vec<Attribute>,
    ) -> Result<Statement, SyntaxError> {
        if attributes.is_empty() {
            return Ok(statement);
        }
        let span = attributes[0].span;
        match &mut statement.node {
            StatementKind::Enum(_, _, _, _, _, existing)
            | StatementKind::Trait(_, _, _, _, _, existing) => existing.extend(attributes),
            StatementKind::FunctionDeclaration(declaration) => {
                declaration.attributes.extend(attributes)
            }
            StatementKind::Class(class_data) => class_data.attributes.extend(attributes),
            StatementKind::RuntimeFunctionDeclaration(.., existing) => existing.extend(attributes),
            _ => {
                return Err(SyntaxError::new(
                    SyntaxErrorKind::UnsupportedAttributeTarget,
                    span,
                ))
            }
        }
        Ok(statement)
    }

    /// The optional single string-literal argument, with its delimiters removed
    /// and escapes resolved. Interpolated strings are not accepted.
    fn attribute_argument(&mut self) -> Result<Option<String>, SyntaxError> {
        if !self.match_lookahead_type(|t| t == &Token::LParen) {
            return Ok(None);
        }
        self.eat_token(&Token::LParen)?;

        let Some((Token::String, span)) = self.lookahead else {
            return Err(self.error_unexpected_lookahead_token("a string literal"));
        };
        let Some(raw) = self.source.get(span.start..span.end) else {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidStringLiteral,
                span,
            ));
        };
        let Some(inner) = raw.get(1..raw.len().saturating_sub(1)) else {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidStringLiteral,
                span,
            ));
        };
        let argument = unescape_string(inner).into_owned();

        self.eat_token(&Token::String)?;
        self.eat_token(&Token::RParen)?;
        Ok(Some(argument))
    }

    /*
        StatementList
            : Statement
            | StatementList Statement
            ;
    */
    pub(crate) fn statement_list(&mut self) -> Result<Vec<Statement>, SyntaxError> {
        let mut statements = vec![];

        while self.lookahead.is_some() && !self.lookahead_is_dedent() {
            statements.push(self.statement()?);
            self.try_eat_expression_end()?;
        }
        self.claim_orphaned_comments(&mut statements);

        Ok(statements)
    }

    /*
        Statement
            : ExpressionStatement
            | VariableStatement
            | IfStatement
            | WhileStatement
            | ForStatement
            | ForeverStatement
            | FunctionDeclaration
            | ReturnStatement
            | UseStatement
            | TypeStatement
            | BreakStatement
            | ContinueStatement
            | EnumStatement
            | StructStatement
            | EmptyStatement
            ;
    */
    pub(crate) fn statement(&mut self) -> Result<Statement, SyntaxError> {
        self.statement_from(Self::dispatch_statement)
    }

    /// The indented block a header line opens, read as the statement that
    /// follows the header.
    ///
    /// Only a header reaches a block this way: the statement dispatcher refuses
    /// an indented line, because a line indented under one that opens no block
    /// would otherwise run as an ordinary statement of the enclosing body.
    fn indented_body(&mut self) -> Result<Statement, SyntaxError> {
        self.statement_from(Self::block_statement)
    }

    /// Parses one statement with `parse`, giving it its span and its comments.
    fn statement_from(
        &mut self,
        parse: fn(&mut Self) -> Result<Statement, SyntaxError>,
    ) -> Result<Statement, SyntaxError> {
        let leading = self.lexer.take_leading_comments();
        let start = self.current_token_span().start;
        self.enter_recursion()?;
        let res = parse(self);
        self.exit_recursion();
        let mut statement = res?;
        self.close_span(&mut statement, start);
        self.claim_trivia(&mut statement, leading);
        Ok(statement)
    }

    /// Give `statement` the source range it was parsed from, unless it already
    /// carries a narrower one.
    ///
    /// Most statement constructors take no span, because the AST factory has no
    /// access to source text. Closing the range here — from the statement's
    /// first token to the last token its parse consumed — is what lets a check
    /// that runs over a whole declaration or a whole loop report a location
    /// instead of the file's first byte. The constructors that do record a span
    /// keep it: an expression statement points at its expression, which is more
    /// precise than the line it sits on.
    ///
    /// A statement that consumed no source text keeps its empty span: at end of
    /// input the parse yields an empty statement covering nothing, and giving it
    /// the range `len..len` would put a node at the end of every file.
    pub(crate) fn close_span(&self, statement: &mut Statement, start: usize) {
        if !statement.span.is_empty() || self.last_consumed_end <= start {
            return;
        }
        statement.span = Span::new(start, self.last_consumed_end);
    }

    /// Give `statement` the comments written around it.
    ///
    /// Both the statement path and the class-member loop claim trivia, and a
    /// member is not parsed through `statement`, so the two would otherwise
    /// drift apart.
    pub(crate) fn claim_trivia(
        &mut self,
        statement: &mut Statement,
        leading: Vec<BufferedComment>,
    ) {
        attach_leading(statement, leading);
        statement.trivia.trailing_comment = self.lexer.take_trailing_comments().pop();
    }

    /// The comment written after the header that opens a body, on the
    /// header's own line.
    ///
    /// The header has been read up to its line end, so a comment still
    /// pending after code was written on that line. The header's statement is
    /// not finished until its body is, so the body's first statement would
    /// otherwise claim the comment as its own and move it down a line.
    pub(crate) fn opening_comment(&mut self) -> Option<BufferedComment> {
        self.lexer.take_trailing_comments().pop()
    }

    /// Parse one member of a struct or enum body with `member`, claiming the
    /// comments written around it: a method keeps them on its own trivia, a
    /// field or variant in `body.member_comments`, beside its position.
    pub(crate) fn declaration_member(
        &mut self,
        body: &mut DeclarationBody,
        member: impl FnOnce(&mut Self) -> Result<DeclarationMember, SyntaxError>,
    ) -> Result<(), SyntaxError> {
        let leading = self.lexer.take_leading_comments();
        let start = self.current_token_span().start;
        match member(self)? {
            DeclarationMember::Method(method) => {
                let mut method = *method;
                self.close_span(&mut method, start);
                self.claim_trivia(&mut method, leading);
                body.methods.push(method);
            }
            DeclarationMember::Entry(entry) => {
                let trailing = self.lexer.take_trailing_comments().pop();
                body.member_comments
                    .push(MemberComments { leading, trailing });
                body.entries.push(entry);
            }
        }
        Ok(())
    }

    /// Give the comments written below the last statement of a block, at the
    /// block's own indentation, to that statement.
    ///
    /// Nothing inside the block follows them to claim them as leading
    /// comments, so without this they would be lost — and a command that
    /// rewrites a file from the tree would delete them. A comment indented
    /// less than the block's statements was written at an outer level, above
    /// what follows the block, and is left for that statement to claim.
    pub(crate) fn claim_orphaned_comments(&mut self, statements: &mut [Statement]) {
        let Some(first) = statements.first() else {
            return;
        };
        let block_column = self.lexer.column_of(first.span.start);
        let orphaned = self.lexer.take_leading_comments_indented(block_column);
        if let Some(last) = statements.last_mut() {
            last.trivia.trailing_lines.extend(orphaned);
        }
    }

    fn dispatch_statement(&mut self) -> Result<Statement, SyntaxError> {
        if self.lookahead.is_none() {
            return Ok(ast::empty_statement());
        }

        let attributes = self.attributes()?;

        let statement = match &self.lookahead {
            Some((Token::Public, _)) => {
                self.eat_token(&Token::Public)?;
                let mut declaration = self.class_member_statement(MemberVisibility::Public)?;
                declaration.trivia.written_modifiers.public = true;
                declaration
            }
            Some((Token::Protected, span)) => {
                let span = *span;
                self.eat_token(&Token::Protected)?;
                return Err(self.error_unexpected_token_with_span(
                    "public or private visibility",
                    "protected (only valid for class members)",
                    span,
                ));
            }
            Some((Token::Private, _)) => {
                self.eat_token(&Token::Private)?;
                self.class_member_statement(MemberVisibility::Private)?
            }
            Some((Token::Indent, _)) => return Err(self.error_over_indented_line()),
            Some((Token::Let, _)) | Some((Token::Var, _)) | Some((Token::Const, _)) => {
                self.variable_statement(MemberVisibility::Public)?
            }
            Some((Token::Shared, _)) => self.shared_variable_statement(MemberVisibility::Public)?,
            Some((Token::If, _)) => self.if_statement(IfStatementType::If)?,
            Some((Token::Unless, _)) => self.if_statement(IfStatementType::Unless)?,
            Some((Token::While, _)) => self.while_statement(WhileStatementType::While)?,
            Some((Token::Until, _)) => self.while_statement(WhileStatementType::Until)?,
            Some((Token::Do, _)) => self.while_statement(WhileStatementType::DoWhile)?,
            Some((Token::Forever, _)) => self.while_statement(WhileStatementType::Forever)?,
            Some((Token::For, _)) => self.for_statement()?,
            Some((Token::Forall, _)) => self.forall_statement(AcceleratorTarget::Inferred)?,
            Some((Token::Gpu, _)) => self.gpu_statement(MemberVisibility::Public)?,
            Some((Token::Async, _)) | Some((Token::Fn, _)) | Some((Token::Parallel, _)) => {
                self.function_declaration(MemberVisibility::Public)?
            }
            Some((Token::Runtime, _)) => self.runtime_function_declaration()?,
            Some((Token::Intrinsic, _)) => {
                self.intrinsic_function_declaration(MemberVisibility::Public)?
            }
            Some((Token::Return, _)) => self.return_statement()?,
            Some((Token::Use, _)) => self.use_statement()?,
            Some((Token::Type, _)) => self.type_statement(MemberVisibility::Public)?,
            Some((Token::Break, _)) => self.break_statement()?,
            Some((Token::Continue, _)) => self.continue_statement()?,
            Some((Token::Enum, _)) | Some((Token::MustUse, _)) => {
                self.enum_statement(MemberVisibility::Public, Vec::new())?
            }
            Some((Token::Struct, _)) => self.struct_statement(MemberVisibility::Public)?,
            Some((Token::Class, _)) => self.class_statement(MemberVisibility::Public)?,
            Some((Token::Trait, _)) => self.trait_statement(MemberVisibility::Public)?,
            Some((Token::Abstract, _)) => {
                self.eat_token(&Token::Abstract)?;
                self.abstract_class_statement(MemberVisibility::Public)?
            }
            _ => self.expression_statement()?,
        };
        self.attach_attributes(statement, attributes)
    }

    /*
        VariableStatement
            : 'let' VariableDeclarationList EXPRESSION_END
            | 'var' VariableDeclarationList EXPRESSION_END
            | 'const' Identifier ['=' Expression] EXPRESSION_END
            ;
    */
    pub(crate) fn variable_statement(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        let (token, declaration_type, keyword_span) = match &self.lookahead {
            Some((Token::Let, span)) => (Token::Let, VariableDeclarationType::Immutable, *span),
            Some((Token::Var, span)) => (Token::Var, VariableDeclarationType::Mutable, *span),
            Some((Token::Const, span)) => (Token::Const, VariableDeclarationType::Constant, *span),
            _ => Err(self.error_unexpected_lookahead_token("let, var or const"))?,
        };

        self.eat_token(&token)?;
        let declarations = self.variable_declaration_list(&declaration_type, keyword_span)?;
        Ok(ast::variable_statement_with_span(
            declarations,
            visibility,
            keyword_span,
        ))
    }

    /*
        SharedVariableStatement
            : 'shared' Identifier Type EXPRESSION_END
            ;
    */
    pub(crate) fn shared_variable_statement(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Shared)?;

        let name_span = self.current_token_span();
        let name = self.simple_identifier()?;
        let typ_expr = self.type_expression()?;
        let typ = match typ_expr {
            Some(t) => Some(Box::new(t)),
            None => return Err(self.error_unexpected_lookahead_token("type definition")),
        };

        let declaration = VariableDeclaration {
            name,
            name_span,
            typ,
            initializer: None,
            declaration_type: VariableDeclarationType::Mutable,
            is_shared: true,
            residency: crate::ast::statement::BindingResidency::Host,
            parts: Vec::new(),
        };

        self.eat_statement_end()?;

        Ok(ast::variable_statement(vec![declaration], visibility))
    }

    /*
        VariableDeclarationList
            : VariableDeclaration
            | VariableDeclarationList ',' VariableDeclaration
            ;
    */
    pub(crate) fn variable_declaration_list(
        &mut self,
        declaration_type: &VariableDeclarationType,
        keyword_span: Span,
    ) -> Result<Vec<VariableDeclaration>, SyntaxError> {
        let mut declarations = vec![self.variable_declaration(declaration_type, keyword_span)?];

        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            declarations.push(self.variable_declaration(declaration_type, keyword_span)?);
        }

        Ok(declarations)
    }

    /// The index variables of a `forall` or a `gpu frame` pass, which name one
    /// position each and destructure nothing.
    fn for_loop_variable_list(&mut self) -> Result<Vec<VariableDeclaration>, SyntaxError> {
        let mut declarations = vec![self.for_loop_variable()?];

        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            declarations.push(self.for_loop_variable()?);
        }

        Ok(declarations)
    }

    /*
        LoopVariables
            : LoopVariable
            | LoopVariables ',' LoopVariable
            ;
        LoopVariable
            : IDENTIFIER [TYPE]
            | DestructuringTarget
            ;
    */
    fn loop_variables(&mut self) -> Result<Vec<VariableDeclaration>, SyntaxError> {
        let mut declarations = vec![self.loop_variable()?];

        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            declarations.push(self.loop_variable()?);
        }

        Ok(declarations)
    }

    fn loop_variable(&mut self) -> Result<VariableDeclaration, SyntaxError> {
        if self.lookahead_is_lparen() {
            return self.destructuring_target(&VariableDeclarationType::Immutable);
        }
        self.for_loop_variable()
    }

    /*
        DestructuringTarget
            : '(' BindingTarget ',' BindingTarget (',' BindingTarget)* ')'
            ;
        BindingTarget
            : IDENTIFIER
            | DestructuringTarget
            ;
    */
    /// A parenthesised list of names a tuple is destructured into, one per
    /// element. Its parts are bound as `declaration_type` says.
    fn destructuring_target(
        &mut self,
        declaration_type: &VariableDeclarationType,
    ) -> Result<VariableDeclaration, SyntaxError> {
        let open = self.current_token_span();
        self.eat_token(&Token::LParen)?;
        let mut parts = vec![self.binding_target(declaration_type)?];
        if !self.lookahead_is_comma() {
            return Err(
                self.error_unexpected_lookahead_token("`,` and a second name to destructure into")
            );
        }
        while self.lookahead_is_comma() {
            self.eat_token(&Token::Comma)?;
            parts.push(self.binding_target(declaration_type)?);
        }
        let close = self.current_token_span();
        self.eat_token(&Token::RParen)?;
        Ok(VariableDeclaration {
            name: destructuring_target_text(&parts),
            name_span: Span::new(open.start, close.end),
            typ: None,
            initializer: None,
            declaration_type: declaration_type.clone(),
            is_shared: false,
            residency: crate::ast::statement::BindingResidency::Host,
            parts,
        })
    }

    fn binding_target(
        &mut self,
        declaration_type: &VariableDeclarationType,
    ) -> Result<VariableDeclaration, SyntaxError> {
        if self.lookahead_is_lparen() {
            return self.destructuring_target(declaration_type);
        }
        let (name, name_span) = self.declaration_name()?;
        Ok(VariableDeclaration {
            name,
            name_span,
            typ: None,
            initializer: None,
            declaration_type: declaration_type.clone(),
            is_shared: false,
            residency: crate::ast::statement::BindingResidency::Host,
            parts: Vec::new(),
        })
    }

    /// `let (a, b) = pair`: a destructuring binding, which takes no type and
    /// needs the tuple it destructures.
    fn destructuring_declaration(
        &mut self,
        declaration_type: &VariableDeclarationType,
    ) -> Result<VariableDeclaration, SyntaxError> {
        let mut declaration = self.destructuring_target(declaration_type)?;
        if !matches!(self.lookahead, Some((Token::Assign, _))) {
            return Err(self.error_unexpected_lookahead_token("`=` and the tuple to destructure"));
        }
        declaration.initializer = self.optional_initializer()?;
        Ok(declaration)
    }

    /*
        VariableDeclaration
            : IDENTIFIER
            | IDENTIFIER TYPE
            | IDENTIFIER '=' Expression
            | IDENTIFIER TYPE '=' Expression
            ;
    */
    pub(crate) fn variable_declaration(
        &mut self,
        declaration_type: &VariableDeclarationType,
        keyword_span: Span,
    ) -> Result<VariableDeclaration, SyntaxError> {
        if self.lookahead_is_lparen() {
            if matches!(declaration_type, VariableDeclarationType::Constant) {
                return Err(self.parenthesised_binding_error());
            }
            return self.destructuring_declaration(declaration_type);
        }

        let (name, name_span) = self.declaration_name()?;

        if let Some(error) =
            self.foreign_annotation_error(&name, name_span, declaration_type, keyword_span)
        {
            return Err(error);
        }

        let typ = self.type_expression()?.map(Box::new);
        let initializer = self.optional_initializer()?;

        if matches!(declaration_type, VariableDeclarationType::Constant) && initializer.is_none() {
            return Err(SyntaxError::new(
                SyntaxErrorKind::MissingConstantInitializer { name: name.clone() },
                name_span,
            ));
        }

        Ok(VariableDeclaration {
            name,
            name_span,
            typ,
            initializer,
            declaration_type: declaration_type.clone(),
            is_shared: false,
            residency: crate::ast::statement::BindingResidency::Host,
            parts: Vec::new(),
        })
    }

    /// Rejects a parenthesised target where a binding names exactly one
    /// value: a constant, a field, a device binding, a parallel loop's index.
    fn parenthesised_binding_error(&self) -> SyntaxError {
        self.error_unexpected_token_with_span("identifier", "(", self.current_token_span())
    }

    /// Rejects a destructuring binding among `declarations`, which a field or a
    /// device binding cannot hold.
    pub(crate) fn refuse_destructuring(
        &self,
        declarations: &[VariableDeclaration],
    ) -> Result<(), SyntaxError> {
        match declarations.iter().find(|decl| decl.destructures()) {
            Some(decl) => Err(self.error_unexpected_token_with_span(
                "identifier",
                "(",
                Span::new(decl.name_span.start, decl.name_span.start + 1),
            )),
            None => Ok(()),
        }
    }

    /// Rejects the two ways a binding names its mutability or type that Miri
    /// does not share: `let mut x`, and a type introduced by a colon.
    ///
    /// Both are recognised after the name is read, which is what tells `mut`
    /// apart from an ordinary binding: Miri would take it as the name itself,
    /// with the identifier that follows read as its type.
    fn foreign_annotation_error(
        &self,
        name: &str,
        name_span: Span,
        declaration_type: &VariableDeclarationType,
        keyword_span: Span,
    ) -> Option<SyntaxError> {
        let binds_after_mut = name == MUT_BINDING
            && matches!(declaration_type, VariableDeclarationType::Immutable)
            && matches!(self.lookahead, Some((Token::Identifier, _)));
        if binds_after_mut {
            return Some(
                self.error_unexpected_token_with_span(
                    "an end of statement",
                    "identifier",
                    name_span,
                )
                .with_foreign_form(ForeignForm::LetMut {
                    keyword_start: keyword_span.start,
                    mut_end: name_span.end,
                }),
            );
        }

        if !self.lookahead_is_colon() {
            return None;
        }
        let colon = self.current_token_span();
        Some(
            self.error_unexpected_token_with_span("an expression", ":", colon)
                .with_foreign_form(ForeignForm::ColonAnnotation {
                    colon_start: colon.start,
                    colon_end: colon.end,
                }),
        )
    }

    fn for_loop_variable(&mut self) -> Result<VariableDeclaration, SyntaxError> {
        if self.lookahead_is_lparen() {
            return Err(self.parenthesised_binding_error());
        }

        let (name, name_span) = self.declaration_name()?;
        let typ = self.type_expression()?.map(Box::new);
        Ok(VariableDeclaration {
            name,
            name_span,
            typ,
            initializer: None,
            declaration_type: VariableDeclarationType::Immutable,
            is_shared: false,
            residency: crate::ast::statement::BindingResidency::Host,
            parts: Vec::new(),
        })
    }

    fn declaration_name(&mut self) -> Result<(String, crate::error::syntax::Span), SyntaxError> {
        let name_expr = self.identifier()?;
        let span = name_expr.span;
        match name_expr.node {
            ExpressionKind::Identifier(id, None) => Ok((id, span)),
            ExpressionKind::Identifier(id, Some(class)) => {
                Err(self
                    .error_unexpected_token("a simple identifier", &format!("{}::{}", class, id)))
            }
            _ => Err(self.error_unexpected_token("identifier", &format!("{:?}", name_expr))),
        }
    }

    fn optional_initializer(&mut self) -> Result<Option<Box<Expression>>, SyntaxError> {
        match &self.lookahead {
            Some((Token::Assign, _)) => {
                self.eat_token(&Token::Assign)?;
                Ok(opt_expr(self.expression()?))
            }
            _ => Ok(None),
        }
    }

    /// The body of a header that opens a block: the statement after its `:`,
    /// or the block indented below it.
    ///
    /// A header with neither is refused at the end of its line: the lines
    /// after it, written at its own level, would otherwise run after it, and a
    /// loop with nothing to run never ends. A body that does nothing is
    /// written `: ()`.
    pub(crate) fn statement_body(&mut self) -> Result<Statement, SyntaxError> {
        match self.optional_statement_body()? {
            Body::Written(body) => Ok(body),
            Body::Missing { header_end } => Err(Self::error_missing_body(header_end)),
        }
    }

    /// The body after a header that may have none, which only a function
    /// declaration's may.
    pub(crate) fn optional_statement_body(&mut self) -> Result<Body, SyntaxError> {
        if self.lookahead_is_colon() {
            self.eat_token(&Token::Colon)?;
            let header_end = self.last_consumed_end;

            if self.lookahead_is_expression_end() {
                self.eat_expression_end()?;
                if !self.lookahead_is_indent() {
                    return Ok(Body::Missing { header_end });
                }
                return self.block_statement().map(Body::Written);
            }

            if self.lookahead.is_none() || self.lookahead_is_dedent() || self.lookahead_is_else() {
                return Ok(Body::Missing { header_end });
            }
        } else if self.lookahead_is_expression_end() {
            let header_end = self.last_consumed_end;
            self.eat_expression_end()?;
            if !self.lookahead_is_indent() {
                return Ok(Body::Missing { header_end });
            }
            return self.indented_body().map(Body::Written);
        } else if self.match_lookahead_type(|t| t == &Token::If || t == &Token::Unless) {
            // `else if` chains back into a fresh statement.
            return self.statement().map(Body::Written);
        } else if self.match_lookahead_type(|t| t == &Token::Arrow) {
            let arrow_span = self
                .lookahead
                .as_ref()
                .map(|(_, span)| *span)
                .unwrap_or_default();
            let err = SyntaxError::new(
                SyntaxErrorKind::UnexpectedToken {
                    expected: "a colon or an expression end".to_string(),
                    found: "->".to_string(),
                },
                arrow_span,
            )
            .with_foreign_form(
                crate::error::foreign_syntax::ForeignForm::ArrowReturnType {
                    arrow_start: arrow_span.start,
                    arrow_end: arrow_span.end,
                },
            );
            return Err(err);
        } else if self.match_lookahead_type(|t| t == &Token::LBrace) {
            let brace_span = self
                .lookahead
                .as_ref()
                .map(|(_, span)| *span)
                .unwrap_or_default();
            let err = SyntaxError::new(
                SyntaxErrorKind::UnexpectedToken {
                    expected: "a colon or an expression end".to_string(),
                    found: "{".to_string(),
                },
                brace_span,
            )
            .with_foreign_form(crate::error::foreign_syntax::ForeignForm::BraceBlock);
            return Err(err);
        } else {
            return Err(self.error_missing_body_opener("a colon or an expression end"));
        }

        self.statement().map(Body::Written)
    }

    /*
        IfStatement
            : 'if' Expression ':' ExpressionStatement EXPRESSION_END ('else' ExpressionStatement EXPRESSION_END)?
            | 'if' Expression EXPRESSION_END BlockStatement ('else' EXPRESSION_END BlockStatement)?
            ;
    */
    pub(crate) fn if_statement(
        &mut self,
        if_statement_type: IfStatementType,
    ) -> Result<Statement, SyntaxError> {
        if if_statement_type == IfStatementType::Unless {
            self.eat_token(&Token::Unless)?;
        } else {
            self.eat_token(&Token::If)?;
        }

        if matches!(
            &self.lookahead,
            Some((Token::Let, _)) | Some((Token::Var, _))
        ) {
            return self.if_let_statement();
        }

        let condition = self.expression()?;
        let then_block = self.statement_body()?;

        self.try_eat_expression_end()?;

        let else_block = if self.lookahead_is_else() {
            Some(self.else_statement_body()?)
        } else {
            None
        };

        if if_statement_type == IfStatementType::Unless {
            Ok(ast::unless_statement(condition, then_block, else_block))
        } else {
            Ok(ast::if_statement(condition, then_block, else_block))
        }
    }

    /// The body of an `if` statement's `else`, from the `else` keyword on.
    fn else_statement_body(&mut self) -> Result<Statement, SyntaxError> {
        let else_start = self.eat_token(&Token::Else)?.1.start;
        if self.lookahead_is_else_body_without_colon() {
            return Err(self.error_inline_else_without_colon(else_start));
        }
        self.statement_body()
    }

    fn if_let_statement(&mut self) -> Result<Statement, SyntaxError> {
        let is_mutable = matches!(&self.lookahead, Some((Token::Var, _)));
        let token = if is_mutable { Token::Var } else { Token::Let };
        self.eat_token(&token)?;

        let pattern_span = self.current_token_span();
        let pattern = self.pattern()?;
        self.eat_token(&Token::Assign)?;
        let value = self.expression()?;
        let then_body = self.statement_body()?;

        self.try_eat_expression_end()?;

        let else_body = if self.lookahead_is_else() {
            Some(self.else_statement_body()?)
        } else {
            None
        };

        let else_pattern = Pattern::Default;

        let then_branch = MatchBranch {
            patterns: vec![pattern],
            pattern_spans: vec![pattern_span],
            guard: None,
            body: Box::new(then_body),
            is_mutable,
        };
        // The complement is synthesized rather than written, so it has no
        // source range of its own; it borrows the pattern it complements,
        // which is the text an author would edit.
        let else_branch = MatchBranch {
            patterns: vec![else_pattern],
            pattern_spans: vec![pattern_span],
            guard: None,
            body: Box::new(else_body.unwrap_or_else(ast::empty_statement)),
            is_mutable: false,
        };
        let match_expr = ast::match_expression(value, vec![then_branch, else_branch]);
        let mut statement = ast::expression_statement(match_expr);
        statement.trivia.written_form = WrittenForm::IfLet;
        Ok(statement)
    }

    /*
        WhileStatement
            : 'while' Expression ':' ExpressionStatement EXPRESSION_END
            | 'while' Expression EXPRESSION_END BlockStatement
            | 'until' Expression ':' ExpressionStatement EXPRESSION_END
            | 'until' Expression EXPRESSION_END BlockStatement
            : 'do' ':' ExpressionStatement 'while' Expression EXPRESSION_END
            : 'do' ExpressionStatement 'while' Expression EXPRESSION_END
            | 'forever' ':' ExpressionStatement EXPRESSION_END
            | 'forever' EXPRESSION_END BlockStatement
            ;
    */
    pub(crate) fn while_statement(
        &mut self,
        statement_type: WhileStatementType,
    ) -> Result<Statement, SyntaxError> {
        let (condition, then_block, kind) = match statement_type {
            WhileStatementType::Until => {
                self.eat_token(&Token::Until)?;
                (self.expression()?, self.statement_body()?, statement_type)
            }
            WhileStatementType::Forever => {
                self.eat_token(&Token::Forever)?;
                let body = self.statement_body()?;
                (ast::literal(ast::boolean(true)), body, statement_type)
            }
            WhileStatementType::DoWhile => self.do_loop()?,
            WhileStatementType::While => {
                self.eat_token(&Token::While)?;
                if matches!(
                    &self.lookahead,
                    Some((Token::Let, _)) | Some((Token::Var, _))
                ) {
                    return self.while_let_statement();
                }
                (self.expression()?, self.statement_body()?, statement_type)
            }
            WhileStatementType::DoUntil => {
                return Err(self.error_unexpected_lookahead_token(
                    "do-until cannot be entered directly; it is produced by `do … until`",
                ));
            }
        };

        Ok(ast::while_statement_with_type(condition, then_block, kind))
    }

    fn do_loop(&mut self) -> Result<(Expression, Statement, WhileStatementType), SyntaxError> {
        self.eat_token(&Token::Do)?;
        let body = self.statement_body()?;

        let kind = match &self.lookahead {
            Some((Token::While, _)) => {
                self.eat_token(&Token::While)?;
                WhileStatementType::DoWhile
            }
            Some((Token::Until, _)) => {
                self.eat_token(&Token::Until)?;
                WhileStatementType::DoUntil
            }
            _ => return Err(self.error_unexpected_lookahead_token("while or until")),
        };
        let condition = self.expression()?;
        Ok((condition, body, kind))
    }

    fn while_let_statement(&mut self) -> Result<Statement, SyntaxError> {
        let is_mutable = matches!(&self.lookahead, Some((Token::Var, _)));
        let token = if is_mutable { Token::Var } else { Token::Let };
        self.eat_token(&token)?;

        let pattern_span = self.current_token_span();
        let pattern = self.pattern()?;
        self.eat_token(&Token::Assign)?;
        let value = self.expression()?;
        let body = self.statement_body()?;

        let break_pattern = Pattern::Default;

        let match_branch = MatchBranch {
            patterns: vec![pattern],
            pattern_spans: vec![pattern_span],
            guard: None,
            body: Box::new(body),
            is_mutable,
        };
        let break_branch = MatchBranch {
            patterns: vec![break_pattern],
            pattern_spans: vec![pattern_span],
            guard: None,
            body: Box::new(ast::break_statement()),
            is_mutable: false,
        };
        let match_expr = ast::match_expression(value, vec![match_branch, break_branch]);
        let loop_body = ast::block(vec![ast::expression_statement(match_expr)]);

        let mut statement = ast::while_statement_with_type(
            ast::literal(ast::boolean(true)),
            loop_body,
            WhileStatementType::Forever,
        );
        statement.trivia.written_form = WrittenForm::WhileLet;
        Ok(statement)
    }

    /*
        ForStatement
            : 'for' VariableDeclarationList 'in' RangeExpression ':' ExpressionStatement EXPRESSION_END
            | 'for' VariableDeclarationList 'in' RangeExpression EXPRESSION_END BlockStatement
            ;
    */
    /// Dispatches the `gpu`-prefixed statement forms by examining the token
    /// that follows `gpu`:
    ///   * `gpu forall ...` → [`StatementKind::Forall`] with device = Gpu.
    ///   * `gpu let ...` / `gpu var ...` → an ordinary variable statement
    ///     whose declarations carry [`BindingResidency::Gpu`].
    ///   * anything else continues into the function declaration grammar
    ///     with `is_gpu` already set, so combinations like `gpu parallel fn`
    ///     still parse.
    pub(crate) fn gpu_statement(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Gpu)?;

        if self.match_lookahead_type(|t| t == &Token::For) {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "gpu for".to_string(),
                    reason: "unexpected 'for' after 'gpu'; use 'forall' or 'gpu forall'"
                        .to_string(),
                },
                self.current_token_span(),
            ));
        }

        if self.match_lookahead_type(|t| t == &Token::Forall) {
            return self.forall_statement(AcceleratorTarget::Gpu);
        }

        if self.match_lookahead_type(|t| t == &Token::Frame) {
            return self.gpu_frame_statement();
        }

        if self.match_lookahead_type(|t| matches!(t, Token::Let | Token::Var)) {
            return self.gpu_variable_statement(visibility);
        }

        if self.match_lookahead_type(|t| t == &Token::Const) {
            return Err(SyntaxError::new(
                SyntaxErrorKind::InvalidModifierCombination {
                    combination: "gpu const".to_string(),
                    reason: "Residency on a compile-time constant has no meaning.".to_string(),
                },
                self.current_token_span(),
            ));
        }

        let mut properties = FunctionProperties {
            is_async: false,
            is_parallel: false,
            is_gpu: true,
            is_static: false,
            visibility,
        };
        self.continue_function_modifiers(&mut properties)?;
        self.function_declaration_after_modifiers(
            super::declarations::class::BodyMode::Required,
            properties,
        )
    }

    /// Parses `let`/`var` after the `gpu` keyword has been consumed and
    /// stamps every declaration with [`BindingResidency::Gpu`]. `gpu const`
    /// is rejected — residency on a compile-time constant has no meaning.
    fn gpu_variable_statement(
        &mut self,
        visibility: MemberVisibility,
    ) -> Result<Statement, SyntaxError> {
        let stmt = self.variable_statement(visibility)?;
        let span = stmt.span;
        let StatementKind::Variable(decls, vis) = stmt.node else {
            return Err(self.error_unexpected_lookahead_token("let or var after 'gpu'"));
        };
        self.refuse_destructuring(&decls)?;
        let decls = decls
            .into_iter()
            .map(|mut d| {
                d.residency = crate::ast::statement::BindingResidency::Gpu;
                d
            })
            .collect();
        Ok(crate::ast::factory::stmt_with_span(
            StatementKind::Variable(decls, vis),
            span,
        ))
    }

    pub(crate) fn continue_function_modifiers(
        &mut self,
        properties: &mut FunctionProperties,
    ) -> Result<(), SyntaxError> {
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
                    return Err(SyntaxError::new(
                        SyntaxErrorKind::InvalidModifierCombination {
                            combination: "gpu gpu".to_string(),
                            reason: "The 'gpu' modifier may appear only once.".to_string(),
                        },
                        self.current_token_span(),
                    ));
                }
                _ => {
                    return Err(self.error_unexpected_lookahead_token(
                        "function modifier (async or parallel) or 'fn'",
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
        Ok(())
    }

    pub(crate) fn forall_statement(
        &mut self,
        device: AcceleratorTarget,
    ) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Forall)?;

        let variable_declarations = self.for_loop_variable_list()?;
        let dims = variable_declarations.len();

        if dims > 3 {
            return Err(self.error_unexpected_token(
                "at most 3 loop variables",
                &format!("{} variables", dims),
            ));
        }

        self.eat_token(&Token::In)?;

        let iterable = self.forall_iterable(dims)?;

        let body = self.statement_body()?;
        Ok(ast::forall_statement(
            device,
            variable_declarations,
            iterable,
            body,
        ))
    }

    fn forall_iterable(&mut self, dims: usize) -> Result<Expression, SyntaxError> {
        let first_range = self.range_expression()?;
        let first_range_span = first_range.span;

        if dims == 1 {
            return Ok(self.normalized_range(first_range));
        }

        // dims >= 2: expect comma-separated ranges
        let mut ranges = vec![self.normalized_range(first_range)];

        for _ in 1..dims {
            if !self.match_lookahead_type(|t| t == &Token::Comma) {
                return Err(self.error_unexpected_lookahead_token(&format!(
                    "{}D forall requires {} comma-separated ranges",
                    dims, dims
                )));
            }
            self.eat_token(&Token::Comma)?;
            let range = self.range_expression()?;
            ranges.push(self.normalized_range(range));
        }

        Ok(ast::tuple_with_span(ranges, first_range_span))
    }

    fn normalized_range(&self, expr: Expression) -> Expression {
        if matches!(&expr.node, ExpressionKind::Range(_, _, _)) {
            expr
        } else {
            let span = expr.span;
            ast::range_with_span(expr, None, RangeExpressionType::IterableObject, span)
        }
    }

    pub(crate) fn gpu_frame_statement(&mut self) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Frame)?;

        // Check if the next token is not an identifier (block form).
        // Block form: `gpu frame` followed by indent/newline and then forall statements.
        // Single-pass form: `gpu frame i in 0..4: body`
        if !self.match_lookahead_type(|t| t == &Token::Identifier) {
            // Block form: indent should follow, parse as block
            let block = self.statement_body()?;
            return Ok(ast::gpu_frame_block(block));
        }

        // Single-pass form: `gpu frame <var> in <range>: body`.
        let variable_declarations = self.for_loop_variable_list()?;

        if variable_declarations.len() != 1 {
            return Err(self.error_unexpected_token(
                "exactly 1 loop variable for gpu frame",
                &format!("{} variables", variable_declarations.len()),
            ));
        }

        self.eat_token(&Token::In)?;

        let first_range = self.range_expression()?;
        let iterable = self.normalized_range(first_range);

        let body = self.statement_body()?;
        Ok(ast::gpu_frame_statement(
            variable_declarations,
            iterable,
            body,
        ))
    }

    pub(crate) fn for_statement(&mut self) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::For)?;

        let variable_declarations = self.loop_variables()?;
        self.eat_token(&Token::In)?;
        // The grammar takes any expression after `in`: a fallback, a
        // conditional or a comparison needs no parentheses, and a range is an
        // expression too.
        let iterable_expr = self.expression()?;

        let iterable = if let ExpressionKind::Range(_, _, _) = &iterable_expr.node {
            iterable_expr
        } else {
            let span = iterable_expr.span;
            ast::range_with_span(
                iterable_expr,
                None,
                RangeExpressionType::IterableObject,
                span,
            )
        };

        if let ExpressionKind::Range(_, _, range_type) = &iterable.node {
            if *range_type != RangeExpressionType::IterableObject && variable_declarations.len() > 1
            {
                return Err(self.error_unexpected_token(
                    "a single loop variable for a numeric range",
                    &format!("{} variables", variable_declarations.len()),
                ));
            }
        }

        let body = self.statement_body()?;

        Ok(ast::for_statement(variable_declarations, iterable, body))
    }

    /*
        ReturnStatement
            : 'return' Expression? EXPRESSION_END
            | 'return' ('if' | 'unless') Expression EXPRESSION_END
            | 'return' ('if' | 'unless') Expression EXPRESSION_END BlockExpression ElseBranch?
            ;
    */
    pub(crate) fn return_statement(&mut self) -> Result<Statement, SyntaxError> {
        let start = self.current_token_span().start;
        self.eat_token(&Token::Return)?;
        if self.lookahead_is_postfix_guard() {
            let bare = self.jump(start, ast::return_statement(None));
            return self.guarded_or_conditional_return(bare);
        }
        let expression = if self.lookahead_is_expression_end() {
            None
        } else {
            opt_expr(self.expression()?)
        };
        let jump = self.jump(start, ast::return_statement(expression));
        let statement = self.apply_postfix_jump_guard(jump)?;
        self.eat_statement_end()?;
        Ok(statement)
    }

    /// The statement `return if condition` begins, `bare` being its `return`.
    ///
    /// With an indented block on the lines below, the `if` is the returned
    /// value, laid out as after `let v =`. Without one, it guards a bare
    /// `return`: `return if done` is `if done: return`.
    fn guarded_or_conditional_return(&mut self, bare: Statement) -> Result<Statement, SyntaxError> {
        let form = self.conditional_keyword()?;
        let condition = self.expression()?;
        if !self.lookahead_is_expression_end() {
            self.eat_statement_end()?;
            return Ok(guarded_jump(form, condition, bare));
        }
        self.eat_expression_end()?;
        if !self.lookahead_is_indent() {
            return Ok(guarded_jump(form, condition, bare));
        }
        let value = self.block_if_expression(form, condition)?;
        let statement = ast::return_statement(opt_expr(value));
        self.eat_statement_end()?;
        Ok(statement)
    }

    /*
        BreakStatement
            : 'break' ('if' | 'unless' Expression)? EXPRESSION_END
            ;
    */
    pub(crate) fn break_statement(&mut self) -> Result<Statement, SyntaxError> {
        let start = self.current_token_span().start;
        self.eat_token(&Token::Break)?;
        let jump = self.jump(start, ast::break_statement());
        let statement = self.apply_postfix_jump_guard(jump)?;
        self.eat_statement_end()?;
        Ok(statement)
    }

    /*
        ContinueStatement
            : 'continue' ('if' | 'unless' Expression)? EXPRESSION_END
            ;
    */
    pub(crate) fn continue_statement(&mut self) -> Result<Statement, SyntaxError> {
        let start = self.current_token_span().start;
        self.eat_token(&Token::Continue)?;
        let jump = self.jump(start, ast::continue_statement());
        let statement = self.apply_postfix_jump_guard(jump)?;
        self.eat_statement_end()?;
        Ok(statement)
    }

    /// `jump`, written from `start` to the last token read, at its own
    /// place. A guard after it makes an `if` the statement, so the jump inside
    /// would otherwise keep the empty span, which a diagnostic about it shows
    /// as the file's first token.
    fn jump(&self, start: usize, mut jump: Statement) -> Statement {
        self.close_span(&mut jump, start);
        jump
    }

    fn lookahead_is_postfix_guard(&self) -> bool {
        self.match_lookahead_type(|t| t == &Token::If || t == &Token::Unless)
    }

    /// Wraps a jump statement in a trailing `if`/`unless` guard when one
    /// follows: `break if cond` is equivalent to `if cond: break`. Returns the
    /// jump unchanged when no guard is present. A returned value that ended
    /// by closing an indented block, as a block `match` does, ended the
    /// statement there, so an `if` on the next line starts a statement of its
    /// own.
    fn apply_postfix_jump_guard(&mut self, jump: Statement) -> Result<Statement, SyntaxError> {
        if self.last_consumed_closes_block || !self.lookahead_is_postfix_guard() {
            return Ok(jump);
        }
        let form = self.conditional_keyword()?;
        let condition = self.expression()?;
        Ok(guarded_jump(form, condition, jump))
    }

    /*
        UseStatement
            : 'use' ImportPathExpression ( 'as' Identifier )?
            ;
    */
    pub(crate) fn use_statement(&mut self) -> Result<Statement, SyntaxError> {
        self.eat_token(&Token::Use)?;
        let import_path = self.import_path_expression()?;
        let alias = if self.match_lookahead_type(|t| t == &Token::As) {
            self.eat_token(&Token::As)?;
            opt_expr(self.identifier()?)
        } else {
            None
        };
        Ok(ast::use_statement(import_path, alias))
    }

    /*
        ImportPathExpression
            : Identifier ('.' Identifier)* ('.' ('*' | '{' ImportList '}'))?
            ;
    */
    pub(crate) fn import_path_expression(&mut self) -> Result<Expression, SyntaxError> {
        let start = self.current_token_span().start;
        let mut segments = vec![];

        if self.match_lookahead_type(|t| t == &Token::System) {
            let (_, span) = self.eat_token(&Token::System)?;
            segments.push(ast::identifier_with_span("system", span));
        } else {
            segments.push(self.import_path_segment()?);
        }
        let mut kind = ImportPathKind::Simple;

        while self.match_lookahead_type(|t| t == &Token::Dot) {
            self.eat_token(&Token::Dot)?;

            if self.match_lookahead_type(|t| t == &Token::Star) {
                self.eat_token(&Token::Star)?;
                kind = ImportPathKind::Wildcard;
                break;
            }

            if self.match_lookahead_type(|t| t == &Token::LBrace) {
                self.eat_token(&Token::LBrace)?;
                let mut multi_imports = vec![self.multi_import_segment()?];
                while self.lookahead_is_comma() {
                    self.eat_token(&Token::Comma)?;
                    if self.match_lookahead_type(|t| t == &Token::RBrace) {
                        break;
                    }
                    multi_imports.push(self.multi_import_segment()?);
                }
                self.eat_token(&Token::RBrace)?;
                kind = ImportPathKind::Multi(multi_imports);
                break;
            }

            segments.push(self.import_path_segment()?);
        }
        Ok(ast::import_path_expression_with_span(
            segments,
            kind,
            Span::new(start, self.last_consumed_end.max(start)),
        ))
    }

    fn import_path_segment(&mut self) -> Result<Expression, SyntaxError> {
        if self.match_lookahead_type(|t| t == &Token::Gpu) {
            let (_, span) = self.eat_token(&Token::Gpu)?;
            return Ok(ast::identifier_with_span("gpu", span));
        }
        if self.match_lookahead_type(|t| t == &Token::Local) {
            let (_, span) = self.eat_token(&Token::Local)?;
            return Ok(ast::identifier_with_span("local", span));
        }
        self.identifier()
    }

    pub(crate) fn multi_import_segment(
        &mut self,
    ) -> Result<(Expression, Option<Box<Expression>>), SyntaxError> {
        let path = self.import_path_segment()?;
        let alias = if self.match_lookahead_type(|t| t == &Token::As) {
            self.eat_token(&Token::As)?;
            Some(Box::new(self.identifier()?))
        } else {
            None
        };
        Ok((path, alias))
    }

    /*
        ExpressionStatement
            : Expression EXPRESSION_END
            ;
    */
    pub(crate) fn expression_statement(&mut self) -> Result<Statement, SyntaxError> {
        let expression = self.expression()?;

        // Match block expressions consume their own Dedent; the trailing
        // ExpressionStatementEnd may be absent.
        if matches!(expression.node, ExpressionKind::Match(..)) {
            self.try_eat_expression_end()?;
            return Ok(ast::expression_statement(expression));
        }

        self.eat_statement_end()?;
        Ok(ast::expression_statement(expression))
    }

    /*
        BlockStatement
            : Indent OptionalStatementList Dedent
            ;
    */
    pub(crate) fn block_statement(&mut self) -> Result<Statement, SyntaxError> {
        let opening_comment = self.opening_comment();
        self.eat_token(&Token::Indent)?;
        let body = match &self.lookahead {
            Some((Token::Dedent, _)) => vec![],
            _ => self.statement_list()?,
        };
        self.eat_token(&Token::Dedent)?;
        let mut block = ast::block(body);
        block.trivia.opening_comment = opening_comment;
        Ok(block)
    }
}

/// What follows a header that opens a block.
///
/// Only ever returned to the caller that unwraps it at once, never stored, so
/// the statement stays unboxed rather than costing an allocation per body.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Body {
    /// The statement after its `:`, or the block indented below it.
    Written(Statement),
    /// Nothing: the header's line ends, at `header_end`, with nothing after
    /// its `:` and nothing indented below it.
    Missing { header_end: usize },
}

/// Give `statement` the comments written above it.
///
/// A block is a wrapper the source never names: the comments gathered before
/// it were written above the first statement it holds, and reading them back
/// off the block would place them above the line that opens it. They are
/// forwarded inward so the comment stays with the statement it describes.
fn attach_leading(statement: &mut Statement, leading: Vec<BufferedComment>) {
    if leading.is_empty() {
        return;
    }
    if let StatementKind::Block(body) = &mut statement.node {
        if let Some(first) = body.first_mut() {
            let mut moved = leading;
            moved.append(&mut first.trivia.leading_comments);
            first.trivia.leading_comments = moved;
            return;
        }
    }
    statement.trivia.leading_comments = leading;
}

/// What a struct or enum body declares: its fields or variants, the methods
/// beside them, and the comments written around each field or variant.
#[derive(Default)]
pub(crate) struct DeclarationBody {
    pub(crate) entries: Vec<Expression>,
    pub(crate) methods: Vec<Statement>,
    pub(crate) member_comments: Vec<MemberComments>,
}

/// One member of a struct or enum body. A method is boxed because a
/// statement is several times the size of the field or variant expression.
pub(crate) enum DeclarationMember {
    Method(Box<Statement>),
    Entry(Expression),
}

impl DeclarationMember {
    pub(crate) fn method(method: Statement) -> Self {
        Self::Method(Box::new(method))
    }
}

/// The text a destructuring target is written as, `(a, (b, c))`, which names
/// the binding that holds the whole tuple.
fn destructuring_target_text(parts: &[VariableDeclaration]) -> String {
    let names: Vec<&str> = parts.iter().map(|part| part.name.as_str()).collect();
    format!("({})", names.join(", "))
}

/// `jump` taken only when the guard `form condition` holds: `break if done`
/// is `if done: break`.
fn guarded_jump(form: IfStatementType, condition: Expression, jump: Statement) -> Statement {
    match form {
        IfStatementType::If => ast::if_statement(condition, jump, None),
        IfStatementType::Unless => ast::unless_statement(condition, jump, None),
    }
}
