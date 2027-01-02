// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statement type checking for the type checker.
//!
//! This module implements type checking for all statement kinds in Miri.
//! The main entry point is [`TypeChecker::check_statement`], which validates
//! statements and registers type information in the context.
//!
//! # Supported Statements
//!
//! ## Declarations
//! - Variable declarations: `let x = 1`, `var y: int = 2`
//! - Function declarations with generics and return type validation
//! - Struct, enum, class, and trait definitions
//! - Type aliases
//!
//! ## Control Flow
//! - If/else statements with condition type checking
//! - While loops (including forever loops)
//! - For loops with iterator type inference
//! - Match statements with exhaustiveness checking
//! - Return statements with type compatibility validation
//!
//! ## Expressions
//! - Expression statements (side effects)
//! - Assignment validation
//!
//! ## Type Definitions
//! - Structs with fields and generic parameters
//! - Enums with variants and associated values
//! - Classes with fields, methods, and inheritance
//! - Traits with method signatures
//!
//! # Return Type Analysis
//!
//! The module includes return status analysis (`check_returns`) to determine:
//! - Whether all code paths return a value
//! - Implicit vs explicit returns
//! - Return type compatibility

use crate::ast::factory::make_type;
use crate::ast::types::{TypeDeclarationKind, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};
use crate::type_checker::attributes::{DeprecatedKind, Deprecation};
use crate::type_checker::context::{
    AliasDefinition, Context, GenericDefinition, StructDefinition, SymbolInfo, TypeDefinition,
};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::statements::declarations::{EnumDeclaration, TraitDeclaration};
use crate::type_checker::TypeChecker;

pub mod binding_names;
pub mod constant_operators;
pub mod constant_values;
pub mod control_flow;
pub mod declarations;
pub mod destructuring;
pub mod entry_point;
pub mod forall_bounds;
pub mod frame_pass_writes;
pub mod frame_swaps;
pub mod gpu_barrier;
pub mod gpu_concurrent_write;
pub mod gpu_div_mod_range;
pub mod gpu_for_captures;
pub mod gpu_struct_buffers;
pub mod helpers;
pub mod imports;
pub mod module_resources;
pub mod returns;
pub mod runtime_effects;
pub mod script_bindings;
pub mod type_definitions;
pub mod variables;

pub(crate) use declarations::FunctionDeclarationInfo;
pub(crate) use returns::ReturnStatus;

impl TypeChecker {
    /// The attributes a declaration carries, paired with the kind of declaration
    /// they landed on. Statements that cannot carry attributes yield `None`.
    ///
    /// Giving a further statement kind an `attributes` field requires adding it
    /// here too: an unlisted carrier is never validated, so its attributes would
    /// become the silent no-op the closed registry exists to prevent. The parser
    /// rejects attributes on every kind absent from this list, which keeps the
    /// two in step.
    fn declaration_attributes(statement: &Statement) -> Option<(&[Attribute], AttributeTarget)> {
        match &statement.node {
            StatementKind::Enum(_, _, _, _, _, attributes) => {
                Some((attributes, AttributeTarget::Enum))
            }
            StatementKind::Trait(_, _, _, _, _, attributes) => {
                Some((attributes, AttributeTarget::Trait))
            }
            StatementKind::FunctionDeclaration(decl) => {
                Some((&decl.attributes, AttributeTarget::Function))
            }
            StatementKind::Class(class_data) => {
                Some((&class_data.attributes, AttributeTarget::Class))
            }
            StatementKind::RuntimeFunctionDeclaration(.., attributes) => {
                Some((attributes, AttributeTarget::RuntimeFunction))
            }
            _ => None,
        }
    }

    /// Validates a declaration's attributes against the closed registry before
    /// the declaration itself is checked. Returns false when the declaration
    /// carries an invalid attribute and should not be checked further.
    fn check_declaration_attributes(&mut self, statement: &Statement) -> bool {
        let mut accepted = self.validate_statement_attributes(statement);

        // Class members, trait methods and enum methods are checked through
        // their type, not as top-level statements, so their attributes would
        // otherwise never be validated.
        let members: &[Statement] = if let StatementKind::Class(class_data) = &statement.node {
            &class_data.body
        } else if let StatementKind::Enum(_, _, _, methods, _, _) = &statement.node {
            methods
        } else if let StatementKind::Trait(_, _, _, methods, _, _) = &statement.node {
            methods
        } else {
            &[]
        };
        for member in members {
            accepted &= self.validate_statement_attributes(member);
        }

        accepted
    }

