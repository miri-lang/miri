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
use crate::ast::gpu_wire::buffer_element_wire;
use crate::ast::gpu_writes::OutArgumentQuery;
use crate::ast::place_path::binding_name;
use crate::ast::statement::BindingResidency;
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::statements::constant_operators::{held_at, known, Folded, Unfolded};
use crate::type_checker::utils::{is_accelerable, resolve_element_type_kind, type_mentions_f16};
use crate::type_checker::TypeChecker;
use std::borrow::Cow;
use std::rc::Rc;

/// What to write instead of a binding that destructures a value that is not a
/// tuple.
const DESTRUCTURING_REPAIR: &str =
    "bind one name and read its parts: `let pair = …`, then `pair.0`";

impl TypeChecker {
    /// Whether a written type's arguments name the same parameters the
    /// initializer's do.
    ///
    /// Inside `fn f<T>`, `Tagged<T>` and `Tagged<int>` are different types: the
    /// body is compiled for whatever `T` turns out to be, and nothing makes
    /// that an `int`. The general rule treats an unconstrained parameter as
    /// matching anything, which is right where the parameter is the whole
    /// declared type — `var x T = a` takes whatever the body is instantiated
    /// at — and wrong one level in, where the two spellings have to agree.
    ///
    /// Only a parameter **the enclosing body declares** is held to this. A
    /// parameter name that resolves to nothing in scope is an inference slot
    /// the declaration is there to fill: `let r Result<int, bool> =
    /// Result.Ok(42)` infers `Result<int, E>`, because `Ok` pins one side only
    /// and the annotation is what settles the other.
    ///
    /// Only argument positions are compared, and only when both sides spell the
    /// same type with the same arity; anything else is left to the general
    /// rule, which already answers it.
    fn type_arguments_name_the_same_parameters(
        &self,
        declared: &Type,
        inferred: &Type,
        context: &Context,
    ) -> bool {
        let (
            TypeKind::Custom(declared_name, Some(declared_args)),
            TypeKind::Custom(inferred_name, Some(inferred_args)),
        ) = (&declared.kind, &inferred.kind)
        else {
            return true;
        };
        if declared_name != inferred_name || declared_args.len() != inferred_args.len() {
            return true;
        }
        declared_args
            .iter()
            .zip(inferred_args)
            .all(|(declared_arg, inferred_arg)| {
                Self::argument_parameters_agree(declared_arg, inferred_arg, context)
            })
    }

    /// Whether one written type argument may stand where the other is declared.
    ///
    /// A parameter the body declares agrees only with the same parameter by
    /// name. Anything else is left to the general rule.
    fn argument_parameters_agree(
        declared: &TypeArgument,
        inferred: &TypeArgument,
        context: &Context,
    ) -> bool {
        let Some(declared_param) = Self::declared_parameter_in_scope(declared, context) else {
            return true;
        };
        Self::written_parameter_name(inferred) == Some(declared_param)
    }

