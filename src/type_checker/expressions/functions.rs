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

use crate::ast::factory::make_type;
use crate::ast::types::{Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::statements::ReturnStatus;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    pub(crate) fn infer_lambda(
        &mut self,
        lambda: &LambdaData,
        (expr_id, span): (usize, Span),
        context: &mut Context,
    ) -> Type {
        let LambdaData {
            generics,
            params,
            return_type: return_type_expr,
            body,
            ..
        } = lambda;
        let bound_to = (context.let_bound_lambda.take())
            .and_then(|(literal, name)| (literal == expr_id).then_some(name));
        let body_scope = context.enter_capturing_body();
        self.closure_scopes.insert(expr_id, body_scope);

        self.resolve_lambda_generics(generics, context);
        let expected_return_type = self.setup_return_type_context(return_type_expr, context);
        // A lambda returns at its own type, whatever the enclosing method does.
        let outer_returns_self = std::mem::replace(&mut context.returns_written_self, false);
        let old_loop_depth = context.loop_depth;
        context.loop_depth = 0;
        let old_gpu_for_depth = context.gpu_for_depth;
        context.gpu_for_depth = 0;

        let params = self.define_lambda_parameters(params, context);

        let declared =
            (expected_return_type.as_ref()).map(|ty| DeclaredReturn { ty, header: span });
        let implicit_return_type = self.infer_lambda_body(body, declared, context);
        let final_return_type_expr = self.finalize_lambda_return_type(
            return_type_expr,
            expected_return_type,
            implicit_return_type,
            body,
            context,
        );

        if return_type_expr.is_some() {
            context.return_types.pop();
            context.inferred_return_types.pop();
        }

        context.returns_written_self = outer_returns_self;
        context.loop_depth = old_loop_depth;
        context.gpu_for_depth = old_gpu_for_depth;
        if let Some(name) = bound_to {
            let declared = self.declared_in_module(&name, Some(expr_id));
            self.record_bound_lambda(declared, &lambda.params, body, context);
        }
        context.exit_capturing_body();

        make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: generics.clone(),
            params,
            return_type: final_return_type_expr,
        })))
    }

    fn resolve_lambda_generics(
        &mut self,
        generics: &Option<Vec<Expression>>,
        context: &mut Context,
    ) {
        if let Some(gens) = generics {
            self.define_generics(gens, context);
        }
    }

    fn setup_return_type_context(
        &mut self,
        return_type_expr: &Option<Box<Expression>>,
        context: &mut Context,
    ) -> Option<Type> {
        let expected_return_type = return_type_expr
            .as_ref()
            .map(|rt_expr| self.resolve_type_expression(rt_expr, context));

        if let Some(rt) = &expected_return_type {
            context.return_types.push(rt.clone());
            context.inferred_return_types.push(None);
        } else {
            context.return_types.push(make_type(TypeKind::Void));
            context.inferred_return_types.push(Some(Vec::new()));
        }

        expected_return_type
    }

    /// Defines each parameter in the lambda's scope, writable when it is
    /// declared `out`, and returns the parameters as the lambda's type
    /// carries them: each type resolved, so later stages read one spelling of
    /// every type (an optional written `Option<T>` is `T?`) rather than
    /// resolving the written one again.
    fn define_lambda_parameters(
        &mut self,
        params: &[Parameter],
        context: &mut Context,
    ) -> Vec<Parameter> {
        params
            .iter()
            .map(|param| {
                let param_type = self.resolve_type_expression(&param.typ, context);
                let info = SymbolInfo::new(
                    param_type.clone(),
                    param.is_out,
                    false,
                    MemberVisibility::Public,
                    self.modules.current_module.clone(),
                    None,
                );
                let info = SymbolInfo {
                    is_parameter: true,
                    declared_at: Some(param.name_span).filter(|name| !name.is_empty()),
                    ..info
                };
                self.check_lambda_parameter_name(param, context);
                context.define(param.name.clone(), info);
                Parameter {
                    typ: Box::new(self.resolved_type_expression(&param.typ, param_type)),
                    ..param.clone()
                }
            })
            .collect()
    }

    /// Whether the lambda `expr`, written without a return type and inferred
    /// as `actual`, may be stored where `expected`, a function returning
    /// nothing or an optional one, is declared — and, when it may, record it
    /// as returning nothing. `None` when `expr` is no such lambda, or would
    /// not fit `expected` even returning nothing.
    ///
    /// A lambda written without a return type takes it from its body, and a
    /// slot whose calls read no result leaves it none to take: the value the
    /// body ends on is discarded, as an expression statement's value is, and
    /// refused as one is when its type must be used.
    pub(crate) fn lambda_result_discarded_at(
        &mut self,
        expected: &Type,
        actual: &Type,
        expr: &Expression,
        context: &Context,
    ) -> Option<bool> {
        let ExpressionKind::Lambda(lambda) = &expr.node else {
            return None;
        };
        let slot = match &expected.kind {
            TypeKind::Option(held) => &held.kind,
            other => other,
        };
        let (TypeKind::Function(wanted), TypeKind::Function(own)) = (slot, &actual.kind) else {
            return None;
        };
        let discarded_result = self.function_result(own);
        if lambda.return_type.is_some()
            || !matches!(self.function_result(wanted).kind, TypeKind::Void)
            || matches!(discarded_result.kind, TypeKind::Void)
        {
            return None;
        }
        let returning_nothing = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            return_type: Some(Box::new(
                self.create_type_expression(make_type(TypeKind::Void)),
            )),
            ..(**own).clone()
        })));
        if !self.are_compatible(expected, &returning_nothing, context) {
            return None;
        }
        let tail = lambda_tail_expression(&lambda.body);
        let tail_span = tail.map_or(expr.span, |tail| tail.span);
        self.refuse_discarded_must_use(tail, &discarded_result, tail_span);
        self.type_table.types.insert(expr.id, returning_nothing);
        self.settle_value_at(expr, expected, context);
        Some(true)
    }

    /// The type a call through a function of type `function` gives back;
    /// `void` when it states none.
    fn function_result(&self, function: &FunctionTypeData) -> Type {
        (function.return_type.as_deref())
            .and_then(|written| self.extract_type_from_expression(written).ok())
            .unwrap_or_else(|| make_type(TypeKind::Void))
    }

    /// The type expression for `resolved`, at the span `written` was spelled at.
    fn resolved_type_expression(&self, written: &Expression, resolved: Type) -> Expression {
        let mut expression = self.create_type_expression(resolved);
        expression.span = written.span;
        expression
    }

    /// The type a lambda's body ends on, or `None` where it ends on a
    /// statement whose values were each checked against the return type the
    /// lambda declares, where they stand. Such a body some path of which ends
    /// on no value is refused as a named function's is, with "Missing return
    /// statement" at the lambda.
    fn infer_lambda_body(
        &mut self,
        body: &Statement,
        declared: Option<DeclaredReturn<'_>>,
        context: &mut Context,
    ) -> Option<Type> {
        let declared_type = declared.map(|declared| declared.ty);
        let ty = match &body.node {
            StatementKind::Block(stmts) => {
                let Some((tail, leading)) = stmts.split_last() else {
                    return Some(make_type(TypeKind::Void));
                };
                context.enter_scope();
                for stmt in leading {
                    self.check_statement(stmt, context);
                }
                let ty = self.infer_lambda_tail(tail, declared_type, context);
                self.exit_block_scope(context);
                ty
            }
            StatementKind::Expression(expr) => Some(self.infer_trailing_expression(expr, context)),
            _ => self.infer_lambda_tail(body, declared_type, context),
        };
        if let (None, Some(declared)) = (&ty, declared) {
            if self.check_returns(body) == ReturnStatus::None {
                self.report_error(
                    DiagnosticCode::TypFunctionSignature,
                    "Missing return statement".to_string(),
                    declared.header,
                );
            }
        }
        ty
    }

    /// The type the last statement of a lambda's block gives it. A trailing
    /// expression is the value returned. Where a return type is declared,
    /// any other statement (an `if` whose branches end on values) is checked
    /// as a named function's last statement is: each value it ends on is
    /// held at the declared type and refused, where it cannot be, at its own
    /// span, and the answer is `None`.
    fn infer_lambda_tail(
        &mut self,
        tail: &Statement,
        declared: Option<&Type>,
        context: &mut Context,
    ) -> Option<Type> {
        if let StatementKind::Expression(expr) = &tail.node {
            return Some(self.infer_trailing_expression(expr, context));
        }
        let Some(declared) = declared.filter(|ty| !matches!(ty.kind, TypeKind::Void)) else {
            self.check_statement(tail, context);
            return Some(make_type(TypeKind::Void));
        };
        self.check_statement_with_tail_exemptions(tail, context);
        self.width_tail_literals(declared, declared, tail, context);
        None
    }

    /// The type a lambda's trailing expression gives it: the expression's own
    /// type, except that an assignment has no value — `fn()` ending in `n =
    /// 5` returns nothing, and one declaring a return type is refused for
    /// reading the assignment's value. It is the value returned, so a
    /// literal it builds is built at the declared return type.
    fn infer_trailing_expression(&mut self, expr: &Expression, context: &mut Context) -> Type {
        let declared = self.declared_return_literal(context);
        let returns_a_value =
            (declared.as_ref()).is_some_and(|d| !matches!(d.kind, TypeKind::Void));
        let ty = self.infer_expression_at(expr, declared, context);
        if matches!(expr.node, ExpressionKind::Assignment(..)) {
            if !returns_a_value {
                return make_type(TypeKind::Void);
            }
            // Refused here, and typed as stored so the declared return type
            // is not refused a second time.
            self.demand_value(expr);
            return ty;
        }
        if !matches!(ty.kind, TypeKind::Void) {
            self.demand_value(expr);
        }
        ty
    }

    fn finalize_lambda_return_type(
        &mut self,
        return_type_expr: &Option<Box<Expression>>,
        expected_return_type: Option<Type>,
        implicit_return_type: Option<Type>,
        body: &Statement,
        context: &mut Context,
    ) -> Option<Box<Expression>> {
        if let Some(expected) = expected_return_type {
            // A body whose last statement was checked where its values stand
            // has nothing left to check against the declared type.
            if let Some(implicit) = &implicit_return_type {
                self.validate_explicit_return_type(&expected, implicit, body, context);
            }
            return_type_expr
                .as_ref()
                .map(|written| Box::new(self.resolved_type_expression(written, expected)))
        } else {
            let collected_returns = context
                .inferred_return_types
                .pop()
                .unwrap_or_else(|| Some(Vec::new()))
                .unwrap_or_default();
            context.return_types.pop();

            let implicit = implicit_return_type.unwrap_or_else(|| make_type(TypeKind::Void));
            let candidate = self.unify_inferred_returns(implicit, collected_returns, context);
            Some(Box::new(self.create_type_expression(candidate)))
        }
    }

    fn validate_explicit_return_type(
        &mut self,
        expected: &Type,
        implicit_return_type: &Type,
        body: &Statement,
        context: &mut Context,
    ) {
        let is_void_implicit = matches!(implicit_return_type.kind, TypeKind::Void);
        let is_void_expected = matches!(expected.kind, TypeKind::Void);
        let is_error = matches!(expected.kind, TypeKind::Error)
            || matches!(implicit_return_type.kind, TypeKind::Error);

        if is_error {
            return;
        }
        let implicit_return_type =
            &self.width_tail_literals(expected, implicit_return_type, body, context);

        // TODO: an indented body carries no span of its own, so `body.span` puts
        // both refusals below at 1:1: a lambda declared to return `int` whose
        // indented body ends on a call returning nothing. They should point at
        // the body's last expression, which `lambda_tail_expression` names.
        if !is_void_expected && is_void_implicit {
            let ends_with_return = self.body_ends_with_return(body)
                || self.check_returns(body)
                    == crate::type_checker::statements::ReturnStatus::Explicit;
            if !ends_with_return {
                self.refuse_return_type(expected, implicit_return_type, body.span);
            }
        } else if matches!(expected.kind, TypeKind::Void) {
        } else if self.accepts_value_at(
            expected,
            implicit_return_type,
            lambda_tail_expression(body),
            context,
        ) {
            // The value the body ends on is returned at the declared type,
            // which converts an instance returned as a trait, and binds a
            // generic call it ends on that its arguments left open.
            self.record_trait_conversion(expected, implicit_return_type, body.span, context);
        } else {
            self.refuse_return_type(expected, implicit_return_type, body.span);
        }
    }

    /// Give each literal a function body ends on the declared return type's
    /// width, and answer the implicit return type that leaves.
    ///
    /// A tail expression is the value returned, written into a slot of the
    /// declared type exactly as an explicit `return` writes it, so its literals
    /// take that width the same way.
    pub(crate) fn width_tail_literals(
        &mut self,
        expected: &Type,
        implicit_return_type: &Type,
        body: &Statement,
        context: &Context,
    ) -> Type {
        let mut tails = Vec::new();
        crate::type_checker::statements::returns::collect_tail_statements(body, &mut tails);
        let mut widened = None;
        for tail in tails {
            let StatementKind::Expression(expr) = &tail.node else {
                continue;
            };
            let Some(inferred) = self.type_table.types.get(&expr.id).cloned() else {
                continue;
            };
            widened = self
                .build_at_declared(expr, &inferred, expected, context)
                .or(widened);
        }
        widened.unwrap_or_else(|| implicit_return_type.clone())
    }

    fn body_ends_with_return(&self, body: &Statement) -> bool {
        match &body.node {
            StatementKind::Block(stmts) => {
                if let Some(last) = stmts.last() {
                    matches!(last.node, StatementKind::Return(_))
                } else {
                    false
                }
            }
            StatementKind::Return(_) => true,
            _ => false,
        }
    }

    fn unify_inferred_returns(
        &mut self,
        mut candidate: Type,
        collected_returns: Vec<(Type, Span)>,
        context: &mut Context,
    ) -> Type {
        for (ret_ty, ret_span) in collected_returns {
            if matches!(candidate.kind, TypeKind::Void) {
                candidate = ret_ty;
            } else if !matches!(ret_ty.kind, TypeKind::Void) {
                if !self.are_compatible(&candidate, &ret_ty, context) {
                    self.report_error(
                        DiagnosticCode::TypClassInheritance,
                        format!(
                            "Incompatible return types in lambda: {} and {}",
                            spelled(&candidate),
                            spelled(&ret_ty)
                        ),
                        ret_span,
                    );
                }
            } else {
                self.report_error(
                    DiagnosticCode::TypClassInheritance,
                    format!(
                        "Incompatible return types in lambda: {} and {}",
                        spelled(&candidate),
                        spelled(&ret_ty)
                    ),
                    ret_span,
                );
            }
        }
        candidate
    }
}

/// The expression a lambda's body ends on, which is the value it returns: the
/// body itself, or the last statement of a block when that is an expression.
fn lambda_tail_expression(body: &Statement) -> Option<&Expression> {
    match &body.node {
        StatementKind::Expression(expr) => Some(expr),
        StatementKind::Block(statements) => match &statements.last()?.node {
            StatementKind::Expression(expr) => Some(expr),
            _ => None,
        },
        _ => None,
    }
}

/// The return type a lambda declares, and the lambda's own span, where a
/// body that ends on no value is refused.
#[derive(Clone, Copy)]
struct DeclaredReturn<'t> {
    ty: &'t Type,
    header: Span,
}