    /// Validates one declaration's own attributes, ignoring anything nested
    /// inside it. Returns false when a violation was reported.
    fn validate_statement_attributes(&mut self, statement: &Statement) -> bool {
        let Some((attributes, target)) = Self::declaration_attributes(statement) else {
            return true;
        };
        if attributes.is_empty() {
            return true;
        }

        let violations = crate::type_checker::attributes::validate_attributes(attributes, target);
        if !violations.is_empty() {
            for violation in violations {
                self.report_typed_error(violation);
            }
            return false;
        }

        self.report_deprecated_attribute_spellings(attributes);

        if let StatementKind::FunctionDeclaration(decl) = &statement.node {
            if !self.refuse_must_use_without_result(decl) {
                return false;
            }
            if !self.validate_test_function_signature(
                &decl.name,
                &decl.params,
                &decl.return_type,
                &decl.attributes,
            ) {
                return false;
            }
        }

        true
    }

    /// Warns for each attribute written in a spelling that is on its way out.
    /// The keyword and attribute spellings are otherwise interchangeable.
    fn report_deprecated_attribute_spellings(&mut self, attributes: &[Attribute]) {
        for attribute in attributes {
            if attribute.spelling != AttributeSpelling::DeprecatedKeyword {
                continue;
            }
            self.report_warning(
                DiagnosticCode::TypDeprecatedAttributeSpelling,
                "Deprecated Attribute Spelling".to_string(),
                format!(
                    "the `{}` keyword is deprecated; use `@{}` instead",
                    attribute.name, attribute.name
                ),
                attribute.span,
                Some(format!(
                    "Write `@{}` on the line above the declaration instead.",
                    attribute.name
                )),
            );
        }
    }

    /// Refuses `@must_use` on a function or method that declares no return
    /// type: a caller has no result to read. Returns false when it refused.
    fn refuse_must_use_without_result(&mut self, decl: &FunctionDeclarationData) -> bool {
        let Some(mark) = (decl.attributes.iter())
            .find(|attribute| attribute.name == crate::ast::MUST_USE_ATTRIBUTE)
        else {
            return true;
        };
        if decl.return_type.is_some() {
            return true;
        }
        self.report_typed_error(TypeError::new(
            TypeErrorKind::MustUseWithoutResult {
                function_name: decl.name.clone(),
            },
            mark.span,
        ));
        false
    }

    /// Validates the signature of a test function: must have no parameters
    /// (except implicit `self` in class methods) and no return type.
    /// Returns false if the signature is invalid, true otherwise.
    fn validate_test_function_signature(
        &mut self,
        function_name: &str,
        params: &[Parameter],
        return_type: &Option<Box<Expression>>,
        attributes: &[Attribute],
    ) -> bool {
        let Some(test_attribute) = attributes
            .iter()
            .find(|a| a.name == crate::ast::TEST_ATTRIBUTE)
        else {
            return true;
        };

        // A method's receiver is not something the runner could supply, so it
        // does not count against the zero-parameter rule.
        let takes_arguments = params.iter().any(|p| p.name != "self");

        let mut reasons = Vec::new();
        if takes_arguments {
            reasons.push("test functions must take zero parameters");
        }
        if return_type.is_some() {
            reasons.push("test functions must not declare a return type");
        }

        if reasons.is_empty() {
            return true;
        }

        self.report_typed_error(TypeError::new(
            TypeErrorKind::InvalidTestFunctionSignature {
                function_name: function_name.to_string(),
                reason: reasons.join(" and "),
            },
            test_attribute.span,
        ));
        false
    }