    /// The name of the enclosing body's type parameter a written argument is,
    /// or `None` when it names anything else.
    fn declared_parameter_in_scope<'e>(
        arg: &'e TypeArgument,
        context: &Context,
    ) -> Option<&'e str> {
        let name = Self::written_parameter_name(arg)?;
        matches!(
            context.resolve_type_definition(name),
            Some(crate::type_checker::context::TypeDefinition::Generic(_))
        )
        .then_some(name)
    }

    /// The name of the type parameter a written type argument is, or `None`
    /// when it names something else.
    fn written_parameter_name(arg: &TypeArgument) -> Option<&str> {
        let TypeArgKind::Type(ty, _) = &arg.node else {
            return None;
        };
        let TypeKind::Generic(name, _) = &ty.kind else {
            return None;
        };
        Some(name.as_str())
    }

    pub(crate) fn check_variable_declaration(
        &mut self,
        decls: &[VariableDeclaration],
        visibility: &MemberVisibility,
        context: &mut Context,
        span: Span,
    ) {
        // A statement binding one name owns its `let` keyword outright, so that
        // keyword can be rewritten for that binding alone. A statement binding
        // several shares one keyword between them and records none.
        let keyword_start = match decls {
            [_] => Some(span.start),
            _ => None,
        };
        for decl in decls {
            if decl.is_shared {
                self.validate_shared_variable(decl, context, span);
            }
            self.register_variable_decl(decl, visibility, context, span, keyword_start);
        }
    }

    fn validate_shared_variable(
        &mut self,
        decl: &VariableDeclaration,
        context: &mut Context,
        span: Span,
    ) {
        if !context.in_gpu_function {
            self.report_error(
                DiagnosticCode::TypSharedVariable,
                "Shared variables can only be declared inside 'gpu' functions".to_string(),
                span,
            );
        }

        if let Some(typ_expr) = &decl.typ {
            let resolved_type = self.resolve_type_expression(typ_expr, context);
            let is_array = matches!(&resolved_type.kind, TypeKind::Array(_, _))
                || matches!(&resolved_type.kind, TypeKind::Custom(n, Some(_)) if BuiltinCollectionKind::from_name(n) == Some(BuiltinCollectionKind::Array));
            if !is_array {
                self.report_error(
                    DiagnosticCode::TypSharedVariable,
                    format!(
                        "Shared variable '{}' must be an array, got {}",
                        decl.name,
                        spelled(&resolved_type)
                    ),
                    span,
                );
            }
        } else {
            self.report_error(
                DiagnosticCode::TypSharedVariable,
                format!("Shared variable '{}' must have an explicit type", decl.name),
                span,
            );
        }

        if decl.initializer.is_some() {
            self.report_error(
                DiagnosticCode::TypSharedVariable,
                format!("Shared variable '{}' cannot have an initializer", decl.name),
                span,
            );
        }
    }

    pub(crate) fn register_variable_decl(
        &mut self,
        decl: &VariableDeclaration,
        visibility: &MemberVisibility,
        context: &mut Context,
        span: Span,
        keyword_start: Option<usize>,
    ) {
        let inferred_type = self.determine_variable_type(decl, context, span);
        let inferred_type = self.destructured_type(decl, inferred_type, DESTRUCTURING_REPAIR);
        self.refuse_repeated_part(decl);
        self.hold_module_binding(decl, &inferred_type, span, context);
        self.record_classes_bound_in_body(&inferred_type, span, context);
        self.check_gpu_variable_type(&decl.name, &inferred_type, context, span);
        self.refuse_buffer_copy_in_kernel(decl, &inferred_type, context);
        if let (true, Some(type_expr)) = (context.in_gpu_function, &decl.typ) {
            self.reject_device_wide_integer(&inferred_type.kind, type_expr.span);
        }
        self.check_gpu_residency_type(decl, &inferred_type, context, span);
        self.check_host_f16(decl, &inferred_type, context, span);
        let is_mutable = matches!(
            decl.declaration_type,
            VariableDeclarationType::Mutable | VariableDeclarationType::Unmarked
        );
        let is_constant = matches!(decl.declaration_type, VariableDeclarationType::Constant);

        // A binding that cannot be reassigned holds one value for its whole
        // lifetime, so an initializer known at compile time is known at every
        // use site too. `var` is excluded: a later assignment would invalidate
        // the recorded value.
        let const_value = if is_mutable {
            None
        } else {
            decl.initializer
                .as_ref()
                .and_then(|init| self.constant_literal(init, &inferred_type.kind, context))
        };

        // A top-level binding is shadow-checked once, in the declaration-collection
        // pass. When the body pass revisits the same declaration it is a
        // re-registration of that hoisted binding, not a redeclaration, so the
        // shadow check is skipped to avoid a spurious "cannot shadow" against itself.
        let is_hoisted_top_level =
            context.scopes.len() == 1 && self.hoisted_top_level.contains(&decl.name);
        if !is_hoisted_top_level {
            self.check_declared_name(decl, (is_mutable, is_constant), context, span);
        }

        let aggregate_value = (decl.initializer.as_deref())
            .filter(|_| !is_mutable && const_value.is_none())
            .and_then(|init| self.aggregate_value(init, context));
        if is_constant && const_value.is_none() && aggregate_value.is_none() {
            self.refuse_const_without_value(decl, &inferred_type, span, context);
        }

        let mut info = SymbolInfo::new(
            inferred_type,
            is_mutable,
            is_constant,
            visibility.clone(),
            self.modules.current_module.clone(),
            const_value,
        );
        info.aggregate_value = aggregate_value.map(Rc::new);
        info.residency = decl.residency;
        info.declared_at = Some(decl.name_span)
            .filter(|name| !name.is_empty())
            .or(Some(span));
        // Only an immutable binding can be repaired into a mutable one. A
        // constant is a different declaration form, so rewriting `let` there
        // would not compile.
        if matches!(decl.declaration_type, VariableDeclarationType::Immutable) {
            info.declaration_keyword_start = keyword_start;
        }

        // Track whether this binding is at module scope (public API surface).
        let is_at_module_scope = context.scopes.len() == 1;
        info.module_scope = is_at_module_scope;
        if decl.typ.is_none() && !is_at_module_scope {
            info.inferred_from = decl.initializer.as_ref().map(|init| init.id);
        }
        info.untyped_constant =
            is_untyped_constant(decl, is_constant, info.value.as_ref(), context);
        if !is_mutable {
            info.loop_variable = self.destructured_loop_part(decl, context);
        }

        if is_at_module_scope {
            self.type_table
                .global_scope
                .insert(decl.name.clone(), info.clone());
        }
        context.define(decl.name.clone(), info);
        self.note_script_binding_value(decl, context);
    }

    /// The compile-time value of an immutable binding's initializer, shaped to
    /// the binding's type `kind`.
    ///
    /// An integer expression that folds, every operation in it computed at
    /// the type the checker gave it, becomes an integer of that type, or a
    /// float when the binding is a float. Otherwise the initializer must be a
    /// float, boolean or string literal, the name of a binding that already
    /// has a value, or an operator applied to such values that folds (float
    /// arithmetic at the width of `kind`, a bitwise operator, string
    /// concatenation or repetition, `not`, `and`, `or`, a comparison, a
    /// conditional). Anything else has no value until it runs, and yields
    /// `None`. A float value is the one `kind` holds: rounded to `f32` when
    /// `kind` is `f32`, whatever width the number was written or computed at.
    pub(crate) fn constant_literal(
        &self,
        init: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Option<Literal> {
        self.constant_fold(init, kind, context).ok()
    }

    /// [`Self::constant_literal`], saying why when there is no value: the
    /// program would stop computing it, or it is known only once the
    /// program runs.
    pub(crate) fn constant_fold(
        &self,
        init: &Expression,
        kind: &TypeKind,
        context: &Context,
    ) -> Folded {
        if let Some(value) = Self::try_eval_const_int_with_context(init, context) {
            // An operation that leaves the type it computes at stops the
            // program, so arithmetic holding one has no value.
            let computes = self
                .integer_within_types(init, context.is_device_code(), context)
                .is_some();
            if !computes {
                return Err(Unfolded::RefusedWhereWritten);
            }
            return known(integer_constant(kind, value));
        }
        if self.refused_as_overflow(init, context) {
            return Err(Unfolded::RefusedWhereWritten);
        }
        // The value is the one the binding's type holds, so a number written
        // wider than that type is rounded to it once, here, for every reader.
        let folded = match &init.node {
            ExpressionKind::Literal(
                literal @ (Literal::Float(_) | Literal::Boolean(_) | Literal::String(_)),
            ) => Ok(literal.clone()),
            ExpressionKind::Unary(op, operand) => self.folded_unary(*op, operand, kind, context),
            ExpressionKind::Binary(left, op, right) | ExpressionKind::Logical(left, op, right) => {
                self.folded_binary(left, *op, right, kind, context)
            }
            ExpressionKind::Conditional(then, condition, Some(otherwise), form) => {
                self.folded_conditional(then, condition, otherwise, form, kind, context)
            }
            ExpressionKind::Identifier(name, _) => {
                let info = known(context.resolve_info(name))?;
                if info.mutable && !info.is_constant {
                    return Err(Unfolded::NotConstant);
                }
                known(info.value.clone())
            }
            _ => Err(Unfolded::NotConstant),
        };
        folded.map(|value| held_at(kind, value))
    }

    /// Refuses a kernel-body binding initialized with a whole buffer (`var a =
    /// g`): a buffer lives in device storage, and a kernel cannot copy one into
    /// a local of its own. Reading its elements (`g[i]`) is what a kernel does,
    /// and an array the kernel declares itself is a copy the device makes.
    fn refuse_buffer_copy_in_kernel(
        &mut self,
        decl: &VariableDeclaration,
        inferred_type: &Type,
        context: &Context,
    ) {
        let Some(init) = decl.initializer.as_ref() else {
            return;
        };
        let copied = copied_array(init, inferred_type, &self.out_arguments, context);
        let Some(buffer) = copied.filter(|name| names_a_buffer(name, context)) else {
            return;
        };
        let (message, help) =
            buffer_copy_refusal(&buffer, Some(&decl.name), BufferCopyForm::Binding);
        self.report_error_with_help(
            DiagnosticCode::TarGpuResidencyViolation,
            message,
            init.span,
            help,
        );
    }

    /// Refuses a kernel-body assignment that copies a whole buffer, either
    /// from one (`a = g`) or into one (`g = a`, `g = [1.0, 2.0]`), for the
    /// reason a binding initialized with one is refused: a kernel cannot copy
    /// device storage, it reads and writes a buffer in place, element by
    /// element. An array the kernel declares itself lives in the kernel's own
    /// memory, and assigning one to another is a copy the device makes.
    pub(crate) fn refuse_buffer_assignment_in_kernel(
        &mut self,
        target: &LeftHandSideExpression,
        value: &Expression,
        types: (&Type, &Type),
        context: &Context,
    ) {
        let target = match target {
            LeftHandSideExpression::Identifier(target) | LeftHandSideExpression::Member(target) => {
                target
            }
            LeftHandSideExpression::Index(_) => return,
        };
        let outs: &dyn OutArgumentQuery = &self.out_arguments;
        let Some(into) = binding_name(target, &|member| outs.names_field_binding(member)) else {
            return;
        };
        let refusal = buffer_assignment_refusal(&into, value, types, (outs, context));
        let Some((message, help)) = refusal else {
            return;
        };
        self.report_error_with_help(
            DiagnosticCode::TarGpuResidencyViolation,
            message,
            value.span,
            help,
        );
    }

    pub(super) fn check_gpu_variable_type(
        &mut self,
        name: &str,
        inferred_type: &Type,
        context: &Context,
        span: Span,
    ) {
        if !context.in_gpu_function {
            return;
        }
        if crate::ast::types::is_unresolved(&inferred_type.kind) {
            return;
        }
        if self.holds_on_device(&inferred_type.kind) {
            return;
        }
        self.report_error(DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "Variable '{}' has type '{}' which is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may be used inside {}",
                name,
                spelled(inferred_type),
                context.device_code_name()
            ),
            span,
        );
    }

    /// Rejects a `gpu let` / `gpu var` binding whose type does not implement the
    /// `Accelerable` trait, and therefore cannot be made gpu-resident.
    ///
    /// Gating is by trait dispatch (see [`is_accelerable`]); host bindings are
    /// never constrained. Also validates literal array elements against i32 range.
    fn check_gpu_residency_type(
        &mut self,
        decl: &VariableDeclaration,
        inferred_type: &Type,
        context: &Context,
        span: Span,
    ) {
        if decl.residency != BindingResidency::Gpu {
            return;
        }
        if !self.refuse_unresident_type(inferred_type, span) {
            self.check_gpu_i32_range_literal(decl, inferred_type, context);
        }
    }

    /// Refuses `ty`, the type of a gpu-resident value written at `span`, when
    /// no device holds it: a buffer of a struct no buffer holds as its bytes,
    /// or a type that does not implement `Accelerable`. Answers whether it is
    /// refused: here, or where it is written when it did not resolve.
    ///
    /// A sized constructor whose zeroed elements are invalid asks it before
    /// refusing them ([`Self::refuse_unusable_array_element`]), so a buffer
    /// that could hold no such element is refused for that, as its literal is.
    pub(crate) fn refuse_unresident_type(&mut self, ty: &Type, span: Span) -> bool {
        // A type that did not resolve was refused where it is written; the
        // residency adds no second report for the same cause.
        if crate::ast::types::is_unresolved(&ty.kind) || self.refuse_unbuffered_struct(ty, span) {
            return true;
        }
        if self.holds_buffer_structs(ty) {
            return false;
        }
        let definitions = &self.type_table.global_type_definitions;
        if is_accelerable(&ty.kind, definitions) {
            return false;
        }
        let message =
            match crate::type_checker::utils::unaccelerable_struct_field(&ty.kind, definitions) {
                Some((field, field_ty)) => format!(
                    "'{}' is a struct whose field '{field}' has type '{}', which is \
                 not accelerable; a struct is gpu-resident when every field is accelerable.",
                    spelled(ty),
                    spelled(&field_ty)
                ),
                None => format!(
                    "'{}' does not implement 'Accelerable' and cannot be gpu-resident.",
                    spelled(ty)
                ),
            };
        self.report_error(DiagnosticCode::TarGpuTypeNotAccelerable, message, span);
        true
    }

    /// Rejects an `f16` value on the host path. `f16` is a GPU-only scalar with
    /// no Cranelift representation, so it is admitted only in a `gpu let`/`gpu
    /// var` binding (gpu-resident) or inside a `gpu fn` body (a kernel-body
    /// value). A plain host `let`/`var` carrying it — directly or as a
    /// collection element — is a compile error.
    fn check_host_f16(
        &mut self,
        decl: &VariableDeclaration,
        inferred_type: &Type,
        context: &Context,
        span: Span,
    ) {
        if decl.residency == BindingResidency::Gpu || context.in_gpu_function {
            return;
        }
        if !type_mentions_f16(&inferred_type.kind) {
            return;
        }
        self.report_error(DiagnosticCode::TarGpuParallelConstruct,
            format!(
                "'{}' uses 'f16', a GPU-only type with no host representation; use it inside a 'gpu' binding or a 'gpu fn'/'gpu forall'",
                spelled(inferred_type)
            ),
            span,
        );
    }

    /// Checks that a gpu-resident variable with a literal integer array initializer
    /// does not contain int (i64) values outside the i32 range.
    /// Non-literal arrays and non-integer element types pass silently.
    ///
    /// This check is a fail-fast path for provably constant array elements.
    /// Runtime expressions that compute out-of-range values are caught by the
    /// narrowing validation in the runtime during buffer upload.
    fn check_gpu_i32_range_literal(
        &mut self,
        decl: &VariableDeclaration,
        inferred_type: &Type,
        context: &Context,
    ) {
        let Some(init) = &decl.initializer else {
            return;
        };

        let inferred_elem_expr = match &inferred_type.kind {
            TypeKind::Array(elem_expr, _) => elem_expr.as_ref(),
            TypeKind::Custom(name, Some(args)) => {
                if BuiltinCollectionKind::from_name(name) != Some(BuiltinCollectionKind::Array) {
                    return;
                }
                if args.is_empty() {
                    return;
                }
                &args[0]
            }
            _ => return,
        };

        self.check_gpu_i32_range_array_expr(init, inferred_elem_expr, context);
    }

    /// Validates that a literal integer array expression does not contain values
    /// outside the 32-bit device lane a 64-bit element is narrowed into (the
    /// range the GPU wire format checks at upload). Used by both variable
    /// initializers and reassignments. Elements that are never narrowed and
    /// non-literal arrays pass silently.
    /// The elem_expr is a type expression (Expression with ExpressionKind::Type or Identifier).
    pub(crate) fn check_gpu_i32_range_array_expr(
        &mut self,
        expr: &Expression,
        elem_expr: &TypeArgument,
        context: &Context,
    ) {
        let ExpressionKind::Array(elements, _) = &expr.node else {
            return;
        };

        let Some(wire) =
            resolve_element_type_kind(elem_expr).and_then(|kind| buffer_element_wire(&kind))
        else {
            return;
        };
        let Some((min, max)) = wire.conversion.checked_range() else {
            return;
        };

        for (elem_idx, elem) in elements.iter().enumerate() {
            let Some(val) = Self::try_eval_const_int_with_context(elem, context) else {
                continue;
            };
            if val < min || val > max {
                self.report_error(
                    DiagnosticCode::TarGpuValueOutOfRange,
                    format!(
                        "Array element {} has value {} which exceeds {} range [{}, {}]; \
                        use Array<{}, N> for explicit 32-bit GPU storage",
                        elem_idx,
                        val,
                        wire.device.name(),
                        min,
                        max,
                        wire.device.name()
                    ),
                    elem.span,
                );
            }
        }
    }

    /// Refuses a declaration of `name` the shadowing rules forbid, and
    /// answers whether it did.
    pub(crate) fn check_shadowing(
        &mut self,
        name: &str,
        is_mutable: bool,
        is_constant: bool,
        context: &Context,
        span: Span,
    ) -> bool {
        // Find existing info in any scope
        let existing_info = context.resolve_info(name);

        // Rule 4: Constant shadowing is not allowed in any scope (declaring a NEW constant)
        if is_constant && existing_info.is_some() {
            self.report_error(
                DiagnosticCode::TypShadowingNotAllowed,
                format!(
                    "Cannot shadow existing variable/constant '{}' with a constant.",
                    name
                ),
                span,
            );
            return true;
        }

        // Rule 5: Cannot shadow an existing constant (declaring any variable shadowing a constant)
        if self.refuse_constant_shadowing(name, span, context) {
            return true;
        }

        // Check for same-scope shadowing rules
        if let Some(current_scope) = context.scopes.last() {
            if let Some(existing_info) = current_scope.get(name) {
                // Rule 2: var may not shadow in the same scope
                if is_mutable {
                    self.report_error(DiagnosticCode::TypShadowingNotAllowed,
                        format!("Variable '{}' is already defined in this scope. 'var' cannot shadow existing variables.", name),
                        span,
                    );
                    return true;
                }
                // Rule 3: switching let <-> var via shadowing in the same scope is not allowed
                // We already know new is not mutable (from Rule 2 check above), so new is 'let'.
                // If existing is 'var' (mutable), then we are switching var -> let, which is disallowed.
                else if existing_info.mutable {
                    self.report_error(DiagnosticCode::TypShadowingNotAllowed,
                        format!("Cannot shadow mutable variable '{}' with an immutable one in the same scope.", name),
                        span,
                    );
                    return true;
                }
                // Rule 1: let shadowing let is allowed (implicit else)
            }
        }
        false
    }

    /// Checks the name `decl` declares: the shadowing rules, then, for a
    /// value binding no shadowing rule refused, that it starts lower case.
    pub(crate) fn check_declared_name(
        &mut self,
        decl: &VariableDeclaration,
        (is_mutable, is_constant): (bool, bool),
        context: &Context,
        span: Span,
    ) {
        let reported = self.diagnostics.errors.len();
        let refused = self.check_shadowing(&decl.name, is_mutable, is_constant, context, span);
        let shadows_constant =
            !is_constant && (context.resolve_info(&decl.name)).is_some_and(|info| info.is_constant);
        if !refused && !is_constant {
            let name_span = Some(decl.name_span).filter(|name| !name.is_empty());
            self.refuse_upper_case_value_name(&decl.name, name_span.unwrap_or(span));
        }
        // A module-scope binding is read by every module that imports it,
        // which this check does not see.
        let renamed = shadows_constant || !refused;
        if renamed && context.scopes.len() > 1 {
            self.offer_binding_rename(reported, &decl.name, decl.name_span);
        }
    }

    /// Determines the type of a variable from its initializer and/or type annotation.
    ///
    /// When both are present, validates compatibility and returns the declared type.
    /// Warns when immutable variables are unnecessarily declared optional.
    /// The type of a binding a later store refined to `refined`: its
    /// initializer, inferred at `inferred`, is built at the refined type as it
    /// would be at a written one, so lowering sizes the binding to hold both.
    fn settle_refined_binding(
        &mut self,
        init: &Expression,
        refined: Type,
        inferred: Type,
        context: &mut Context,
    ) -> Type {
        if !self.accepts_value_at(&refined, &inferred, Some(init), context) {
            return inferred;
        }
        self.type_table.types.insert(init.id, refined.clone());
        refined
    }

    /// The type `decl` declares, which a literal initializer is built at, or
    /// `None` when it declares none. The declared type is resolved again,
    /// reporting nothing, where the binding is checked against it.
    fn declared_literal(&mut self, decl: &VariableDeclaration, context: &Context) -> Option<Type> {
        let type_expr = decl.typ.as_ref()?;
        let outer = std::mem::replace(&mut self.suppress_diagnostics, true);
        let declared = self.resolve_type_expression(type_expr, context);
        self.suppress_diagnostics = outer;
        Some(declared)
    }

    pub(crate) fn determine_variable_type(
        &mut self,
        decl: &VariableDeclaration,
        context: &mut Context,
        span: Span,
    ) -> Type {
        let inferred_type = if let Some(init) = &decl.initializer {
            // A gpu-resident initializer is checked against the device's scalar
            // widths: its values are uploaded to a buffer a kernel reads, so an
            // unconstrained float literal in it takes the device default, not
            // the host one.
            let outer_resident = context.in_gpu_resident_initializer;
            context.in_gpu_resident_initializer =
                outer_resident || decl.residency == BindingResidency::Gpu;
            let open_calls = self.open_generic_call_mark();
            let declared_literal = self.declared_literal(decl, context);
            self.note_stored_kernel_call(init, context);
            // A binding a use refined is built at the refined type, as it is
            // at a written one.
            let refined = (decl.typ.is_none())
                .then(|| self.refined_binding_type(init))
                .flatten();
            let built_at = declared_literal.or_else(|| refined.clone());
            let inferred = self.infer_expression_at(init, built_at, context);
            let reported = self.diagnostics.errors.len();
            self.demand_value(init);
            context.in_gpu_resident_initializer = outer_resident;
            // An initializer refused for reading an assignment's value leaves
            // the binding nothing to hold, so its uses are not refused again.
            if self.refused_assignment_read_since(reported)
                && matches!(inferred.kind, TypeKind::Void)
            {
                return make_type(TypeKind::Error);
            }
            // With no declared type, nothing is left to bind a call the
            // initializer leaves open; the binding takes the refusal rather
            // than a type spelled in the callee's own parameters.
            if decl.typ.is_none() && self.refuse_open_generic_calls_since(open_calls) {
                return make_type(TypeKind::Error);
            }
            if let Some(refined) = refined {
                return self.settle_refined_binding(init, refined, inferred, context);
            }
            inferred
        } else if let Some(type_expr) = &decl.typ {
            self.resolve_type_expression(type_expr, context)
        } else {
            self.report_error(
                DiagnosticCode::TypTypeInference,
                format!("Cannot infer type for variable '{}'", decl.name),
                span,
            );
            make_type(TypeKind::Error)
        };

        // If both type annotation and initializer exist, check compatibility
        if let (Some(type_expr), Some(init)) = (&decl.typ, &decl.initializer) {
            let declared_type = self.resolve_type_expression(type_expr, context);
            // The initializer is built at the declared type before the two are
            // compared — `let x f32 = 3.14` narrows rather than reporting an
            // f64 the source never asked for.
            let inferred_type = self
                .build_at_declared(init, &inferred_type, &declared_type, context)
                .unwrap_or(inferred_type);
            let accepted =
                self.accepts_value_at(&declared_type, &inferred_type, Some(init), context);
            let inferred_type = self.settled_value_type(init, inferred_type);
            if !accepted
                || !self.type_arguments_name_the_same_parameters(
                    &declared_type,
                    &inferred_type,
                    context,
                )
            {
                // Check for list literal compatibility (e.g. [1] -> [i16])
                let mut compatible = false;
                if let (TypeKind::List(target_inner), ExpressionKind::List(elements)) =
                    (&declared_type.kind, &init.node)
                {
                    if let Ok(target_inner_type) = self.extract_type_from_argument(target_inner) {
                        if self.is_integer(&target_inner_type) {
                            compatible =
                                self.check_integer_list_literal(elements, &target_inner_type);
                        }
                    }
                }

                if !compatible {
                    let message = format!(
                        "Type mismatch for variable '{}': expected {}, got {}",
                        decl.name,
                        spelled(&declared_type),
                        spelled(&inferred_type)
                    );
                    self.report_mismatch_at(message, init, (&declared_type, &inferred_type));
                }
            } else {
                // Check for warning: assigning non-optional to optional immutable variable
                if let TypeKind::Option(_) = &declared_type.kind {
                    if !matches!(
                        decl.declaration_type,
                        VariableDeclarationType::Mutable | VariableDeclarationType::Unmarked
                    ) {
                        // If inferred type is NOT optional (and not None), warn
                        // TODO: an optional function type (`let g fn()? = ...`)
                        // reaches here with a type expression whose span is
                        // empty, so the warning lands at 1:1 instead of on the
                        // binding; the parser should give that type its span.
                        if !matches!(inferred_type.kind, TypeKind::Option(_)) {
                            self.report_warning(
                                DiagnosticCode::TypUnnecessaryOptionalDeclaration,
                                "Unnecessary Optional Declaration".to_string(),
                                format!(
                                    "Unnecessary optional declaration for variable '{}'",
                                    decl.name
                                ),
                                type_expr.span,
                                Some(format!(
                                    "Variable '{}' is immutable and its initializer is not optional. Remove `?` from the type to simplify.",
                                    decl.name
                                )),
                            );
                        }
                    }
                }
            }
            return declared_type;
        }

        inferred_type
    }
}

