// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression type inference for the type checker.
//!
//! This module implements type inference for all expression kinds in Miri.
//! The main entry point is [`TypeChecker::infer_expression`], which dispatches
//! to specialized inference methods based on the expression kind.
//!
//! # Supported Expressions
//!
//! ## Literals
//! - Integer, float, string, boolean, and none literals
//!
//! ## Operators
//! - Binary: arithmetic (`+`, `-`, `*`, `/`, `%`), comparison (`<`, `>`, `==`, etc.)
//! - Logical: `and`, `or`
//! - Unary: `-`, `+`, `not`, `~`, `await`
//!
//! ## Collections
//! - Lists: `[1, 2, 3]` → `List<int>`
//! - Maps: `{"a": 1}` → `Map<string, int>`
//! - Sets: `{1, 2, 3}` → `Set<int>`
//! - Tuples: `(1, "a")` → `(int, string)`
//! - Ranges: `1..10` → `Range<int>`
//!
//! ## Access
//! - Member access: `obj.field`
//! - Index access: `list[0]`, `map["key"]`
//!
//! ## Functions
//! - Function calls with generic type inference
//! - Lambda expressions with type inference
//! - Method calls on objects
//!
//! ## Control Flow
//! - Conditional expressions: `x if cond else y`
//! - Match expressions with pattern matching
//!
//! ## Types
//! - Struct instantiation: `Point { x: 1, y: 2 }`
//! - Enum variant construction: `Ok(value)`, `Err(error)`
//! - Generic type instantiation

use crate::ast::factory as ast_factory;
use crate::ast::factory::make_type;
use crate::ast::type_arguments::{rewritten, written_argument, TypeArgKind, ValueArg};
use crate::ast::types::{Type, TypeDeclarationKind, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, TypeDefinition};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::branch_values::BranchValue;
use crate::type_checker::expressions::identifiers::bare_result_type;
use crate::type_checker::TypeChecker;
use std::collections::HashMap;