    /// Records a declaration marked `@deprecated("reason")` so its use sites can
    /// warn. `kind` selects the noun the warning uses.
    pub(crate) fn collect_deprecated_declaration(
        &mut self,
        name: &str,
        kind: DeprecatedKind,
        attributes: &[Attribute],
    ) {
        for attribute in attributes {
            if attribute.name == crate::ast::DEPRECATED_ATTRIBUTE {
                if let Some(reason) = &attribute.argument {
                    self.deprecated_declarations.insert(
                        name.to_string(),
                        Deprecation {
                            kind,
                            reason: reason.clone(),
                        },
                    );
                }
            }
        }
    }

    /// Emits the use-site warning if `name` denotes a `@deprecated` declaration.
    /// Shared by every use site so the wording and warning code stay in one
    /// place as more kinds gain deprecation hooks.
    pub(crate) fn warn_if_deprecated(&mut self, name: &str, span: Span) {
        let Some(deprecation) = self.deprecated_declarations.get(name) else {
            return;
        };
        let (title, message) = (
            deprecation.kind.warning_title(),
            format!(
                "{} '{}' is deprecated: {}",
                deprecation.kind.noun(),
                name,
                deprecation.reason
            ),
        );
        self.report_warning(
            DiagnosticCode::TypDeprecatedAttribute,
            title,
            message,
            span,
            None,
        );
    }

    /// Records a `@deprecated` type declaration under its declared name. A name
    /// expression that does not resolve to a type name belongs to a malformed
    /// declaration, which the declaration's own check reports.
    fn collect_deprecated_type(
        &mut self,
        name_expr: &Expression,
        kind: DeprecatedKind,
        attributes: &[Attribute],
    ) {
        let Ok(name) = self.extract_type_name(name_expr) else {
            return;
        };
        let name = name.to_string();
        self.collect_deprecated_declaration(&name, kind, attributes);
    }

    /// Checks a statement for type correctness.
    ///
    /// This method handles variable declarations, control flow, function declarations,
    /// and other statement types.
    pub(crate) fn check_statement(&mut self, statement: &Statement, context: &mut Context) {
        if !self.check_declaration_attributes(statement) {
            return;
        }
        let open_calls = self.open_generic_call_mark();
        self.check_statement_kind(statement, context);
        self.refuse_open_generic_calls_since(open_calls);
    }

    /// Check the function declaration `statement` makes, at the top level or
    /// in a body, noting a deprecation first.
    fn check_function_statement(
        &mut self,
        decl: &FunctionDeclarationData,
        statement: &Statement,
        context: &mut Context,
    ) {
        let span = statement.span;
        let nested = (context.scopes.len() > 1).then_some(statement.id);
        self.collect_deprecated_declaration(&decl.name, DeprecatedKind::Function, &decl.attributes);
        let declared = self.declared_in_module(&decl.name, nested);
        self.note_diverging_declaration(declared.clone(), &decl.attributes);
        self.note_exchanging_declaration(declared.clone(), &decl.attributes);
        self.note_must_use_declaration(declared, &decl.attributes);
        self.check_function_declaration(
            FunctionDeclarationInfo {
                name: &decl.name,
                generics: &decl.generics,
                params: &decl.params,
                return_type: &decl.return_type,
                body: decl.body.as_ref().map(|b| b.as_ref()),
                properties: &decl.properties,
                span,
                is_member: false,
                nested,
            },
            context,
        );
        self.refuse_diverges_on_finishing_body(decl, span);
        self.refuse_exchanges_on_other_signature(decl, span);
    }

    /// Refuses `@exchanges` on a function that does not take two `out`
    /// parameters of one type: a call of it is read as exchanging the two.
    fn refuse_exchanges_on_other_signature(&mut self, decl: &FunctionDeclarationData, span: Span) {
        if !crate::type_checker::attributes::has_attribute(
            &decl.attributes,
            crate::ast::EXCHANGES_ATTRIBUTE,
        ) {
            return;
        }
        let exchanges = match decl.params.as_slice() {
            [first, second] => first.is_out && second.is_out && first.typ.node == second.typ.node,
            _ => false,
        };
        if !exchanges {
            self.report_error_with_help(
                DiagnosticCode::TypFunctionSignature,
                format!(
                    "'{}' is marked `@exchanges`, so it must take two `out` parameters of one type",
                    decl.name
                ),
                span,
                "declare it `fn name<T>(a out T, b out T)`, or remove the mark".to_string(),
            );
        }
    }