/// The array binding a kernel copies whole when it stores `value`, of type
/// `value_type`, into a place of its own: `value` names an array, by its name
/// or as the field of a gpu-resident struct `outs` resolved, read in device
/// code.
fn copied_array<'e>(
    value: &'e Expression,
    value_type: &Type,
    outs: &dyn OutArgumentQuery,
    context: &Context,
) -> Option<Cow<'e, str>> {
    if !context.in_gpu_function {
        return None;
    }
    crate::ast::types::array_element_and_size(&value_type.kind)?;
    binding_name(value, &|member| outs.names_field_binding(member))
}

/// The message and the repair refusing a kernel's assignment of `value`, of
/// type `value_type`, to the binding `into`, of type `into_type`, when it
/// copies a whole buffer: `value` is one, or else `into` is one; `None` when
/// the assignment copies no buffer.
fn buffer_assignment_refusal(
    into: &str,
    value: &Expression,
    (into_type, value_type): (&Type, &Type),
    (outs, context): (&dyn OutArgumentQuery, &Context),
) -> Option<(String, String)> {
    let copied = copied_array(value, value_type, outs, context);
    if let Some(buffer) = copied.filter(|name| names_a_buffer(name, context)) {
        return Some(buffer_copy_refusal(
            &buffer,
            Some(into),
            BufferCopyForm::Assignment,
        ));
    }
    let is_array = |ty: &Type| crate::ast::types::array_element_and_size(&ty.kind).is_some();
    let writes_a_buffer = context.in_gpu_function
        && is_array(into_type)
        && is_array(value_type)
        && names_a_buffer(into, context);
    let source = binding_name(value, &|member| outs.names_field_binding(member));
    writes_a_buffer.then(|| buffer_copy_refusal(into, source.as_deref(), BufferCopyForm::Overwrite))
}

