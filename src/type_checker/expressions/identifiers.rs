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
use crate::ast::types::{Type, TypeKind, GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::diagnostics::RepairRequest;
use crate::error::foreign_syntax::ForeignForm;
use crate::error::format::find_best_match;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo, TypeDefinition};
use crate::type_checker::lent_methods::spells_a_parameter;
use crate::type_checker::statements::script_bindings::ScriptBindingUse;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// Infers the type of an identifier reference.
    ///
    /// Handles special identifiers (`None`, `Ok`, `Err`, `self`), scope lookup,
    /// visibility checking, and linear type consumption tracking. A reference
    /// that resolves to a `runtime` or `intrinsic` declaration is recorded
    /// under `expr_id`.
    pub(crate) fn infer_identifier(
        &mut self,
        name: &str,
        span: Span,
        expr_id: usize,
        context: &mut Context,
    ) -> Type {
        // A built-in dispatched by name (`length`, `dot`, `atomic_add`, …) is
        // only a placeholder for a call shape; a function or binding the
        // program declares under that name is the one it means.
        let builtin = self.try_builtin_identifier(name).filter(|ty| {
            !matches!(ty.kind, TypeKind::Meta(_))
                || self.resolve_value_name(name, context).is_none()
        });
        if let Some(ty) = builtin {
            if self.is_uncalled_present_variant(name, &ty, expr_id) {
                if let Some(optional) = self.optional_enum().map(|o| o.name.clone()) {
                    self.report_variant_used_as_value(&optional, name, span);
                }
                return ast_factory::make_type(TypeKind::Error);
            }
            self.record_builtin_constructor(name, &ty, expr_id);
            return ty;
        }

        self.record_capture(name, expr_id, context);

        if name == GPU_CONTEXT_DEPRECATED_IDENT && context.in_gpu_function {
            self.report_gpu_context_deprecation(span);
        }

        if name == "self" {
            return self.infer_self(span, context);
        }

        if let Some(ty) = self.try_variable_lookup(name, span, expr_id, context) {
            self.record_type_named_by(expr_id, &ty);
            return ty;
        }

        if let Some(ty) = self.try_type_constructor(name) {
            self.record_type_named_by(expr_id, &ty);
            return ty;
        }

        // A generic parameter read as a value is a value-generic parameter —
        // the `Size` of `Array<T, Size>` — which each instance fixes to an
        // integer. A type parameter read this way has no value, which the
        // instance's lowering reports, since only it knows which was bound.
        if matches!(
            context.resolve_type_definition(name),
            Some(crate::type_checker::context::TypeDefinition::Generic(_))
        ) {
            return ast_factory::make_type(TypeKind::Int);
        }

        if let Some(ty) = self.try_class_member_suggestion(name, span, context) {
            return ty;
        }

        if self.modules.is_kept_private_elsewhere(name) {
            self.report_error(
                DiagnosticCode::TypNameNotVisible,
                format!("Type '{name}' is not visible"),
                span,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        if !self.note_script_binding_use(name, span, ScriptBindingUse::Read, context) {
            self.report_undefined_identifier_error(name, span, context);
        }
        ast_factory::make_type(TypeKind::Error)
    }

    /// Records the mention under `expr_id` as a capture when the body being
    /// checked captures the binding `name`, with the source a diagnostic
    /// about it is to carry.
    fn record_capture(&mut self, name: &str, expr_id: usize, context: &Context) {
        if let Some(binding) = context.captured_binding(name) {
            let source = self.modules.current_source_override.as_ref();
            self.captured_mentions.record(expr_id, binding, source);
        }
    }

    fn report_gpu_context_deprecation(&mut self, span: Span) {
        self.report_warning(
            DiagnosticCode::NamDeprecatedKernelContextIdentifier,
            "Deprecated Kernel Context Identifier".to_string(),
            format!(
                "`{}` is deprecated; use `{}` instead",
                GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT
            ),
            span,
            Some(format!(
                "Rename `{}` to `{}`. The alias is removed one release after this.",
                GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT
            )),
        );
    }

    /// Whether `name` is one of the builtin variant constructors (`Some`, `Ok`,
    /// `Err`), each a call whose result holds its argument.
    // TODO: `Some` is matched by name here, not through the enum marked
    // `@optional`. The escape analysis and the use-after-move check ask this
    // with only the type definitions in hand, and none of them records the
    // marker; deciding it through the declaration needs the marked enum's
    // present variant handed to those analyses.
    pub(crate) fn is_builtin_variant_constructor(name: &str) -> bool {
        matches!(name, "Some" | "Ok" | "Err")
    }

    fn try_builtin_identifier(&self, name: &str) -> Option<Type> {
        if let Some(optional) = self.optional_variant_identifier(name) {
            return Some(optional);
        }
        match name {
            "Ok" => Some(self.make_ok_type()),
            "Err" => Some(self.make_err_type()),
            // Vector-only builtins are placeholders; dispatch happens in infer_call_dispatch.
            // Exclude "mix" — it has an existing meaning (scalar math function imported from system.math).
            // Keep "length" since there is no scalar length() function, only Array.length() method.
            "dot" | "length" | "normalize" | "cross" | "reflect" => Some(ast_factory::make_type(
                TypeKind::Meta(Box::new(ast_factory::make_type(TypeKind::Void))),
            )),
            // Atomic operations are placeholders; dispatch happens in try_lower_atomic_builtin.
            name if crate::gpu_target::GpuAtomicOp::from_builtin_name(name).is_some() => {
                Some(ast_factory::make_type(TypeKind::Meta(Box::new(
                    ast_factory::make_type(TypeKind::Void),
                ))))
            }
            _ => None,
        }
    }

    /// Record the built-in `name`, typed `ty` at `expr_id`, as a variant
    /// constructor when it is a function (`Some`, `Ok`, `Err`), and the
    /// optional's present variant as the variant it builds.
    fn record_builtin_constructor(&mut self, name: &str, ty: &Type, expr_id: usize) {
        if !matches!(ty.kind, TypeKind::Function(_)) {
            return;
        }
        self.fn_analysis
            .callee_kinds
            .insert(expr_id, crate::type_checker::CalleeKind::VariantConstructor);
        let Some(optional) = self.optional_enum() else {
            return;
        };
        if optional.present_variant == name {
            let resolved = (optional.name.clone(), name.to_string());
            self.fn_analysis.variant_callees.insert(expr_id, resolved);
        }
    }

    /// Whether `name`, typed `ty` at `expr_id`, is the optional's present
    /// variant written bare and read without being called.
    fn is_uncalled_present_variant(&self, name: &str, ty: &Type, expr_id: usize) -> bool {
        matches!(ty.kind, TypeKind::Function(_))
            && self.callee_expr_id != Some(expr_id)
            && self
                .optional_enum()
                .is_some_and(|optional| optional.present_variant == name)
    }

    /// The type of a variant of the enum marked `@optional` written bare: the
    /// absent one is the placeholder `T?` whose payload the place it flows
    /// into supplies, the present one a constructor from its payload to `T?`.
    fn optional_variant_identifier(&self, name: &str) -> Option<Type> {
        let optional = self.optional_enum()?;
        if name == optional.absent_variant {
            return Some(ast_factory::make_type(TypeKind::Option(Box::new(
                ast_factory::make_type(TypeKind::Void),
            ))));
        }
        (name == optional.present_variant).then(|| self.make_some_type())
    }

    fn make_some_type(&self) -> Type {
        let t_param = ast_factory::make_type(TypeKind::Generic(
            "T".to_string(),
            crate::ast::bounds::Bounds::none(),
        ));
        let t_expr = ast_factory::type_expr_non_null(t_param.clone());
        let return_type = ast_factory::make_type(TypeKind::Option(Box::new(t_param)));

        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: Some(vec![t_expr.clone()]),
            params: vec![Parameter {
                name_span: Default::default(),
                name: "value".to_string(),
                typ: Box::new(t_expr),
                guard: None,
                default_value: None,
                is_out: false,
                residency: None,
            }],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(return_type))),
        })))
    }

    fn make_ok_type(&self) -> Type {
        let t_param = ast_factory::make_type(TypeKind::Generic(
            "T".to_string(),
            crate::ast::bounds::Bounds::none(),
        ));
        let t_expr = ast_factory::type_expr_non_null(t_param.clone());
        let return_type = bare_result_type(Some(t_param), None);

        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: Some(vec![t_expr.clone()]),
            params: vec![Parameter {
                name_span: Default::default(),
                name: "value".to_string(),
                typ: Box::new(t_expr),
                guard: None,
                default_value: None,
                is_out: false,
                residency: None,
            }],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(return_type))),
        })))
    }

    fn make_err_type(&self) -> Type {
        let e_param = ast_factory::make_type(TypeKind::Generic(
            "E".to_string(),
            crate::ast::bounds::Bounds::none(),
        ));
        let e_expr = ast_factory::type_expr_non_null(e_param.clone());
        let return_type = bare_result_type(None, Some(e_param));

        ast_factory::make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: Some(vec![e_expr.clone()]),
            params: vec![Parameter {
                name_span: Default::default(),
                name: "error".to_string(),
                typ: Box::new(e_expr),
                guard: None,
                default_value: None,
                is_out: false,
                residency: None,
            }],
            return_type: Some(Box::new(ast_factory::type_expr_non_null(return_type))),
        })))
    }

    /// Records the expression `expr_id`, a mention of the binding `info`
    /// describes, as a mention of the loop element or the receiver a write
    /// through it lands in: a `for` loop's immutable binding or a part of
    /// one, or a payload slot over a place inside a loop's element or
    /// reached from `self`. A mention of a slot over a place reached from a
    /// `var`, an `out` parameter or `self` is recorded with the expression
    /// it matched, whose place it names.
    fn record_place_mention(&mut self, expr_id: usize, info: &SymbolInfo) {
        if let Some(variable) = info.loop_place_variable() {
            self.loops.mentions.record(expr_id, variable);
        }
        if info.is_receiver_slot() {
            self.receiver_slots.record(expr_id);
        }
        if let Some(subject) = info.slot_subject() {
            self.loops.places.record_slot_mention(expr_id, subject);
        }
    }

    /// Records the mention `expr_id` of `info` when it is a lent parameter,
    /// with the body it is in where the parameter's type spells one of that
    /// body's type parameters.
    fn record_lent_mention(&mut self, expr_id: usize, info: &SymbolInfo, context: &Context) {
        let body = spells_a_parameter(&info.ty)
            .then(|| self.current_body(context))
            .flatten();
        let source = self.modules.current_source_override.as_ref();
        (self.lent_mentions).record((expr_id, info), source, body);
    }

    /// Records the constant `info` a body declares, which the mention `expr_id`
    /// reads by `name` from a kernel, a closure or a nested function: that code
    /// holds no local for it, so it reads the value it is declared with. A
    /// function returning one literal is known by that value too, but its name
    /// means the function.
    fn note_outer_constant(
        &mut self,
        expr_id: usize,
        name: &str,
        info: &SymbolInfo,
        context: &Context,
    ) {
        let is_outer = context.in_gpu_function || context.captured_binding(name).is_some();
        let is_const = info.is_constant && info.declares_function.is_none();
        if is_outer && is_const && !info.module_scope {
            (self.fn_analysis.kernel_constants).insert(expr_id, info.clone());
        }
    }

    fn try_variable_lookup(
        &mut self,
        name: &str,
        span: Span,
        expr_id: usize,
        context: &mut Context,
    ) -> Option<Type> {
        let info_opt = self.resolve_value_name(name, context).cloned();
        if info_opt.as_ref().is_some_and(declares_type_parameters)
            && self.callee_expr_id != Some(expr_id)
        {
            self.refuse_generic_function_value(name, span);
            return Some(ast_factory::make_type(TypeKind::Error));
        }

        if let Some(info) = info_opt {
            self.record_declaration(expr_id, name, &info);
            self.note_binding_read(&info, span);
            self.note_must_use_callee(expr_id, name, &info);
            if let Some(scope) = context.declaring_scope(name) {
                self.binding_scopes.insert(expr_id, scope);
            }
            let binding = context.read_binding(name, &info);
            self.read_bindings.insert(expr_id, binding);
            let source = self.modules.current_source_override.as_ref();
            if info.is_constant {
                self.constant_mentions.record(expr_id, source);
            }
            self.record_lent_mention(expr_id, &info, context);
            self.record_place_mention(expr_id, &info);
            self.note_outer_constant(expr_id, name, &info, context);
            if !self.check_visibility(&info.visibility, &info.module) {
                let names_a_type = matches!(info.ty.kind, TypeKind::Meta(_))
                    || self.type_table.global_type_definitions.contains_key(name);
                let kind = if names_a_type {
                    "Type"
                } else if matches!(info.ty.kind, TypeKind::Function(_)) {
                    "Function"
                } else {
                    "Variable"
                };
                self.report_error(
                    DiagnosticCode::TypNameNotVisible,
                    format!("{} '{}' is not visible", kind, name),
                    span,
                );
                return Some(ast_factory::make_type(TypeKind::Error));
            }

            if let TypeKind::Linear(_) = &info.ty.kind {
                if context.mark_consumed(name) {
                    self.report_error(
                        DiagnosticCode::OwnUseOfMovedValue,
                        format!("Use of moved value: '{}'", name),
                        span,
                    );
                    return Some(ast_factory::make_type(TypeKind::Error));
                }
            }

            if self.callee_expr_id == Some(expr_id) {
                return Some(info.ty);
            }
            let ty = if info.is_runtime {
                self.runtime_function_value(name, info.ty)
            } else {
                info.ty
            };
            return Some(self.spelled_function_value(ty, span, context));
        }

        None
    }

    /// The type of the runtime entry point `name`, declared as `declared`,
    /// read as a value: each parameter it states it writes in place is `out`.
    /// A direct call reads the effect off the declaration and writes its
    /// argument; a call through the value sees nothing but this type.
    fn runtime_function_value(&self, name: &str, declared: Type) -> Type {
        let Some(effect) = self.runtime_effects.get(name) else {
            return declared;
        };
        let Type { kind, span } = declared;
        let TypeKind::Function(mut function) = kind else {
            return Type::new(kind, span);
        };
        for (position, param) in function.params.iter_mut().enumerate() {
            param.is_out |= effect.writes_in_place(position);
        }
        Type::new(TypeKind::Function(function), span)
    }

    /// `ty`, the type of a binding read as a value, as the stages after
    /// checking read it. A declared function's type keeps the parameter and
    /// return types its declaration writes, and a function value carries
    /// that type to every later stage, which reads those written types with
    /// no module to resolve their names in. Each is resolved here, as a call
    /// resolves its callee's, and spelled as its resolution recorded.
    fn spelled_function_value(&mut self, ty: Type, span: Span, context: &Context) -> Type {
        let TypeKind::Function(function) = &ty.kind else {
            return ty;
        };
        // TODO: the written types resolve in the reading module's scope. A
        // function imported from another module whose signature names a type
        // that module keeps private, or one the reader shadows, is resolved
        // against the wrong names; resolving in the declaring module's scope
        // needs that scope kept beside the function's signature.
        self.reading_declared_signature(span, |checker| {
            for param in &function.params {
                checker.resolve_type_expression(&param.typ, context);
            }
            if let Some(return_type) = &function.return_type {
                checker.resolve_type_expression(return_type, context);
            }
        });
        self.qualified_components(&ty)
    }

    /// The binding `name` names: a local or any other scoped binding first, as
    /// for every name, then the module's own private type of that name, then a
    /// global one. A type the module keeps private is registered under its
    /// identity, so a binding written over its name shadows it.
    pub(super) fn resolve_value_name<'a>(
        &'a self,
        name: &'a str,
        context: &'a Context,
    ) -> Option<&'a SymbolInfo> {
        let key = self.written_type_identity_in(name, context);
        context
            .resolve_info(name)
            .or_else(|| context.resolve_info(key))
            .or_else(|| self.type_table.global_scope.get(key))
    }

    /// Whether calling the identifier `name` builds a value at the type the
    /// call is declared: a built-in variant constructor (`Some`, `Ok`,
    /// `Err`), or a built-in collection named without its element type
    /// (`List`). It is resolved in the order [`Self::infer_identifier`]
    /// resolves it, before the call is inferred, and records nothing.
    pub(super) fn called_name_builds_at_its_declaration(
        &self,
        name: &str,
        context: &Context,
    ) -> bool {
        use super::calls::leaves_its_elements_to_the_declaration as leaves_its_elements;
        let builtin = self.try_builtin_identifier(name);
        if builtin
            .as_ref()
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Function(_)))
        {
            return true;
        }
        if let Some(info) = self.resolve_value_name(name, context) {
            return leaves_its_elements(&info.ty);
        }
        // A placeholder built-in (`length`, `dot`) names no constructor.
        builtin.is_none()
            && (self.try_type_constructor(name)).is_some_and(|ty| leaves_its_elements(&ty))
    }

    fn try_type_constructor(&self, name: &str) -> Option<Type> {
        if self.is_type_visible(name) {
            let identity = self.written_type_identity(name).to_string();
            Some(ast_factory::make_type(TypeKind::Meta(Box::new(
                ast_factory::make_type(TypeKind::Custom(identity, None)),
            ))))
        } else {
            None
        }
    }

    fn try_class_member_suggestion(
        &mut self,
        name: &str,
        span: Span,
        context: &Context,
    ) -> Option<Type> {
        if let Some(class_name) = &context.current_class {
            if let Some((member_kind, hint)) = self.find_self_member_hint(name, class_name) {
                self.report_error_with_help(
                    DiagnosticCode::TypUndefinedName,
                    format!("Undefined {}: {}", member_kind, name),
                    span,
                    hint,
                );
                return Some(ast_factory::make_type(TypeKind::Error));
            }
        }
        None
    }

    fn report_undefined_identifier_error(&mut self, name: &str, span: Span, context: &Context) {
        // A name another language spells the absent value with resolves nowhere,
        // so it arrives here as an ordinary unknown name. Naming the construct
        // is more use than guessing at the nearest binding in scope.
        if let Some(form) = foreign_absent_value(name, span) {
            if let Some(repair) = form.repair() {
                self.report_error_with_help_and_repair(
                    DiagnosticCode::TypUndefinedName,
                    format!("Undefined variable: {}", name),
                    span,
                    form.help().to_string(),
                    repair,
                );
                return;
            }
        }

        // A function some module declares under such a name is imported
        // instead, below.
        let declared_somewhere = !Self::modules_declaring_function(name).is_empty();
        if let Some(help) = missing_atomic_operation_help(name).filter(|_| !declared_somewhere) {
            self.report_error_with_help(
                DiagnosticCode::TypUndefinedName,
                format!("Undefined variable: {}", name),
                span,
                help,
            );
            return;
        }

        let names_a_type = self.type_table.global_type_definitions.contains_key(name);
        let capitalized = name.starts_with(|c: char| c.is_uppercase());

        // A capitalized identifier that names an unimported stdlib type (e.g.
        // `List` used without `system.collections.list`) gets the unified
        // import hint rather than a nearest-name guess.
        if (names_a_type || capitalized) && self.report_hidden_type_import_hint(name, span) {
            return;
        }

        // A capitalized name no type answers to may as well be a constant's,
        // so it is called neither a type nor a variable.
        let entity_kind = match (names_a_type, capitalized) {
            (true, _) => "type",
            (false, true) => "name",
            (false, false) => "variable",
        };

        let capacity = context.scopes.iter().map(|s| s.len()).sum::<usize>()
            + self.type_table.global_scope.len()
            + self.type_table.global_type_definitions.len();
        let mut candidates: Vec<&str> = Vec::with_capacity(capacity);
        for scope in &context.scopes {
            candidates.extend(scope.keys().map(|s| s.as_str()));
        }
        candidates.extend(self.type_table.global_scope.keys().map(|s| s.as_str()));
        candidates.extend(
            self.type_table
                .visible_type_names
                .iter()
                .map(|s| s.as_str()),
        );

        let message = format!("Undefined {}: {}", entity_kind, name);

        // A name declared by exactly one module is repaired by importing it.
        // Two or more candidates is a choice the author has to make, so those
        // keep the diagnostic and get no repair.
        if let [module] = Self::modules_declaring_function(name).as_slice() {
            self.report_error_with_repair(
                DiagnosticCode::TypUndefinedName,
                message,
                span,
                RepairRequest::AddImport {
                    module: module.clone(),
                    name: name.to_string(),
                },
            );
            return;
        }

        if let Some(suggestion) = find_best_match(name, &candidates) {
            self.report_error_with_help_and_optional_repair(
                DiagnosticCode::TypUndefinedName,
                message,
                span,
                format!("Did you mean '{}'?", suggestion),
                RepairRequest::rename(span.start, span.end, name, &suggestion),
            );
        } else {
            self.report_error(DiagnosticCode::TypUndefinedName, message, span);
        }
    }

    /// Infers the type of a 'self' expression.
    ///
    /// `self` refers to the current class instance. It can only be used inside a class method.
    pub(crate) fn infer_self(&mut self, span: Span, context: &Context) -> Type {
        if context.in_field_initializer {
            self.report_error_with_help(
                DiagnosticCode::TypClassDefinition,
                "a field initializer cannot read 'self': it runs before the instance exists"
                    .to_string(),
                span,
                "set the field from the other in `init`, where `self` is the instance being built"
                    .to_string(),
            );
            return ast_factory::make_type(TypeKind::Error);
        }
        if context.in_static_method {
            self.report_error(
                DiagnosticCode::TypStaticMethodRestriction,
                "'self' cannot be used in static methods".to_string(),
                span,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        if let Some(self_type) = &context.current_self_type {
            self_type.clone()
        } else {
            self.report_error(
                DiagnosticCode::TypClassDefinition,
                "'self' can only be used inside a class method".to_string(),
                span,
            );
            ast_factory::make_type(TypeKind::Error)
        }
    }

    /// Checks if `name` matches a method or field on the given class (or its base classes).
    /// Returns `(entity_kind, hint)` — e.g. `("method", "Did you mean 'self.name()'?")`.
    fn find_self_member_hint(
        &self,
        name: &str,
        class_name: &str,
    ) -> Option<(&'static str, String)> {
        let mut current = class_name.to_string();
        loop {
            let def = self.type_table.global_type_definitions.get(&current)?;
            if let TypeDefinition::Class(class_def) = def {
                if class_def.methods.contains_key(name) {
                    return Some(("method", format!("Did you mean 'self.{}()'?", name)));
                }
                if class_def.fields.iter().any(|(n, _)| n == name) {
                    return Some(("field", format!("Did you mean 'self.{}'?", name)));
                }
                if let Some(base) = &class_def.base_class {
                    current = base.clone();
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
    }

    /// Infers the type of a 'super' expression.
    ///
    /// `super` refers to the parent class at the arguments the `extends`
    /// clause gives it, so a member reached through it is typed at what the
    /// clause binds the parent's parameters to. It can only be used inside a
    /// class that extends another.
    pub(crate) fn infer_super(&mut self, span: Span, context: &Context) -> Type {
        if context.current_class.is_none() {
            self.report_error(
                DiagnosticCode::TypClassDefinition,
                "'super' can only be used inside a class method".to_string(),
                span,
            );
            return ast_factory::make_type(TypeKind::Error);
        }

        if let Some(base_class) = &context.current_base_class {
            let clause_args = self.extends_clause_arguments(context).map(|args| {
                args.iter()
                    .cloned()
                    .map(crate::ast::type_arguments::type_argument)
                    .collect()
            });
            ast_factory::make_type(TypeKind::Custom(base_class.clone(), clause_args))
        } else {
            self.report_error(
                DiagnosticCode::TypClassDefinition,
                "'super' can only be used in a class that extends another class".to_string(),
                span,
            );
            ast_factory::make_type(TypeKind::Error)
        }
    }

    /// The type arguments the current class's `extends` clause gives its
    /// parent, or `None` when the clause names none.
    fn extends_clause_arguments<'a>(&'a self, context: &'a Context) -> Option<&'a [Type]> {
        let class_name = context.current_class.as_deref()?;
        let TypeDefinition::Class(class_def) = context
            .resolve_type_definition(class_name)
            .or_else(|| self.type_table.global_type_definitions.get(class_name))?
        else {
            return None;
        };
        class_def.base_class_args.as_deref()
    }
}

/// The absent-value spelling `name` comes from, when it is not Miri's.
///
/// Miri writes the absent value as a literal, so these names never resolve to
/// anything and would otherwise be measured against the bindings in scope for a
/// nearest match that cannot exist.
fn foreign_absent_value(name: &str, span: Span) -> Option<ForeignForm> {
    FOREIGN_ABSENT_VALUES
        .contains(&name)
        .then_some(ForeignForm::NullLiteral {
            spelling_start: span.start,
            spelling_end: span.end,
        })
}

/// The names other languages give the absent value.
const FOREIGN_ABSENT_VALUES: &[&str] = &["null", "nil", "nullptr"];

/// Whether `info` is a function that declares type parameters of its own.
pub(crate) fn declares_type_parameters(info: &crate::type_checker::context::SymbolInfo) -> bool {
    matches!(
        &info.ty.kind,
        TypeKind::Function(function)
            if function.generics.as_ref().is_some_and(|generics| !generics.is_empty())
    )
}

impl TypeChecker {
    /// Refuse the generic function `name` used as a value. Only a call binds
    /// its type parameters; a value reaching no call would be compiled for no
    /// caller's types.
    pub(crate) fn refuse_generic_function_value(&mut self, name: &str, span: Span) {
        self.report_error(
            DiagnosticCode::TypTypeInference,
            format!(
                "Cannot use the generic function '{name}' as a value: its type parameters \
                 are bound only where it is called. Call it, or wrap the call in a lambda \
                 with concrete types — `fn(x int) int: {name}(x)`"
            ),
            span,
        );
    }
}

/// What to write instead of `name`, an atomic operation Miri does not have.
///
/// A load and a store are what other languages spell most often; each has an
/// exact counterpart among the operations that exist. Any other `atomic_`
/// name gets the list.
fn missing_atomic_operation_help(name: &str) -> Option<String> {
    if !name.starts_with("atomic_") {
        return None;
    }
    let help = match name {
        "atomic_load" => "there is no `atomic_load`: `atomic_add(buf, i, 0)` with a zero of \
             the element type reads an element atomically, since every atomic operation returns \
             the value it found; to read a whole buffer, copy it with `let host = buf`, whose \
             elements read as plain integers"
            .to_string(),
        "atomic_store" => "there is no `atomic_store`: `atomic_exchange(buf, i, value)` writes \
             `value` atomically and returns the element it replaced"
            .to_string(),
        _ => format!(
            "the atomic operations are {}; each takes the buffer, an index and a value, and \
             returns the element it found",
            (crate::gpu_target::GpuAtomicOp::ALL.iter())
                .map(|operation| format!("`{}`", operation.builtin_name()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Some(help)
}

/// The `Result` a bare `Ok(..)` or `Err(..)` builds, `present` and `error`
/// its two sides. The side the payload does not bind is left open, spelled as
/// the qualified `Result.Ok(..)` and `Result.Err(..)` spell it, so the place
/// the value is stored at chooses it.
// TODO: the bare forms are still recognised by name and build a type named
// `Result` here, rather than resolving through the declared enum the way the
// qualified spelling does. MIR lowering resolves no declaration for them, so
// a program that type-checks with a bare `Ok(..)` or `Err(..)` then stops at
// an internal error; resolving them through the declaration fixes both.
pub(crate) fn bare_result_type(present: Option<Type>, error: Option<Type>) -> Type {
    let side = |bound: Option<Type>, parameter: &str| {
        let ty = bound.unwrap_or_else(|| ast_factory::type_open_argument(parameter));
        crate::ast::type_arguments::type_argument(ty)
    };
    ast_factory::make_type(TypeKind::Custom(
        "Result".to_string(),
        Some(vec![side(present, "T"), side(error, "E")]),
    ))
}