    /// Refuses `@diverges` on a body that can return to its caller: a mark the
    /// body contradicts would let a value be read that never existed.
    fn refuse_diverges_on_finishing_body(&mut self, decl: &FunctionDeclarationData, span: Span) {
        if !crate::type_checker::attributes::has_attribute(
            &decl.attributes,
            crate::ast::DIVERGES_ATTRIBUTE,
        ) {
            return;
        }
        let Some(body) = decl.body.as_deref() else {
            return;
        };
        let never_finishes = self.check_returns(body) == ReturnStatus::Explicit;
        if !never_finishes || crate::type_checker::use_after_move::contains_return(body) {
            self.report_error_with_help(
                DiagnosticCode::TypFunctionSignature,
                format!(
                    "'{}' is marked `@diverges`, so its body must not finish",
                    decl.name
                ),
                span,
                "end every path with a call to another `@diverges` function, or remove the mark"
                    .to_string(),
            );
        }
    }

    /// Check a class declaration, noting a deprecation first.
    fn check_class_statement(&mut self, class_data: &ClassData, span: Span, context: &mut Context) {
        self.collect_deprecated_type(
            &class_data.name,
            DeprecatedKind::Class,
            &class_data.attributes,
        );
        self.check_class(class_data, context, span)
    }

    /// Refuse an enum, struct, class or trait declared inside a function body.
    ///
    /// A type is defined for the program only from the top level of a file;
    /// one declared in a body would be gone by the next statement, so it is
    /// refused at its declaration rather than reported later as undefined.
    /// Returns `true` when the declaration was refused.
    fn refuse_type_declared_in_function(
        &mut self,
        statement: &Statement,
        context: &Context,
    ) -> bool {
        if context.return_types.is_empty() {
            return false;
        }
        let Some(name) = self.declared_type_name(statement) else {
            return false;
        };
        self.report_error_with_help(
            DiagnosticCode::TypTypeDeclaredInFunction,
            format!(
                "type '{name}' is declared inside a function: types are declared at the top level of a file"
            ),
            statement.span,
            "move the declaration to the top level of the file, beside the function that uses it.".to_string(),
        );
        true
    }

    fn check_statement_kind(&mut self, statement: &Statement, context: &mut Context) {
        if self.refuse_type_declared_in_function(statement, context) {
            return;
        }
        match &statement.node {
            StatementKind::Variable(decls, vis) => {
                self.check_variable_declaration(decls, vis, context, statement.span)
            }
            StatementKind::Expression(expr) => self.check_expr_stmt(expr, context, statement.span),
            StatementKind::Block(stmts) => self.check_block(stmts, context),
            StatementKind::If(cond, then_block, else_block, _) => {
                self.check_if(cond, then_block, else_block, context)
            }
            StatementKind::While(cond, body, _) => {
                self.check_while(cond, body, context, statement.span)
            }
            StatementKind::For(decls, iterable, body) => {
                self.check_for_variable_names(decls, context);
                self.check_for(statement.id, decls, iterable, body, context)
            }
            StatementKind::Forall {
                device,
                vars,
                iterable,
                body,
            } => {
                self.check_loop_variable_names(vars, context);
                self.check_forall(device, vars, iterable, body, context, statement.span)
            }
            StatementKind::GpuFrame(decls, iterable, body) => {
                self.check_loop_variable_names(decls, context);
                self.check_gpu_frame(decls, iterable, body, context, statement.span)
            }
            StatementKind::GpuFrameBlock(block) => {
                self.check_gpu_frame_block(block, context, statement.span)
            }
            StatementKind::Break => self.check_break(context, statement.span),
            StatementKind::Continue => self.check_continue(context, statement.span),
            StatementKind::Return(expr) => self.check_return(expr, context, statement.span),
            StatementKind::FunctionDeclaration(decl) => {
                self.check_function_statement(decl, statement, context)
            }
            StatementKind::Struct(name, generics, fields, methods, vis, traits) => {
                self.check_struct(name, generics, fields, methods, vis, traits, context)
            }
            StatementKind::Enum(name, generics, variants, methods, vis, attributes) => {
                self.collect_deprecated_type(name, DeprecatedKind::Enum, attributes);
                let declaration = EnumDeclaration {
                    name,
                    generics,
                    variants,
                    methods,
                    attributes,
                    visibility: vis,
                };
                self.check_enum(declaration, context)
            }
            StatementKind::Class(class_data) => {
                self.check_class_statement(class_data, statement.span, context)
            }
            StatementKind::Trait(name, generics, parent_traits, body, visibility, attributes) => {
                self.check_trait(
                    TraitDeclaration {
                        name,
                        generics,
                        parent_traits,
                        body,
                        visibility,
                        attributes,
                        span: statement.span,
                    },
                    context,
                )
            }
            StatementKind::Type(exprs, visibility) => {
                self.check_type_statement(exprs, visibility, context)
            }
            StatementKind::RuntimeFunctionDeclaration(
                _runtime,
                name,
                generics,
                params,
                return_type_expr,
                attributes,
            ) => self.check_runtime_fn_decl(
                &runtime_effects::RuntimeDeclaration {
                    name,
                    generics: generics.as_deref(),
                    params,
                    return_type: return_type_expr.as_deref(),
                    attributes,
                    span: statement.span,
                },
                context,
            ),
            StatementKind::IntrinsicFunctionDeclaration(
                name,
                generics,
                params,
                return_type_expr,
                visibility,
            ) => self.check_intrinsic_fn_decl(
                name,
                generics,
                params,
                return_type_expr,
                visibility,
                context,
            ),
            StatementKind::Use(path_expr, alias) => {
                self.check_use(path_expr, alias, context);
            }
            StatementKind::Empty => {}
        }
    }