/// Whether `name` binds a buffer of the kernel being checked: a gpu-resident
/// binding a `forall` captures, or a parameter a `gpu fn` is handed, rather
/// than a local the kernel declares itself.
fn names_a_buffer(name: &str, context: &Context) -> bool {
    context.resolve_info(name).is_some_and(|info| {
        info.is_parameter
            || match info.residency {
                BindingResidency::Gpu => true,
                BindingResidency::Host => false,
            }
    })
}

/// How a kernel's store copies a whole buffer: out of it into a place of the
/// kernel's own, or into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BufferCopyForm {
    /// The copy initializes a binding (`let a = g`).
    Binding,
    /// The copy is assigned to a place that already holds a value (`a = g`).
    Assignment,
    /// A whole array is assigned to the buffer itself (`g = a`).
    Overwrite,
}

/// The message and the repair refusing a kernel's copy, written in `form`, of
/// a whole buffer: of `buffer` into `other`, the local the copy goes into, or
/// for `Overwrite`, into `buffer` from `other`, the binding the value is read
/// from. `None` stands for a local the kernel gives no name, or for a value
/// that is not a binding.
pub(crate) fn buffer_copy_refusal(
    buffer: &str,
    other: Option<&str>,
    form: BufferCopyForm,
) -> (String, String) {
    const REASON: &str =
        "a buffer lives in device storage, and a kernel reads and writes it in place";
    let message = match form {
        BufferCopyForm::Binding | BufferCopyForm::Assignment => format!(
            "a kernel cannot copy the buffer '{buffer}' into {}: {REASON}",
            other.map_or_else(|| "a local".to_string(), |name| format!("'{name}'"))
        ),
        BufferCopyForm::Overwrite => {
            format!("a kernel cannot assign a whole array to the buffer '{buffer}': {REASON}")
        }
    };
    let help = match (form, other) {
        (BufferCopyForm::Binding, _) => format!(
            "use '{buffer}' itself, or copy the element you need, e.g. `let x = {buffer}[i]`"
        ),
        (BufferCopyForm::Assignment, into) => format!(
            "assign it element by element, e.g. `{}[i] = {buffer}[i]`",
            into.unwrap_or("x")
        ),
        (BufferCopyForm::Overwrite, Some(source)) => {
            format!("assign it element by element, e.g. `{buffer}[i] = {source}[i]`")
        }
        (BufferCopyForm::Overwrite, None) => format!(
            "bind the value to a local array 'v' and assign it element by element, \
             e.g. `{buffer}[i] = v[i]`"
        ),
    };
    (message, help)
}