impl TypeChecker {
    pub(crate) fn infer_enum_value(
        &mut self,
        name: &Expression,
        values: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Type {
        if let ExpressionKind::Identifier(id_name, _) = &name.node {
            if let Some(result_ty) = self.try_builtin_result_variant(id_name, values, span, context)
            {
                return result_ty;
            }
        }

        if let ExpressionKind::Member(enum_name_expr, variant_name_expr) = &name.node {
            if let Some(result_ty) =
                self.try_user_enum_variant(enum_name_expr, variant_name_expr, values, span, context)
            {
                return result_ty;
            }
        }

        ast_factory::make_type(TypeKind::Error)
    }

    fn try_builtin_result_variant(
        &mut self,
        id_name: &str,
        values: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        match id_name {
            "Ok" => {
                if values.len() != 1 {
                    self.report_error(
                        DiagnosticCode::TypArgumentCountMismatch,
                        "Ok expects exactly 1 argument".to_string(),
                        span,
                    );
                    return Some(ast_factory::make_type(TypeKind::Error));
                }
                let val_type = self.infer_expression(&values[0], context);
                Some(bare_result_type(Some(val_type), None))
            }
            "Err" => {
                if values.len() != 1 {
                    self.report_error(
                        DiagnosticCode::TypArgumentCountMismatch,
                        "Err expects exactly 1 argument".to_string(),
                        span,
                    );
                    return Some(ast_factory::make_type(TypeKind::Error));
                }
                let val_type = self.infer_expression(&values[0], context);
                Some(bare_result_type(None, Some(val_type)))
            }
            _ => None,
        }
    }

    fn try_user_enum_variant(
        &mut self,
        enum_name_expr: &Expression,
        variant_name_expr: &Expression,
        values: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        if let (
            ExpressionKind::Identifier(enum_name, _),
            ExpressionKind::Identifier(variant_name, _),
        ) = (&enum_name_expr.node, &variant_name_expr.node)
        {
            let enum_def_opt = self.resolve_visible_type(enum_name, context).cloned();
            if let Some(TypeDefinition::Enum(enum_def)) = enum_def_opt {
                return self.validate_and_construct_enum_variant(
                    enum_name,
                    variant_name,
                    &enum_def,
                    values,
                    span,
                    context,
                );
            } else {
                self.report_error(
                    DiagnosticCode::TypEnumDefinition,
                    format!(
                        "'{}' is not an Enum",
                        crate::type_checker::diagnostics::shown_type_name(enum_name)
                    ),
                    span,
                );
                return Some(ast_factory::make_type(TypeKind::Error));
            }
        }
        None
    }

    fn validate_and_construct_enum_variant(
        &mut self,
        enum_name: &str,
        variant_name: &str,
        enum_def: &crate::type_checker::context::EnumDefinition,
        values: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Option<Type> {
        let Some(variant_types) = enum_def.variants.get(variant_name) else {
            self.report_error(
                DiagnosticCode::TypEnumVariant,
                format!(
                    "Enum '{}' has no variant '{}'",
                    crate::type_checker::diagnostics::shown_type_name(enum_name),
                    variant_name
                ),
                span,
            );
            return Some(ast_factory::make_type(TypeKind::Error));
        };

        if enum_def.has_unresolved_payload(variant_name) {
            return Some(ast_factory::make_type(TypeKind::Error));
        }

        if values.len() != variant_types.len() {
            self.report_error(
                DiagnosticCode::TypEnumVariant,
                format!(
                    "Enum variant '{}.{}' expects {} arguments, got {}",
                    enum_name,
                    variant_name,
                    variant_types.len(),
                    values.len()
                ),
                span,
            );
            return Some(ast_factory::make_type(TypeKind::Error));
        }

        let generic_mapping = self.build_enum_generic_mapping(
            enum_def,
            variant_types,
            values,
            enum_name,
            variant_name,
            span,
            context,
        );

        if enum_def.generics.is_some() && !generic_mapping.is_empty() {
            self.validate_generic_enum_args(
                enum_name,
                variant_name,
                variant_types,
                values,
                &generic_mapping,
                context,
            );
        }

        let generic_args = self.build_enum_variant_generic_args(enum_def, &generic_mapping);

        Some(ast_factory::make_type(TypeKind::Custom(
            enum_name.to_string(),
            generic_args,
        )))
    }

    /// Builds the generic type arguments for an enum variant.
    fn build_enum_variant_generic_args(
        &mut self,
        enum_def: &crate::type_checker::context::EnumDefinition,
        generic_mapping: &HashMap<String, Type>,
    ) -> Option<Vec<TypeArgument>> {
        enum_def.generics.as_ref().map(|generics| {
            generics
                .iter()
                .map(|g| {
                    let ty = generic_mapping
                        .get(&g.name)
                        .cloned()
                        .unwrap_or_else(|| ast_factory::make_type(TypeKind::Error));
                    self.create_type_argument(ty)
                })
                .collect()
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_enum_generic_mapping(
        &mut self,
        enum_def: &crate::type_checker::context::EnumDefinition,
        variant_types: &[Type],
        values: &[Expression],
        enum_name: &str,
        variant_name: &str,
        _span: Span,
        context: &mut Context,
    ) -> HashMap<String, Type> {
        if let Some(ref generics) = enum_def.generics {
            let mut mapping = HashMap::new();
            for (val, var_type) in values.iter().zip(variant_types.iter()) {
                let val_type = self.infer_expression(val, context);
                if let TypeKind::Generic(name, _) = &var_type.kind {
                    mapping.insert(name.clone(), val_type);
                }
            }
            for g in generics {
                mapping.entry(g.name.clone()).or_insert_with(|| {
                    ast_factory::make_type(TypeKind::Generic(
                        g.name.clone(),
                        crate::ast::bounds::Bounds::none(),
                    ))
                });
            }
            mapping
        } else {
            for (val, var_type) in values.iter().zip(variant_types.iter()) {
                let val_type = self.infer_expression(val, context);
                if !self.are_compatible(&val_type, var_type, context) {
                    self.report_error(
                        DiagnosticCode::TypEnumVariant,
                        format!(
                            "Type mismatch in enum variant '{}.{}': expected {}, got {}",
                            enum_name,
                            variant_name,
                            spelled(var_type),
                            spelled(&val_type)
                        ),
                        val.span,
                    );
                }
            }
            HashMap::new()
        }
    }

    fn validate_generic_enum_args(
        &mut self,
        enum_name: &str,
        variant_name: &str,
        variant_types: &[Type],
        values: &[Expression],
        generic_mapping: &HashMap<String, Type>,
        context: &mut Context,
    ) {
        for (val, var_type) in values.iter().zip(variant_types.iter()) {
            let val_type = self.infer_expression(val, context);
            let substituted = self.substitute_type(var_type, generic_mapping);
            if !self.are_compatible(&val_type, &substituted, context) {
                self.report_error(
                    DiagnosticCode::TypEnumVariant,
                    format!(
                        "Type mismatch in enum variant '{}.{}': expected {}, got {}",
                        enum_name,
                        variant_name,
                        spelled(&substituted),
                        spelled(&val_type)
                    ),
                    val.span,
                );
            }
        }
    }

    pub(crate) fn infer_generic_instantiation(
        &mut self,
        expr: &Expression,
        generics: &Option<Vec<Expression>>,
        kind: &TypeDeclarationKind,
        targets: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Type {
        if *kind == TypeDeclarationKind::None && targets.is_empty() {
            if let Some(args) = generics {
                let expr_type = self.infer_expression(expr, context);
                match expr_type.kind {
                    // A generic function written with its type arguments but not
                    // called is still a value no call instantiates.
                    TypeKind::Error => return expr_type,
                    TypeKind::Function(func_data) if func_data.generics.is_some() => {
                        return self.instantiate_generic_function(&func_data, args, span, context);
                    }
                    TypeKind::Meta(inner) => {
                        return self.instantiate_generic_type(&inner, args, span, context);
                    }
                    _ => {
                        self.report_error(
                            DiagnosticCode::TypGenericTypeStructure,
                            "Expected generic function or type".to_string(),
                            span,
                        );
                        return make_type(TypeKind::Error);
                    }
                }
            }
        }
        make_type(TypeKind::Error)
    }

    /// Instantiate generic parameters for a generic function
    fn instantiate_generic_function(
        &mut self,
        func_data: &crate::ast::types::FunctionTypeData,
        args: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Type {
        let Some(params) = func_data.generics.as_ref() else {
            return make_type(TypeKind::Error);
        };
        let func_params = &func_data.params;
        let ret = &func_data.return_type;
        let mut mapping = HashMap::new();

        if params.len() != args.len() {
            self.report_error(
                DiagnosticCode::TypGenericArgumentCount,
                "Generic argument count mismatch".to_string(),
                span,
            );
            return make_type(TypeKind::Error);
        }

        for (i, param) in params.iter().enumerate() {
            if let ExpressionKind::GenericType(name_expr, _, _) = &param.node {
                if let ExpressionKind::Identifier(name, _) = &name_expr.node {
                    let arg_type = self.resolve_type_expression(&args[i], context);
                    mapping.insert(name.clone(), arg_type);
                }
            }
        }

        let mut new_params = Vec::with_capacity(func_params.len());
        for p in func_params {
            let p_type = self
                .extract_type_from_expression(&p.typ)
                .unwrap_or(make_type(TypeKind::Error));
            let new_p_type = self.substitute_type(&p_type, &mapping);
            new_params.push(Parameter {
                name_span: Default::default(),
                name: p.name.clone(),
                typ: Box::new(self.create_type_expression(new_p_type)),
                guard: p.guard.clone(),
                default_value: p.default_value.clone(),
                is_out: p.is_out,
                residency: p.residency,
            });
        }

        let new_ret = if let Some(r) = ret {
            let r_type = self
                .extract_type_from_expression(r)
                .unwrap_or(make_type(TypeKind::Error));
            let new_r_type = self.substitute_type(&r_type, &mapping);
            Some(Box::new(self.create_type_expression(new_r_type)))
        } else {
            None
        };

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: None,
            params: new_params,
            return_type: new_ret,
        })))
    }

    /// Instantiate generic arguments for a custom type (Meta type)
    fn instantiate_generic_type(
        &mut self,
        inner: &Type,
        args: &[Expression],
        span: Span,
        context: &mut Context,
    ) -> Type {
        if let TypeKind::Custom(name, _) = &inner.kind {
            let resolved_args: Vec<TypeArgument> = args
                .iter()
                .map(|arg| {
                    // A constant value argument (`Array<float, SIZE>`,
                    // `Array<T, W * W>`) folds to its value so the downstream
                    // sized-constructor const-eval sees an integer instead of
                    // an unknown type name. A value argument counts what an
                    // instance holds, so one that is not positive is refused.
                    if let Some(value) = TypeChecker::try_eval_declared_const_int(arg, context) {
                        let folded =
                            IdNode::new(arg.id, TypeArgKind::Value(ValueArg::Int(value)), arg.span);
                        if value <= 0 {
                            self.report_non_positive_value_argument(name, &folded, value);
                        }
                        return folded;
                    }
                    // Type generics resolve through the normal `Type → Type`
                    // pipeline; value generics carry through as written.
                    // Routing a value through `resolve_type_argument` would
                    // report "Expected type expression" and collapse the slot
                    // to `Error`, which then propagates into every field
                    // substitution downstream.
                    match written_argument(arg.clone()) {
                        Ok(written)
                            if self.refuse_binding_in_value_argument(name, &written, context) =>
                        {
                            self.create_type_argument(Self::error_type())
                        }
                        Ok(written) if self.extract_type_from_argument(&written).is_ok() => {
                            let ty = self.resolve_type_argument(&written, context);
                            Self::resolved_type_argument(ty, written.span)
                        }
                        Ok(written) => self.value_argument(name, &written, context),
                        Err(refused) => {
                            let text = crate::ast::formatter::expression_text(&refused);
                            self.report_non_constant_value_argument(
                                name,
                                &text,
                                refused.span,
                                context,
                            );
                            self.create_type_argument(Self::error_type())
                        }
                    }
                })
                .collect();
            self.refuse_unmatchable_collection_argument(name, &resolved_args, args, span, context);
            make_type(TypeKind::Meta(Box::new(make_type(TypeKind::Custom(
                name.clone(),
                Some(resolved_args),
            )))))
        } else {
            self.report_error(
                DiagnosticCode::TypGenericTypeStructure,
                "Expected generic type".to_string(),
                span,
            );
            make_type(TypeKind::Error)
        }
    }

    /// The value argument `arg` of `class`, folded to its integer when it
    /// has one and otherwise with every named constant replaced by its value.
    /// An integer written past the signed 128-bit range, a value that is not
    /// positive and an operand that is not a compile-time constant are
    /// reported where `arg` is written.
    pub(crate) fn value_argument(
        &mut self,
        class: &str,
        arg: &TypeArgument,
        context: &Context,
    ) -> TypeArgument {
        if let Some(written) = crate::ast::type_arguments::out_of_range_value(arg) {
            self.report_value_argument_out_of_range(class, &written.to_string(), arg.span);
            return self.create_type_argument(Self::error_type());
        }
        if let Some(value) = Self::try_eval_const_argument(arg, Some(context)) {
            let folded = rewritten(arg, TypeArgKind::Value(ValueArg::Int(value)));
            if value <= 0 {
                self.report_non_positive_value_argument(class, &folded, value);
            }
            return folded;
        }
        if crate::type_checker::generics::names_a_refused_constant(arg, context) {
            return self.create_type_argument(Self::error_type());
        }
        let inlined = crate::type_checker::generics::inline_value_constants(arg, context);
        if let Some(operand) =
            crate::type_checker::generics::non_constant_value_operand(&inlined, context)
        {
            self.report_non_constant_value_argument(class, &operand, arg.span, context);
        }
        inlined
    }

    pub(crate) fn infer_statement_type(&mut self, stmt: &Statement, context: &mut Context) -> Type {
        match &stmt.node {
            StatementKind::Expression(expr) => self.infer_expression(expr, context),
            StatementKind::Block(stmts) => {
                context.enter_scope();
                let mut last_type = make_type(TypeKind::Void);
                for (i, s) in stmts.iter().enumerate() {
                    if i == stmts.len() - 1 {
                        last_type = self.infer_statement_type(s, context);
                    } else {
                        self.check_statement(s, context);
                    }
                }
                self.exit_block_scope(context);
                last_type
            }
            StatementKind::If(cond, then_block, else_block @ Some(_), _) => {
                // An `if` ending an arm of a match nobody reads is a statement.
                if context.unread_values.remove(&stmt.id) {
                    self.check_if(cond, then_block, else_block, context);
                    return make_type(TypeKind::Void);
                }
                self.infer_if_statement_value(cond, then_block, else_block, context)
            }
            _ => {
                self.check_statement(stmt, context);
                make_type(TypeKind::Void)
            }
        }
    }

    /// The type of an `if` with an `else` that stands where a value is
    /// expected, as the last statement of a match arm's block: the type both
    /// branches agree on, as for the conditional expression. It is checked as
    /// any `if` statement is, then each branch is typed by the expressions it
    /// yields; a branch that cannot finish supplies no value and constrains
    /// nothing.
    fn infer_if_statement_value(
        &mut self,
        cond: &Expression,
        then_block: &Statement,
        else_block: &Option<Box<Statement>>,
        context: &mut Context,
    ) -> Type {
        let both: Vec<&Statement> = std::iter::once(then_block)
            .chain(else_block.as_deref())
            .collect();
        let newly_read = mark_branch_values_read(&both, context);
        self.check_if(cond, then_block, else_block, context);
        for span in &newly_read {
            context.read_value_spans.remove(span);
        }
        let branches: Vec<BranchValue<'_>> = (both.iter().copied())
            .filter(|branch| !self.statement_never_finishes(branch))
            .map(|branch| BranchValue::of_statement(branch, self.yielded_type(branch)))
            .collect();
        if branches.is_empty() {
            return make_type(TypeKind::Void);
        }
        self.join_branches(
            branches,
            |expected, actual| {
                format!(
                    "the branches of this `if` must have the same type: expected {}, got {}",
                    expected, actual
                )
            },
            context,
        )
    }

    /// The type a statement already checked yields: its expression's, its
    /// last statement's for a block, and the joined type of an `if` with an
    /// `else`, which was recorded on each expression its branches yield. An
    /// assignment performs a write and yields nothing a reader could take.
    fn yielded_type(&self, stmt: &Statement) -> Type {
        let typed = yielded_expressions(stmt)
            .into_iter()
            .filter(|expr| !matches!(expr.node, ExpressionKind::Assignment(..)))
            .find_map(|expr| self.get_type(expr.id).cloned());
        typed.unwrap_or_else(|| make_type(TypeKind::Void))
    }
}

/// Marks the expression statements `branches` yield their values through as
/// read, so a match among them is checked as a value, and returns the spans
/// marked here rather than by an enclosing branch.
fn mark_branch_values_read(branches: &[&Statement], context: &mut Context) -> Vec<Span> {
    let mut tails = Vec::new();
    for branch in branches {
        crate::type_checker::statements::returns::collect_tail_expression_spans(branch, &mut tails);
    }
    tails
        .into_iter()
        .filter(|span| context.read_value_spans.insert(*span))
        .collect()
}

/// Every expression `stmt` yields its value through when it stands where a
/// value is expected: an expression statement's own, a block's last
/// statement's, and those of both branches of an `if` with an `else`. Empty
/// when it yields none.
pub(crate) fn yielded_expressions(stmt: &Statement) -> Vec<&Expression> {
    match &stmt.node {
        StatementKind::If(_, then_block, Some(else_block), _) => {
            let mut found = yielded_expressions(then_block);
            found.extend(yielded_expressions(else_block));
            found
        }
        StatementKind::Block(stmts) => stmts.last().map_or_else(Vec::new, yielded_expressions),
        StatementKind::Expression(_) => yielded_expression(stmt).into_iter().collect(),
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Variable(..)
        | StatementKind::If(_, _, None, _)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(..)
        | StatementKind::FunctionDeclaration(..)
        | StatementKind::Return(..)
        | StatementKind::Use(..)
        | StatementKind::Type(..)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(..)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => Vec::new(),
    }
}

/// Where the value `stmt` yields is written: the expression it yields, else
/// the last statement it ends on, which carries a span of its own when a block
/// does not.
pub(crate) fn yielded_span(stmt: &Statement) -> crate::error::syntax::Span {
    if let Some(expr) = yielded_expression(stmt) {
        return expr.span;
    }
    if let StatementKind::Block(stmts) = &stmt.node {
        return stmts.last().map_or(stmt.span, yielded_span);
    }
    stmt.span
}

/// The expression `stmt` yields its value through when it stands where a value
/// is expected — a match arm's body, a block's last statement — or `None` when
/// it yields none.
///
/// This names the expression [`TypeChecker::infer_statement_type`] types the
/// statement by: an expression statement is its own value, and a block is the
/// value of its last statement.
pub(crate) fn yielded_expression(stmt: &Statement) -> Option<&Expression> {
    match &stmt.node {
        StatementKind::Expression(expr) => Some(expr),
        StatementKind::Block(stmts) => stmts.last().and_then(yielded_expression),
        StatementKind::Empty
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::Variable(..)
        | StatementKind::If(..)
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(..)
        | StatementKind::FunctionDeclaration(..)
        | StatementKind::Return(..)
        | StatementKind::Use(..)
        | StatementKind::Type(..)
        | StatementKind::Enum(..)
        | StatementKind::Struct(..)
        | StatementKind::Class(..)
        | StatementKind::Trait(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => None,
    }
}