    fn check_expr_stmt(&mut self, expr: &Expression, context: &mut Context, span: Span) {
        // A match or a conditional standing alone whose value is not read is
        // a statement: its arms run for their effects and each discards its
        // own value, so they need not agree on a type.
        if matches!(
            expr.node,
            ExpressionKind::Match(..) | ExpressionKind::Conditional(..)
        ) && !context.reads_statement_value(&span)
        {
            context.unread_values.insert(expr.id);
        }
        // A tail value is the function's return value, so a literal it builds
        // is built at the declared return type, as after an explicit `return`,
        // and one a branch yields is built at the type declared for the whole
        // `if`. Any other statement's value goes to no place.
        let is_tail = context.must_use_exempt_spans.contains(&span);
        let declared = if is_tail {
            self.declared_return_literal(context)
        } else if context.read_value_spans.contains(&span) {
            context.declared_literal.clone()
        } else {
            None
        };
        let expr_type = self.infer_expression_at(expr, declared, context);
        // An assignment has no value, so standing alone it discards none.
        let stores_its_value = matches!(expr.node, ExpressionKind::Assignment(..));
        if is_tail {
            self.check_tail_expression_type(expr, &expr_type, context);
        } else if !stores_its_value {
            self.refuse_discarded_must_use(Some(expr), &expr_type, span);
        }
        self.check_gpu_discarded_expression(&expr_type, context, span);
    }

    /// Refuses, at `span`, discarding `value`, of type `ty`, where it must be
    /// used or device code cannot produce it, as a statement discarding it is.
    pub(crate) fn refuse_discarded_value(
        &mut self,
        value: Option<&Expression>,
        ty: &Type,
        context: &Context,
        span: Span,
    ) {
        self.refuse_discarded_must_use(value, ty, span);
        self.check_gpu_discarded_expression(ty, context, span);
    }

    /// The one answer to a value nobody reads, at `span`: one whose type is
    /// declared `@must_use` is refused, and otherwise a call, `value`, to a
    /// function or method declared `@must_use` is warned about. A value its
    /// type refuses gets no second report beside the refusal.
    pub(crate) fn refuse_discarded_must_use(
        &mut self,
        value: Option<&Expression>,
        ty: &Type,
        span: Span,
    ) {
        if let TypeKind::Custom(type_name, _) = &ty.kind {
            let must_use = matches!(
                self.type_table.global_type_definitions.get(type_name.as_str()),
                Some(TypeDefinition::Enum(def)) if def.must_use
            );
            if must_use {
                self.report_error(
                    DiagnosticCode::OwnUnusedValue,
                    format!("Unused value of type '{type_name}': this value must be used"),
                    span,
                );
                return;
            }
        }
        if matches!(ty.kind, TypeKind::Void | TypeKind::Error) {
            return;
        }
        if let Some(callee) = value.and_then(|value| self.must_use_callee(value)) {
            self.warn_ignored_result(&callee, span);
        }
    }