/// A folded integer `value` as a literal of the binding type `kind`: an integer
/// of that width, or a float when an integer was written for a float binding.
fn integer_constant(kind: &TypeKind, value: i128) -> Option<Literal> {
    if let Some(integer) = crate::ast::literal::IntegerLiteral::from_type_kind(kind, value) {
        return Some(Literal::Integer(integer));
    }
    match kind {
        TypeKind::Float | TypeKind::F64 => Some(Literal::Float(
            crate::ast::literal::FloatLiteral::F64((value as f64).to_bits()),
        )),
        TypeKind::F32 => Some(Literal::Float(crate::ast::literal::FloatLiteral::F32(
            (value as f32).to_bits(),
        ))),
        _ => None,
    }
}

/// Whether a binding names a number the way the literal it was written as
/// would, taking the width of each place it is used rather than one width at
/// declaration.
///
/// A `const` declared without a type always does. So does a `let` declared
/// without a type whose value is a number known at compile time and whose
/// initializer is written in the source: it can never be reassigned, so every
/// read of it is a read of that number. A value known at compile time that
/// has a width of its own, such as a declared `f64` a conditional folds to,
/// keeps that width. A `var` can be reassigned, so it takes its width once,
/// at declaration. A device-resident binding is uploaded at the width it was
/// declared with, so it does not adapt either.
fn is_untyped_constant(
    decl: &VariableDeclaration,
    is_constant: bool,
    value: Option<&Literal>,
    context: &Context,
) -> bool {
    if decl.typ.is_some() {
        return false;
    }
    let is_host_let = matches!(decl.declaration_type, VariableDeclarationType::Immutable)
        && decl.residency == BindingResidency::Host;
    let is_number = matches!(value, Some(Literal::Integer(_) | Literal::Float(_)));
    let is_written = (decl.initializer.as_deref()).is_some_and(|init| {
        crate::type_checker::source_arithmetic::is_written_in_source(init, context)
    });
    is_constant || (is_host_let && is_number && is_written)
}