    /// Warns, at `span`, that the result of a call to `callee`, declared
    /// `@must_use`, is read by nobody.
    fn warn_ignored_result(&mut self, callee: &str, span: Span) {
        self.report_warning(
            DiagnosticCode::TypMustUseResultIgnored,
            "Result Ignored".to_string(),
            format!("the result of `{callee}` is ignored, but `{callee}` is marked `@must_use`"),
            span,
            Some(format!(
                "read the result of `{callee}`: test it with `if`, bind it with `let`, or return it"
            )),
        );
    }

    /// A tail expression is the enclosing function's implicit return value, so
    /// its type must satisfy the declared return type.
    ///
    /// This runs here, as the statement is visited, rather than in a pass over
    /// the body afterwards: a tail expression inside an `if` branch may read
    /// variables bound in that branch, and the branch scope is already closed
    /// by the time the body's statement list has been walked.
    fn check_tail_expression_type(
        &mut self,
        expr: &Expression,
        expr_type: &Type,
        context: &mut Context,
    ) {
        let Some(return_type) = context.return_types.last().cloned() else {
            return;
        };
        // A match that returns from every arm yields no value of its own.
        if matches!(return_type.kind, TypeKind::Void) || self.expression_never_ends(expr, false) {
            return;
        }
        if !matches!(expr_type.kind, TypeKind::Void) {
            self.demand_value(expr);
        }
        // A number written as the tail value takes the return type, as it
        // does after an explicit `return`.
        let expr_type = &self
            .build_at_declared(expr, expr_type, &return_type, context)
            .unwrap_or_else(|| expr_type.clone());
        // TODO: a block `match` carries no span of its own, nor does the one an
        // `if let` is read as, so one whose arms agree on a type the function
        // does not return, such as an `if let` ending a function on a call
        // that returns nothing with an `else` that returns, is refused at 1:1.
        // The parser has to give the expression the span it covers.
        if !self.accepts_value_at(&return_type, expr_type, Some(expr), context) {
            self.refuse_return_type(&return_type, expr_type, expr.span);
        }
    }

    /// Inside a `gpu fn`, an expression-statement whose value is discarded
    /// (e.g. `echo()` where `echo` returns `String`) must still produce a
    /// GPU-compatible type — otherwise the call would have to materialize a
    /// forbidden value at runtime. Variable bindings are validated elsewhere
    /// (see [`Self::check_gpu_variable_type`]).
    fn check_gpu_discarded_expression(&mut self, expr_type: &Type, context: &Context, span: Span) {
        if !context.in_gpu_function {
            return;
        }
        if matches!(expr_type.kind, TypeKind::Error) {
            return;
        }
        if self.holds_on_device(&expr_type.kind) {
            return;
        }
        self.report_error(DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "Discarded value of type '{}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may be produced inside {}",
                spelled(expr_type),
                context.device_code_name()
            ),
            span,
        );
    }

    fn check_runtime_fn_decl(
        &mut self,
        declaration: &runtime_effects::RuntimeDeclaration,
        context: &mut Context,
    ) {
        let (name, params) = (declaration.name, declaration.params);
        let func_type = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: declaration.generics.map(<[Expression]>::to_vec),
            params: params.to_vec(),
            return_type: declaration.return_type.cloned().map(Box::new),
        })));
        let info = SymbolInfo::new_runtime(func_type, self.modules.current_module.clone());
        self.note_diverging_declaration(self.declared_here(name), declaration.attributes);

        if context.scopes.len() == 1 {
            self.type_table
                .global_scope
                .insert(name.to_string(), info.clone());
        }

        context.define(name.to_string(), info);

        if let Some(generics) = declaration.generics {
            context.enter_scope();
            self.define_in_order(generics, context);
        }
        for param in params {
            self.resolve_type_expression(&param.typ, context);
        }
        if let Some(rt_expr) = declaration.return_type {
            self.resolve_type_expression(rt_expr, context);
        }
        if declaration.generics.is_some() {
            context.exit_scope();
        }
        self.check_runtime_effects(declaration);
    }

    fn check_intrinsic_fn_decl(
        &mut self,
        name: &str,
        generics: &Option<Vec<Expression>>,
        params: &[Parameter],
        return_type_expr: &Option<Box<Expression>>,
        visibility: &MemberVisibility,
        context: &mut Context,
    ) {
        let func_type = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: generics.clone(),
            params: params.to_vec(),
            return_type: return_type_expr.clone(),
        })));

        if context.scopes.len() == 1 {
            self.type_table.global_scope.insert(
                name.to_string(),
                SymbolInfo::new_intrinsic(
                    func_type.clone(),
                    visibility.clone(),
                    self.modules.current_module.clone(),
                ),
            );
        }

        context.define(
            name.to_string(),
            SymbolInfo::new_intrinsic(
                func_type,
                visibility.clone(),
                self.modules.current_module.clone(),
            ),
        );

        if let Some(gens) = generics {
            context.enter_scope();
            self.define_in_order(gens, context);
        }

        for param in params {
            self.resolve_type_expression(&param.typ, context);
        }

        if let Some(rt_expr) = return_type_expr {
            self.resolve_type_expression(rt_expr, context);
        }

        if generics.is_some() {
            context.exit_scope();
        }
    }

    /// Checks a `type` statement and registers what it declares. This is the
    /// authoritative registration: it reports every error the declaration has.
    pub(crate) fn check_type_statement(
        &mut self,
        exprs: &[Expression],
        _visibility: &MemberVisibility,
        context: &mut Context,
    ) {
        for expr in exprs {
            if let ExpressionKind::TypeDeclaration(name_expr, generics, kind, target_expr) =
                &expr.node
            {
                if let Ok(name) = self.extract_name(name_expr) {
                    if *kind == TypeDeclarationKind::None && target_expr.is_empty() {
                        self.report_error(DiagnosticCode::TypClassDefinition,
                            format!(
                                "Incomplete type declaration '{}'. Use 'is', 'extends', 'implements', or 'includes' to define the type.",
                                name
                            ),
                            expr.span,
                        );
                        continue;
                    }
                    let name = name.to_string();

                    match (kind, target_expr.as_slice()) {
                        (TypeDeclarationKind::Is, [target]) => {
                            self.check_type_alias(&name, generics, target, context)
                        }
                        (TypeDeclarationKind::Is, _) | (_, []) => {}
                        (_, targets) => self.check_type_hierarchy(&name, kind, targets, expr.span),
                    }
                }
            }
        }
    }

    /// Registers, ahead of the body pass, each alias in a `type` statement
    /// whose target already resolves.
    ///
    /// A class's method signatures are resolved while declarations are
    /// collected, so an alias written in one must be known by then. This runs
    /// once after type shells exist, which covers a target that is a builtin
    /// or a type declared anywhere in the module, and again as the statement
    /// is reached among the declarations, by which point the program's
    /// earlier `use` statements have brought in their types. A target that
    /// does not resolve yet is left alone, silently: registering it would fix
    /// an error type into every signature that spells the alias, and
    /// [`check_type_statement`] reports the error when the body pass reaches
    /// the statement.
    ///
    /// [`check_type_statement`]: Self::check_type_statement
    pub(crate) fn collect_type_aliases(&mut self, exprs: &[Expression], context: &mut Context) {
        for expr in exprs {
            let ExpressionKind::TypeDeclaration(name_expr, generics, kind, targets) = &expr.node
            else {
                continue;
            };
            let [target] = targets.as_slice() else {
                continue;
            };
            if *kind != TypeDeclarationKind::Is {
                continue;
            }
            let Ok(name) = self.extract_name(name_expr) else {
                continue;
            };
            let name = name.to_string();
            let kept = std::mem::take(&mut self.diagnostics);
            let suppressed = std::mem::replace(&mut self.suppress_diagnostics, false);
            let alias = self.alias_definition(generics, target, context);
            self.suppress_diagnostics = suppressed;
            let resolved = std::mem::replace(&mut self.diagnostics, kept).is_empty();
            if resolved {
                self.register_type_definition(name, TypeDefinition::Alias(alias));
            }
        }
    }

    fn check_type_alias(
        &mut self,
        name: &str,
        generics: &Option<Vec<Expression>>,
        target: &Expression,
        context: &mut Context,
    ) {
        let alias = self.alias_definition(generics, target, context);
        self.register_type_definition(name.to_string(), TypeDefinition::Alias(alias));
    }

    /// Resolves an alias's target, with its own type parameters in scope.
    fn alias_definition(
        &mut self,
        generics: &Option<Vec<Expression>>,
        target: &Expression,
        context: &mut Context,
    ) -> AliasDefinition {
        let generic_defs = self.extract_generic_defs(generics, context);

        if let Some(ref gens) = generics {
            context.enter_scope();
            self.define_generics(gens, context);
        }

        let target_type = self.resolve_bound_type(target, context);

        if generics.is_some() {
            context.exit_scope();
        }

        AliasDefinition {
            template: target_type,
            generics: generic_defs,
        }
    }

    fn extract_generic_defs(
        &mut self,
        generics: &Option<Vec<Expression>>,
        context: &mut Context,
    ) -> Option<Vec<GenericDefinition>> {
        if let Some(gens) = generics {
            let defs = self.extract_generic_definitions(gens, context);
            if defs.is_empty() {
                None
            } else {
                Some(defs)
            }
        } else {
            None
        }
    }

    fn check_type_hierarchy(
        &mut self,
        name: &str,
        kind: &TypeDeclarationKind,
        targets: &[Expression],
        span: Span,
    ) {
        if self.is_type_visible(name) {
            self.report_error(DiagnosticCode::TypTypeAlreadyDefined,
                format!(
                    "Type '{}' is already defined. Cannot use 'type' statement with '{}' on an existing type.",
                    name, kind
                ),
                span,
            );
            return;
        }
        let Some(targets) = self.declared_type_targets(targets) else {
            return;
        };
        self.register_type_definition(
            name.to_string(),
            TypeDefinition::Struct(StructDefinition {
                fields: vec![],
                generics: None,
                module: self.modules.current_module.clone(),
            }),
        );
        for (target_name, target_span) in targets {
            self.relate_declared_type(name, kind, target_name, target_span);
        }
    }

    /// The names a `type` declaration relates its type to, with where each
    /// is written. `None`, with the first unknown name reported, when one
    /// names no visible type.
    fn declared_type_targets(&mut self, targets: &[Expression]) -> Option<Vec<(String, Span)>> {
        let targets = targets
            .iter()
            .filter_map(|target| {
                let target_name = self.extract_type_name(target).ok()?;
                Some((target_name.to_string(), target.span))
            })
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return None;
        }
        if let Some((unknown, at)) = targets
            .iter()
            .find(|(target_name, _)| !self.is_type_visible(target_name))
        {
            self.report_error(
                DiagnosticCode::TypTypeNotFound,
                format!("Unknown type '{}' in type declaration", unknown),
                *at,
            );
            return None;
        }
        Some(targets)
    }

    /// Records that the type `name` declares stands in the relation `kind`
    /// to `target_name`.
    fn relate_declared_type(
        &mut self,
        name: &str,
        kind: &TypeDeclarationKind,
        target_name: String,
        target_span: Span,
    ) {
        // `type Z implements Named` declares a struct with no fields, and a
        // struct holds data only, so it implements no trait.
        if *kind == TypeDeclarationKind::Implements {
            self.report_error_with_help(
                DiagnosticCode::TypStructDefinition,
                format!(
                    "'{name}' cannot implement trait '{target_name}': a type declared with \
                     'type' is a struct, which holds data only"
                ),
                target_span,
                format!("declare '{name}' as a class to implement '{target_name}'"),
            );
        }
        let entry = self
            .type_table
            .hierarchy
            .entry(name.to_string())
            .or_default();
        match kind {
            TypeDeclarationKind::Extends => entry.extends = Some(target_name),
            TypeDeclarationKind::Implements => entry.implements.push(target_name),
            TypeDeclarationKind::Includes => entry.includes.push(target_name),
            TypeDeclarationKind::Is | TypeDeclarationKind::None => {}
        }
    }
}
