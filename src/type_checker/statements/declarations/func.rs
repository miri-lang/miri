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

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::captures::collect_free_identifier_reads_excluding;
use crate::ast::factory::make_type;
use crate::ast::gpu_wire::{device_scalar, scalar_capture_wire};
use crate::ast::statement::BindingResidency;
use crate::ast::types::{
    TypeKind, GPU_CONTEXT_DEPRECATED_IDENT, GPU_CONTEXT_TYPE_NAME, KERNEL_CONTEXT_IDENT,
    KERNEL_TYPE_NAME,
};
use crate::ast::*;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{
    class_ancestry, trait_lineage, Context, FunctionSite, OutInsertion, ParameterSlot, SymbolInfo,
    TypeDefinition,
};
use crate::type_checker::diagnostics::{spelled, spelled_out_declaration};
use crate::type_checker::escape_analysis::FunctionId;
use crate::type_checker::function_analysis::NestedCapture;
use crate::type_checker::statements::entry_point::EntryPointCandidate;
use crate::type_checker::statements::returns::collect_tail_expression_spans;
use crate::type_checker::statements::ReturnStatus;
use crate::type_checker::type_mismatch::{worded_sides, TypeSides};
use crate::type_checker::utils::{is_gpu_buffer_type, is_gpu_signature_type};
use crate::type_checker::{DeclaredFunction, TypeChecker};

/// A declaration about to be given a symbol.
struct RegisteredFunction<'a> {
    name: &'a str,
    generics: &'a Option<Vec<Expression>>,
    params: &'a [Parameter],
    return_type_expr: &'a Option<Box<Expression>>,
    properties: &'a FunctionProperties,
    is_member: bool,
    nested: Option<usize>,
}

pub(crate) struct FunctionDeclarationInfo<'a> {
    pub name: &'a str,
    pub generics: &'a Option<Vec<Expression>>,
    pub params: &'a [Parameter],
    pub return_type: &'a Option<Box<Expression>>,
    pub body: Option<&'a Statement>, // None for abstract functions
    pub properties: &'a FunctionProperties,
    pub span: Span,
    /// Whether this declaration is a member of a class, trait or enum rather
    /// than a statement of some body.
    ///
    /// A member is reached through its receiver and is deliberately kept out of
    /// the surrounding scope, so writing its bare name is an error that names
    /// the receiver in its help. Being inside a class is not the same question:
    /// a function declared inside a *method body* is a statement like any
    /// other, and answering the two alike is what left it undefined at its own
    /// call site.
    pub is_member: bool,
    /// The id of the statement declaring the function when a body declares
    /// it, which identifies it apart from every other function of its name;
    /// `None` for a top-level function or a member.
    pub nested: Option<usize>,
}

/// Everything checking a function body needs beyond the checker's own state.
///
/// `declaration_span` covers the declaration from its signature onward, so a
/// diagnostic about the function as a whole — rather than about a statement
/// inside it — has a location to point at.
pub(crate) struct FunctionBodyInfo<'a> {
    pub body: &'a Statement,
    pub name: &'a str,
    pub return_type: &'a Type,
    pub infer_main_return: bool,
    pub declaration_span: Span,
}

/// Whether the body being checked, a closure or a function a body declares,
/// captures the binding `name` names from a body around it: the receiver, or
/// a binding declared in such a body and outside this one. A module-level
/// binding is no capture: it is reached where the body runs.
fn is_body_binding_captured(name: &str, context: &Context) -> bool {
    context.captured_binding(name).is_some()
        && (name == RECEIVER_PARAM_NAME || context.declared_in_body(name))
}

/// What the declaration of a function says about each of its parameters.
struct ParameterDeclaration {
    /// The key of the function's escape summary.
    function: Rc<FunctionId>,
    /// The position the summary counts the first parameter a caller supplies
    /// at.
    first_index: usize,
    /// What declaring a parameter `out` takes, its offset left for the
    /// parameter to fill.
    out_insertion: Option<OutInsertion>,
    /// Whether the function is a `gpu fn`, whose defaults the host evaluates
    /// at a launch.
    is_kernel: bool,
}

/// Whether a class the class `class` extends, or a trait it or one of those implements,
/// declares the method `name`. `init` is no override: each class has its own.
fn inherits_method(class: &str, name: &str, definitions: &HashMap<String, TypeDefinition>) -> bool {
    name != "init"
        && class_ancestry(class, definitions).any(|(level, ancestor)| {
            level != class && ancestor.methods.contains_key(name)
                || (ancestor.traits.iter())
                    .flat_map(|listed| trait_lineage(definitions, listed))
                    .any(|(_, declared)| declared.methods.contains_key(name))
        })
}

impl TypeChecker {
    /// Type-checks a function declaration.
    ///
    /// Registers the function in the appropriate scope, validates parameter types,
    /// guards, return type, and checks the function body for type correctness.
    /// Handles GPU functions, async functions, and implicit return type inference.
    pub(crate) fn check_function_declaration(
        &mut self,
        info: FunctionDeclarationInfo,
        context: &mut Context,
    ) {
        let FunctionDeclarationInfo {
            name,
            generics,
            params,
            return_type: return_type_expr,
            body,
            properties,
            span,
            is_member,
            nested,
        } = info;

        // A generic function is compiled once per instantiation its calls
        // reach, which only a top-level declaration is given; one declared in
        // a block would be called at an instantiation nothing compiles.
        if context.in_function && !is_member && generics.as_ref().is_some_and(|g| !g.is_empty()) {
            self.report_error(
                DiagnosticCode::TypFunctionSignature,
                format!(
                    "Generic function '{name}' is declared inside a block; declare it at the \
                     top level of the module"
                ),
                span,
            );
        }

        self.register_function_symbol(
            RegisteredFunction {
                name,
                generics,
                params,
                return_type_expr,
                properties,
                is_member,
                nested,
            },
            context,
        );
        let captures = context.in_function && !is_member;
        if captures {
            context.enter_capturing_body();
        } else {
            context.enter_scope();
        }

        if let Some(gens) = generics {
            self.define_generics(gens, context);
        }

        let return_type = self.resolve_function_return_type(return_type_expr, context);
        self.check_entry_point_signature(
            EntryPointCandidate {
                name,
                params,
                return_type: return_type_expr.as_deref(),
                is_member,
                is_nested: context.in_function,
            },
            &return_type,
        );
        context.return_types.push(return_type.clone());
        context.inferred_return_types.push(None);
        let outer_returns_self = std::mem::replace(
            &mut context.returns_written_self,
            return_type_expr
                .as_deref()
                .is_some_and(crate::ast::types::is_written_self),
        );

        let old_loop_depth = context.loop_depth;
        context.loop_depth = 0;
        let old_gpu_for_depth = context.gpu_for_depth;
        context.gpu_for_depth = 0;
        let infer_main_return = name == "main" && return_type_expr.is_none();

        let declaration = ParameterDeclaration {
            function: self.summarized_as(name, (is_member, nested), context),
            first_index: usize::from(is_member),
            out_insertion: self.out_insertion_of(name, (is_member, nested), properties, context),
            is_kernel: properties.is_gpu,
        };
        self.check_function_parameters(params, declaration, context);

        // Validate parameter residency annotations
        self.validate_parameter_residencies(params, properties);

        if properties.is_gpu {
            self.check_gpu_function_name(name, span);
        }

        let previous_in_gpu = context.in_gpu_function;
        self.handle_gpu_function(
            name,
            generics,
            params,
            return_type_expr,
            properties,
            context,
        );

        let previous_in_function = context.in_function;
        let previous_in_async = context.in_async_function;
        let previous_in_static_method = context.in_static_method;
        let previous_function = context.current_function.replace(name.to_string());
        let previous_outermost = context.outermost_function.clone();
        if previous_function.is_none() {
            context.outermost_function = Some(name.to_string());
        }
        context.in_function = true;
        context.in_async_function = properties.is_async;
        context.in_static_method = properties.is_static;
        self.record_generic_body_declaration(generics.as_deref(), span, context);

        // A member is called through its receiver, never by the name a
        // function of its module is: recorded under that name, its body would
        // stand in for the function's.
        if !is_member {
            let declared = self.declared_in_module(name, nested);
            self.record_declared_function(declared, params, body, context);
        }

        let const_value = self.check_body_refining_bindings(context, |checker, context| {
            checker.check_function_body(body, name, &return_type, infer_main_return, span, context)
        });

        if const_value.is_some() {
            self.update_const_symbol(name, const_value, context);
        }

        // Reject barriers under thread-divergent control flow, and non-injective
        // buffer writes, in GPU kernels. Both run while the parameters are still
        // resolvable in the current scope.
        if properties.is_gpu {
            if let Some(body_stmt) = body {
                self.check_barrier_uniformity(body_stmt);
                self.check_kernel_concurrent_writes(name, params, body_stmt, context);
            }
        }

        context.in_gpu_function = previous_in_gpu;
        context.in_function = previous_in_function;
        context.in_async_function = previous_in_async;
        context.in_static_method = previous_in_static_method;
        context.current_function = previous_function;
        context.outermost_function = previous_outermost;
        context.loop_depth = old_loop_depth;
        context.gpu_for_depth = old_gpu_for_depth;
        // The body's statements share the parameters' scope.
        self.refuse_unconsumed_linear_locals(context);
        if let (false, Some(body)) = (is_member, body) {
            let declared = self.declared_in_module(name, nested);
            self.settle_function_residency(&declared, params, body, context);
            self.record_body_reads(declared, params, body, context);
        }
        if captures {
            context.exit_capturing_body();
        } else {
            context.exit_scope();
        }
        context.return_types.pop();
        context.inferred_return_types.pop();
        context.returns_written_self = outer_returns_self;
    }

    /// Records what the function `declared`, top-level or declared in a
    /// body, reads beside its own `params`: the other functions its `body`
    /// reads, those of the module, those the bodies around it declare and
    /// those its body declares, each as the read resolved where it is
    /// written, which it reaches without capturing them; and the first
    /// binding, by name, of the bodies around it, which it captures. Device
    /// code calls only a function whose group of such functions captures
    /// nothing. Run while the body's own scope is still open, so a name
    /// resolves as the body reads it.
    fn record_body_reads(
        &mut self,
        declared: DeclaredFunction,
        params: &[Parameter],
        body: &Statement,
        context: &Context,
    ) {
        let own_params = params.iter().map(|param| param.name.clone()).collect();
        let mut functions = Vec::new();
        let mut bindings = Vec::new();
        for (name, read) in collect_free_identifier_reads_excluding(body, &own_params) {
            if let Some(function) = self.fn_analysis.declared_callees.get(&read.id) {
                if *function != declared {
                    functions.push(function.clone());
                }
            } else if is_body_binding_captured(name, context) {
                bindings.push(name);
            }
        }
        if !functions.is_empty() {
            functions.sort();
            functions.dedup();
            (self.fn_analysis.function_reads).insert(declared.clone(), functions);
        }
        let Some(name) = bindings.into_iter().min() else {
            return;
        };
        let is_function = (context.resolve_info(name))
            .is_some_and(|info| matches!(info.ty.kind, TypeKind::Function(_)));
        let name = name.to_string();
        let capture = NestedCapture { name, is_function };
        self.fn_analysis.nested_captures.insert(declared, capture);
    }

    /// Records what a call that resolved to the function `declared` reads
    /// through that declaration: the body, for the device checks of a
    /// kernel's callees; the residency verdict; and the `out` flags a kernel
    /// launch reads.
    fn record_declared_function(
        &mut self,
        declared: DeclaredFunction,
        params: &[Parameter],
        body: Option<&Statement>,
        context: &Context,
    ) {
        if let Some(body) = body {
            let residency = self.compute_function_residency(params, body, context);
            (self.fn_analysis.fn_residencies).insert(declared.clone(), residency);
            (self.fn_analysis.function_bodies)
                .insert(declared.clone(), std::rc::Rc::new(body.clone()));
        }
        let out_flags = params.iter().map(|p| p.is_out).collect();
        (self.fn_analysis.function_out_params).insert(declared, out_flags);
    }

    /// Records the residency verdict of `declared` again once its body is
    /// checked: the calls the body makes resolve only as it is checked, and a
    /// parameter it hands on to a launch-safe function is seen then.
    fn settle_function_residency(
        &mut self,
        declared: &DeclaredFunction,
        params: &[Parameter],
        body: &Statement,
        context: &Context,
    ) {
        let residency = self.compute_function_residency(params, body, context);
        (self.fn_analysis.fn_residencies).insert(declared.clone(), residency);
    }

    fn register_function_symbol(&mut self, declaration: RegisteredFunction, context: &mut Context) {
        let RegisteredFunction {
            name,
            generics,
            params,
            return_type_expr,
            properties,
            is_member,
            nested,
        } = declaration;
        let func_type = make_type(TypeKind::Function(Box::new(FunctionTypeData {
            generics: generics.clone(),
            params: params.to_vec(),
            return_type: return_type_expr.clone(),
        })));

        let mut declared = SymbolInfo::new_function(
            func_type,
            properties.visibility.clone(),
            self.modules.current_module.clone(),
            nested.map_or(FunctionSite::TopLevel, FunctionSite::Body),
        );
        declared.is_gpu_fn = properties.is_gpu;

        if context.scopes.len() == 1 {
            self.type_table
                .global_scope
                .insert(name.to_string(), declared.clone());
        }

        // A member answers only through its receiver, so its bare name stays out
        // of the surrounding scope. Everything else — including a function
        // declared inside a method body — is reachable where it is written.
        if !is_member {
            context.define(name.to_string(), declared);
        }
    }

    fn resolve_function_return_type(
        &mut self,
        return_type_expr: &Option<Box<Expression>>,
        context: &mut Context,
    ) -> Type {
        if let Some(rt_expr) = return_type_expr {
            self.resolve_type_expression(rt_expr, context)
        } else {
            make_type(TypeKind::Void)
        }
    }

    /// What declaring `out` a parameter of the function or method `name`
    /// takes, its offset left for the parameter to fill; `None` for a method
    /// of a trait, and for one a base class or a trait declares too, which
    /// agrees with that declaration.
    fn out_insertion_of(
        &self,
        name: &str,
        (is_member, nested): (bool, Option<usize>),
        properties: &FunctionProperties,
        context: &Context,
    ) -> Option<OutInsertion> {
        let definitions = &self.type_table.global_type_definitions;
        let owner = context.current_class.as_deref().filter(|_| is_member);
        let method = match owner.and_then(|owner| definitions.get(owner)) {
            Some(TypeDefinition::Trait(_)) => return None,
            Some(TypeDefinition::Class(_)) => {
                if owner.is_some_and(|class| inherits_method(class, name, definitions)) {
                    return None;
                }
                Some(Rc::from(name))
            }
            Some(
                TypeDefinition::Struct(_)
                | TypeDefinition::Enum(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_),
            )
            | None => None,
        };
        Some(OutInsertion {
            at: 0,
            is_public: nested.is_none() && properties.visibility != MemberVisibility::Private,
            method,
        })
    }

    /// The key of the escape summary of the function or method `name`.
    fn summarized_as(
        &self,
        name: &str,
        (is_member, nested): (bool, Option<usize>),
        context: &Context,
    ) -> Rc<FunctionId> {
        let owner = context.current_class.as_deref().filter(|_| is_member);
        Rc::new(match owner {
            Some(owner) => FunctionId::method(owner, name),
            None => FunctionId::Declared(self.declared_in_module(name, nested)),
        })
    }

    /// Defines each parameter of the function `declaration` describes in the
    /// function's scope.
    ///
    /// The defaults of a `gpu fn` are host code a launch evaluates, and the
    /// buffers it is handed live on the device, so while the parameters are
    /// checked each buffer is a gpu-resident binding: a default reading an
    /// element of one is refused as any host read of device memory is.
    fn check_function_parameters(
        &mut self,
        params: &[Parameter],
        declaration: ParameterDeclaration,
        context: &mut Context,
    ) {
        let receivers = (params.iter())
            .take_while(|param| param.name == RECEIVER_PARAM_NAME)
            .count();
        let mut buffers = Vec::new();
        for (position, param) in params.iter().enumerate() {
            let param_type = self.resolve_type_expression(&param.typ, context);

            self.check_parameter_default(param, &param_type, declaration.is_kernel, context);

            let mut info = SymbolInfo::new(
                param_type.clone(),
                param.is_out,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            );
            if let Some(r) = param.residency {
                info.residency = r;
            }
            info.is_parameter = true;
            info.parameter_slot = position.checked_sub(receivers).map(|index| ParameterSlot {
                function: declaration.function.clone(),
                index: index + declaration.first_index,
            });
            info.out_insertion = (declaration.out_insertion.clone())
                .filter(|_| !param.is_out && !param.name_span.is_empty())
                .map(|insertion| OutInsertion {
                    at: param.name_span.end,
                    ..insertion
                });
            self.check_parameter_name(param, context);
            context.define(param.name.clone(), info);

            self.check_parameter_guard(param, &param_type, context);
            if declaration.is_kernel && is_gpu_buffer_type(&param_type.kind) {
                context.set_residency(&param.name, BindingResidency::Gpu);
                buffers.push(param);
            }
        }
        for buffer in buffers {
            context.set_residency(&buffer.name, buffer.residency.unwrap_or_default());
        }
    }

    /// Checks the default of `param` at its type, `param_type`: a default is
    /// the argument a call leaves out, so it is built at the parameter's type
    /// as an argument written there is. One of a `gpu fn` (`is_kernel`) is
    /// also held to the lane a launch passes it in. One of an `out` parameter
    /// is refused before its type is read: no type would make it a place.
    fn check_parameter_default(
        &mut self,
        param: &Parameter,
        param_type: &Type,
        is_kernel: bool,
        context: &mut Context,
    ) {
        let Some(default) = &param.default_value else {
            return;
        };
        if self.refuse_out_default(param) {
            return;
        }
        let inferred = self.infer_expression_at(default, Some(param_type.clone()), context);
        let default_type = self
            .build_at_declared(default, &inferred, param_type, context)
            .unwrap_or(inferred);
        if !self.accepts_value_at(param_type, &default_type, Some(default), context) {
            let help = self.conversion_help(param_type, &default_type);
            let worded = worded_sides(param_type, &default_type);
            self.report_type_mismatch(
                DiagnosticCode::TypTypeMismatch,
                format!(
                    "Type mismatch for default value: expected {}, got {}",
                    worded.expected, worded.found
                ),
                default.span,
                TypeSides::of(param_type, &default_type),
                help,
            );
        }
        if is_kernel {
            self.refuse_kernel_default_outside_lane(param, param_type, context);
        }
    }

    /// Refuses each default the `out` parameters of a method without a body
    /// declare; one with a body is refused them as its parameters are defined.
    pub(super) fn refuse_out_defaults(&mut self, params: &[Parameter]) {
        for param in params {
            self.refuse_out_default(param);
        }
    }

    /// Refuses the default value of `param` when it is declared `out`: a call
    /// writes the place it hands to one, and a default value is no place.
    /// Answers whether it refused.
    pub(crate) fn refuse_out_default(&mut self, param: &Parameter) -> bool {
        let Some(default) = param.default_value.as_ref().filter(|_| param.is_out) else {
            return false;
        };
        self.report_error_with_help(
            DiagnosticCode::TypFunctionSignature,
            format!(
                "the 'out' parameter '{}' has a default value: a call writes the place it hands to an 'out' parameter, and a default value is no place",
                param.name
            ),
            default.span,
            format!(
                "drop the default, so every call hands over a place ('{}'), or drop 'out' and return the new value",
                spelled_out_declaration(param)
            ),
        );
        true
    }

    fn check_parameter_guard(
        &mut self,
        param: &Parameter,
        _param_type: &Type,
        context: &mut Context,
    ) {
        if let Some(guard) = &param.guard {
            if let ExpressionKind::Guard(op, right) = &guard.node {
                let bin_op = match op {
                    GuardOp::NotEqual => BinaryOp::NotEqual,
                    GuardOp::LessThan => BinaryOp::LessThan,
                    GuardOp::LessThanEqual => BinaryOp::LessThanEqual,
                    GuardOp::GreaterThan => BinaryOp::GreaterThan,
                    GuardOp::GreaterThanEqual => BinaryOp::GreaterThanEqual,
                    GuardOp::In => BinaryOp::In,
                    GuardOp::NotIn => BinaryOp::In,
                    GuardOp::Not => BinaryOp::NotEqual,
                };

                let left = crate::ast::factory::identifier_with_span(&param.name, param.typ.span);
                let guard_type = self.infer_binary(&left, &bin_op, right, guard.span, context);

                if !matches!(guard_type.kind, TypeKind::Boolean) {
                    self.report_type_mismatch(
                        DiagnosticCode::TypTypeMismatch,
                        format!(
                            "Type mismatch: guard must be boolean, got {}",
                            spelled(&guard_type)
                        ),
                        guard.span,
                        TypeSides::of(&make_type(TypeKind::Boolean), &guard_type),
                        "write the guard as a comparison of the parameter, e.g. `x > 0`"
                            .to_string(),
                    );
                }
            }
        }
    }

    fn handle_gpu_function(
        &mut self,
        name: &str,
        generics: &Option<Vec<Expression>>,
        params: &[Parameter],
        return_type_expr: &Option<Box<Expression>>,
        properties: &FunctionProperties,
        context: &mut Context,
    ) {
        if !properties.is_gpu {
            return;
        }

        context.in_gpu_function = true;

        if let Some(rt_expr) = return_type_expr {
            self.report_error(
                DiagnosticCode::TarGpuIncompatibleSignature,
                "GPU functions must not have an explicit return type".to_string(),
                rt_expr.span,
            );
        }

        let kernel_return_type = make_type(TypeKind::Custom(KERNEL_TYPE_NAME.to_string(), None));

        if let Some(info) = self.type_table.global_scope.get_mut(name) {
            if let TypeKind::Function(func) = &info.ty.kind {
                info.ty = make_type(TypeKind::Function(Box::new(FunctionTypeData {
                    generics: func.generics.clone(),
                    params: func.params.clone(),
                    return_type: Some(Box::new(crate::ast::factory::type_expr_non_null(
                        kernel_return_type.clone(),
                    ))),
                })));
            }
        }

        context.update_symbol_type(
            name,
            make_type(TypeKind::Function(Box::new(FunctionTypeData {
                generics: generics.clone(),
                params: params.to_vec(),
                return_type: Some(Box::new(crate::ast::factory::type_expr_non_null(
                    kernel_return_type.clone(),
                ))),
            }))),
        );

        self.define_kernel_context(context);

        self.check_gpu_function_param_types(params, context);
    }

    /// Rejects a `gpu fn` whose name collides with a WGSL reserved form.
    ///
    /// The name is emitted verbatim as the WGSL entry-point/helper name, so a
    /// reserved name (a `__` prefix or a WGSL keyword) would otherwise fail late
    /// at shader-module compilation with a generic backend error. Reporting here
    /// gives a source-cited diagnostic and a rename hint instead.
    fn check_gpu_function_name(&mut self, name: &str, span: Span) {
        let Some(conflict) = crate::gpu_target::wgsl_name_conflict(name) else {
            return;
        };
        self.report_error_with_help(DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "GPU function name '{}' {}, so it cannot be lowered to a valid GPU shader",
                name,
                conflict.describe()
            ),
            span,
            format!("Rename '{name}' to a name that is not a reserved WGSL keyword and does not begin with '__'."),
        );
    }

    /// Binds the implicit kernel context inside a `gpu fn` body.
    ///
    /// `kernel` is the canonical identifier; `gpu_context` is the deprecated
    /// alias kept for one release. Both resolve to the same `GpuContext` type;
    /// a use of the alias is flagged when its type is inferred.
    fn define_kernel_context(&mut self, context: &mut Context) {
        let context_type = || make_type(TypeKind::Custom(GPU_CONTEXT_TYPE_NAME.to_string(), None));
        let symbol = |ty| {
            SymbolInfo::new(
                ty,
                false,
                false,
                MemberVisibility::Public,
                self.modules.current_module.clone(),
                None,
            )
        };
        context.define(KERNEL_CONTEXT_IDENT.to_string(), symbol(context_type()));
        context.define(
            GPU_CONTEXT_DEPRECATED_IDENT.to_string(),
            symbol(context_type()),
        );
    }

    /// Rejects `gpu fn` parameters whose declared type is not GPU-compatible.
    ///
    /// Runs after `check_function_parameters` has resolved each `param.typ` and
    /// defined the parameter symbol, so the resolved type is already authoritative.
    /// Mirrors [`Self::check_gpu_variable_type`] for the parameter list.
    fn check_gpu_function_param_types(&mut self, params: &[Parameter], context: &mut Context) {
        for param in params {
            let param_type = self.resolve_type_expression(&param.typ, context);
            if crate::ast::types::is_unresolved(&param_type.kind) {
                continue;
            }
            if is_gpu_signature_type(&param_type.kind) {
                self.reject_device_wide_integer(&param_type.kind, param.typ.span);
                self.reject_laneless_scalar_param(param, &param_type);
                continue;
            }
            self.report_error(DiagnosticCode::TarGpuIncompatibleSignature,
                format!(
                    "Parameter '{}' has type '{}' which is not GPU-compatible: only numeric primitives, booleans, and GPU types may appear in a 'gpu fn' signature",
                    param.name, spelled(&param_type)
                ),
                param.typ.span,
            );
        }
    }

    /// Rejects a scalar `gpu fn` parameter with no 32-bit lane.
    ///
    /// A launch hands a kernel its scalar arguments in one uniform block of
    /// 32-bit lanes, the same block a `forall` fills from its captured
    /// scalars, so a scalar is admitted on the rule captures follow
    /// ([`scalar_capture_wire`]): `f64` and `f16` keep their own widths on the
    /// device and have no lane to travel in.
    fn reject_laneless_scalar_param(&mut self, param: &Parameter, param_type: &Type) {
        let kind = &param_type.kind;
        if device_scalar(kind).is_none() || scalar_capture_wire(kind).is_some() {
            return;
        }
        self.report_error_with_help(
            DiagnosticCode::TarGpuIncompatibleSignature,
            format!(
                "Parameter '{}' has type '{}', which cannot be passed to a kernel: a launch \
                 passes scalar arguments in 32-bit lanes",
                param.name,
                spelled(param_type)
            ),
            param.typ.span,
            "declare the parameter as 'f32', 'i32', 'u32', 'int', 'float' or 'bool', and \
             convert the value at the call site"
                .to_string(),
        );
    }

    fn check_function_body(
        &mut self,
        body: Option<&Statement>,
        name: &str,
        return_type: &Type,
        infer_main_return: bool,
        declaration_span: Span,
        context: &mut Context,
    ) -> Option<Literal> {
        let mut const_value: Option<Literal> = None;

        if let Some(body) = body {
            const_value = self.extract_const_value(body);
            self.validate_function_body(
                FunctionBodyInfo {
                    body,
                    name,
                    return_type,
                    infer_main_return,
                    declaration_span,
                },
                context,
            );
        }

        const_value
    }

    /// Only a bare literal body is recognized. A body that is a constant
    /// expression (`2 + 3`, `-1`) holds an equally knowable value but is not
    /// folded, so a call to such a function is opaque to every check that reads
    /// a constant index — an out-of-range index written that way still traps at
    /// runtime instead of being reported at the call site.
    fn extract_const_value(&self, body: &Statement) -> Option<Literal> {
        if let StatementKind::Expression(expr) = &body.node {
            if let ExpressionKind::Literal(lit) = &expr.node {
                return Some(lit.clone());
            }
        } else if let StatementKind::Block(stmts) = &body.node {
            if stmts.len() == 1 {
                if let StatementKind::Expression(expr) = &stmts[0].node {
                    if let ExpressionKind::Literal(lit) = &expr.node {
                        return Some(lit.clone());
                    }
                }
            }
        }
        None
    }

    fn validate_function_body(&mut self, info: FunctionBodyInfo, context: &mut Context) {
        let FunctionBodyInfo {
            body,
            name,
            return_type,
            infer_main_return,
            declaration_span,
        } = info;

        match &body.node {
            StatementKind::Block(stmts) => {
                self.validate_block_body(stmts, name, return_type, infer_main_return, context);
            }
            StatementKind::Expression(expr) => {
                self.validate_expression_body(expr, name, return_type, infer_main_return, context);
            }
            _ => {
                let is_non_void_return =
                    !infer_main_return && !matches!(return_type.kind, TypeKind::Void);
                if is_non_void_return {
                    self.check_statement_with_tail_exemptions(body, context);
                } else {
                    self.check_statement(body, context);
                }
            }
        }

        self.check_return_completeness(body, declaration_span, return_type);
    }

    fn validate_block_body(
        &mut self,
        stmts: &[Statement],
        name: &str,
        return_type: &Type,
        infer_main_return: bool,
        context: &mut Context,
    ) {
        let last_idx = stmts.len().saturating_sub(1);
        let is_non_void_return = !infer_main_return && !matches!(return_type.kind, TypeKind::Void);
        for (i, stmt) in stmts.iter().enumerate() {
            if i == last_idx && is_non_void_return {
                self.check_statement_with_tail_exemptions(stmt, context);
                self.width_tail_literals(return_type, return_type, stmt, context);
                self.note_tail_value(stmt, context);
            } else {
                self.check_statement(stmt, context);
            }
        }

        if infer_main_return {
            let last_meaningful_stmt = stmts.iter().rev().find(
                |stmt| !matches!(&stmt.node, StatementKind::Block(inner) if inner.is_empty()),
            );

            if let Some(stmt) = last_meaningful_stmt {
                if let Some(expr_type) = self.resolve_implicit_return_type(stmt) {
                    self.register_implicit_main_return(name, expr_type, context);
                }
            }
        }
    }

    fn validate_expression_body(
        &mut self,
        expr: &Expression,
        name: &str,
        return_type: &Type,
        infer_main_return: bool,
        context: &mut Context,
    ) {
        // The body's value is the function's return value, so a literal it
        // builds is built at the declared return type, as after `return`.
        let declared = (!infer_main_return)
            .then(|| self.declared_return_literal(context))
            .flatten();
        let expr_type = self.infer_expression_at(expr, declared, context);
        self.note_returned_value(&expr_type, context);
        // The body's value is written into the declared return type's slot, so
        // a literal there takes that width, as it does after `return`.
        let expr_type = if infer_main_return || matches!(return_type.kind, TypeKind::Void) {
            expr_type
        } else {
            if !matches!(expr_type.kind, TypeKind::Void) {
                self.demand_value(expr);
            }
            self.build_at_declared(expr, &expr_type, return_type, context)
                .unwrap_or(expr_type)
        };

        if !infer_main_return
            && !matches!(return_type.kind, TypeKind::Void)
            && !self.expression_never_ends(expr, false)
            && !self.accepts_value_at(return_type, &expr_type, Some(expr), context)
        {
            self.refuse_return_type(return_type, &expr_type, expr.span);
        }

        if infer_main_return {
            self.register_implicit_main_return(name, expr_type, context);
        }
    }

    /// Checks a statement with tail expression spans exempted from must_use checking.
    ///
    /// Collects the tail expression spans from the statement, installs them in the
    /// context, checks the statement, and restores the previous exempt spans.
    pub(crate) fn check_statement_with_tail_exemptions(
        &mut self,
        stmt: &Statement,
        context: &mut Context,
    ) {
        let mut tail_spans = Vec::new();
        collect_tail_expression_spans(stmt, &mut tail_spans);
        let prev_spans = std::mem::take(&mut context.must_use_exempt_spans);
        context.must_use_exempt_spans.extend(tail_spans);
        self.check_statement(stmt, context);
        context.must_use_exempt_spans = prev_spans;
    }

    /// Reports a non-void function whose body returns on no path.
    ///
    /// The report points at the declaration, which starts at the signature: the
    /// declared return type is half of the mismatch, and it is the line an
    /// author reads to decide whether to add a return or drop the type.
    fn check_return_completeness(
        &mut self,
        body: &Statement,
        declaration_span: Span,
        return_type: &Type,
    ) {
        if matches!(return_type.kind, TypeKind::Void) {
            return;
        }
        if self.check_returns(body) != ReturnStatus::None {
            return;
        }
        self.report_error(
            DiagnosticCode::TypFunctionSignature,
            "Missing return statement".to_string(),
            declaration_span,
        );
    }

    fn update_const_symbol(
        &mut self,
        name: &str,
        const_value: Option<Literal>,
        context: &mut Context,
    ) {
        if const_value.is_some() {
            if let Some(info) = self.type_table.global_scope.get_mut(name) {
                info.value = const_value.clone();
                info.is_constant = true;
            }
            if let Some(info) = context
                .scopes
                .first_mut()
                .and_then(|scope| scope.get_mut(name))
            {
                info.value = const_value;
                info.is_constant = true;
            }
        }
    }

    /// Computes the residency verdict for a function: whether it can safely
    /// accept gpu-resident arguments. Returns one of:
    /// - PolymorphicSafe: only buffer-untouching operations (e.g., .length() on fixed arrays)
    /// - GpuLaunchSafe: buffer access only inside forall bodies (device-context)
    /// - HostOnly: host-forcing operations or buffer access in host context
    fn compute_function_residency(
        &self,
        params: &[Parameter],
        body: &Statement,
        context: &Context,
    ) -> crate::type_checker::FnResidency {
        let param_names: std::collections::HashSet<_> =
            params.iter().map(|p| p.name.clone()).collect();

        if self.body_forces_host(body) {
            return crate::type_checker::FnResidency::HostOnly;
        }

        // Check if params are touched and in what context
        let host_touch =
            self.body_touches_param_buffer_in_host_context(body, &param_names, params, context);
        if host_touch {
            return crate::type_checker::FnResidency::HostOnly;
        }

        // Check if params are touched only in device context (inside forall),
        // or handed whole to a function that touches them only there
        let device_touch =
            self.body_touches_param_buffer_in_device_context(body, &param_names, params, context)
                || self.hands_parameter_to_launch_safe(body, &param_names);
        if device_touch {
            return crate::type_checker::FnResidency::GpuLaunchSafe;
        }

        // No buffer touching at all
        crate::type_checker::FnResidency::PolymorphicSafe
    }

    /// Whether `callee` names a function that touches the buffers it is
    /// handed only inside its `forall` bodies. Known once the call is checked.
    fn is_launch_safe_callee(&self, callee: &Expression) -> bool {
        self.callee_residency(callee) == Some(crate::type_checker::FnResidency::GpuLaunchSafe)
    }

    /// Whether a call of a launch-safe function with `args` touches one of
    /// `param_names` on the host. A parameter handed whole is touched where
    /// that function touches it: on the device.
    fn hand_off_touches_param_buffer(
        &self,
        args: &[Expression],
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        (args.iter())
            .filter(|arg| !is_parameter_handed_whole(arg, param_names))
            .any(|arg| self.expr_touches_param_buffer(arg, param_names, params, context))
    }

    /// Whether `body` hands one of `param_names` whole to a launch-safe
    /// function, whose loop then runs on the buffer the caller passes.
    fn hands_parameter_to_launch_safe(
        &self,
        body: &Statement,
        param_names: &std::collections::HashSet<String>,
    ) -> bool {
        let mut hands = false;
        let outs = crate::type_checker::out_positions::SpelledWritesOnly;
        crate::ast::gpu_writes::visit_statement_expressions(body, &outs, &mut |expr| {
            if let ExpressionKind::Call(callee, args) = &expr.node {
                hands |= self.is_launch_safe_callee(callee)
                    && args
                        .iter()
                        .any(|arg| is_parameter_handed_whole(arg, param_names));
            }
        });
        hands
    }

    /// Checks if a function body calls any host-forcing intrinsic (println, etc).
    fn body_forces_host(&self, stmt: &Statement) -> bool {
        match &stmt.node {
            StatementKind::Expression(expr) => self.expr_forces_host(expr),
            StatementKind::Variable(vars, _visibility) => {
                // Check if any initializer contains host-forcing intrinsics
                vars.iter().any(|v| {
                    v.initializer
                        .as_ref()
                        .is_some_and(|e| self.expr_forces_host(e))
                })
            }
            StatementKind::If(cond, then_stmt, else_stmt, _if_type) => {
                self.expr_forces_host(cond)
                    || self.body_forces_host(then_stmt)
                    || else_stmt.as_ref().is_some_and(|s| self.body_forces_host(s))
            }
            StatementKind::While(cond, body_stmt, _while_type) => {
                self.expr_forces_host(cond) || self.body_forces_host(body_stmt)
            }
            StatementKind::For(_vars, iterable, body_stmt) => {
                self.expr_forces_host(iterable) || self.body_forces_host(body_stmt)
            }
            StatementKind::Forall {
                device: _,
                vars: _,
                iterable,
                body: body_stmt,
            } => self.expr_forces_host(iterable) || self.body_forces_host(body_stmt),
            StatementKind::Return(expr_opt) => expr_opt
                .as_ref()
                .is_some_and(|expr| self.expr_forces_host(expr)),
            StatementKind::Block(stmts) => stmts.iter().any(|s| self.body_forces_host(s)),
            // Genuinely inert statement kinds
            StatementKind::Empty | StatementKind::Break | StatementKind::Continue => false,
            StatementKind::Use(_, _) | StatementKind::Type(_, _) => false,
            StatementKind::Enum(_, _, _, _, _, _) => false,
            StatementKind::Struct(_, _, _, _, _, _) => false,
            StatementKind::Class(_) => false,
            StatementKind::Trait(..) => false,
            StatementKind::FunctionDeclaration(_) => {
                // Nested function declarations don't execute host code in outer scope
                false
            }
            StatementKind::RuntimeFunctionDeclaration(..) => false,
            StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
            StatementKind::GpuFrame(_, _, _) => false,
            StatementKind::GpuFrameBlock(_) => false,
        }
    }

    /// Checks if an expression calls any host-forcing intrinsic.
    fn expr_forces_host(&self, expr: &Expression) -> bool {
        match &expr.node {
            ExpressionKind::Call(func_expr, args) => {
                if let ExpressionKind::Identifier(name, _) = &func_expr.node {
                    // Check if this is a host intrinsic
                    if matches!(
                        name.as_str(),
                        "println" | "print" | "printf" | "eprintln" | "eprint" | "input" | "readln"
                    ) {
                        return true;
                    }
                }
                args.iter().any(|arg| self.expr_forces_host(arg))
            }
            ExpressionKind::Binary(left, _, right) => {
                self.expr_forces_host(left) || self.expr_forces_host(right)
            }
            ExpressionKind::Unary(_, expr) => self.expr_forces_host(expr),
            ExpressionKind::Member(_, _) | ExpressionKind::Index(_, _) => {
                // Don't recurse; index/member access is buffer-touching, not host-forcing
                false
            }
            _ => false,
        }
    }

    /// Checks if a function body performs buffer-touching operations on params.
    /// Buffer-touching includes element indexing or capture in gpu forall.
    fn body_touches_param_buffer(
        &self,
        stmt: &Statement,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        match &stmt.node {
            StatementKind::Expression(expr) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }
            StatementKind::Variable(vars, _visibility) => {
                // Check if any initializer touches param buffer (e.g., let b = a where a is param)
                vars.iter().any(|v| {
                    v.initializer.as_ref().is_some_and(|e| {
                        self.expr_touches_param_buffer(e, param_names, params, context)
                    })
                })
            }
            StatementKind::If(cond, then_stmt, else_stmt, _if_type) => {
                self.expr_touches_param_buffer(cond, param_names, params, context)
                    || self.body_touches_param_buffer(then_stmt, param_names, params, context)
                    || else_stmt.as_ref().is_some_and(|s| {
                        self.body_touches_param_buffer(s, param_names, params, context)
                    })
            }
            StatementKind::While(cond, body_stmt, _while_type) => {
                self.expr_touches_param_buffer(cond, param_names, params, context)
                    || self.body_touches_param_buffer(body_stmt, param_names, params, context)
            }
            StatementKind::For(_vars, iterable, body_stmt) => {
                self.expr_touches_param_buffer(iterable, param_names, params, context)
                    || self.body_touches_param_buffer(body_stmt, param_names, params, context)
            }
            StatementKind::Forall {
                device: _,
                vars: _,
                iterable,
                body: body_stmt,
            } => {
                self.expr_touches_param_buffer(iterable, param_names, params, context)
                    || self.body_touches_param_buffer(body_stmt, param_names, params, context)
            }
            StatementKind::Return(expr_opt) => expr_opt.as_ref().is_some_and(|expr| {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }),
            StatementKind::Block(stmts) => stmts
                .iter()
                .any(|s| self.body_touches_param_buffer(s, param_names, params, context)),
            // Genuinely inert statement kinds
            StatementKind::Empty | StatementKind::Break | StatementKind::Continue => false,
            StatementKind::Use(_, _) | StatementKind::Type(_, _) => false,
            StatementKind::Enum(_, _, _, _, _, _) => false,
            StatementKind::Struct(_, _, _, _, _, _) => false,
            StatementKind::Class(_) => false,
            StatementKind::Trait(..) => false,
            StatementKind::FunctionDeclaration(_) => {
                // Nested function declarations don't reference params
                false
            }
            StatementKind::RuntimeFunctionDeclaration(..) => false,
            StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
            StatementKind::GpuFrame(_, _, _) => false,
            StatementKind::GpuFrameBlock(_) => false,
        }
    }

    /// Checks if an expression performs buffer-touching on a parameter.
    /// FAIL-CLOSED: Default is to reject (deny) unless explicitly whitelisted.
    /// The ONLY safe param position: call to .length() on a static array param.
    fn expr_touches_param_buffer(
        &self,
        expr: &Expression,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        match &expr.node {
            // SAFE WHITELIST: param.length() with zero arguments on static arrays only
            ExpressionKind::Call(func_expr, args) => {
                if args.is_empty() {
                    if let ExpressionKind::Member(base, member_expr) = &func_expr.node {
                        if let ExpressionKind::Identifier(method_name, _) = &member_expr.node {
                            if Self::is_gpu_metadata_method(method_name) {
                                if let ExpressionKind::Identifier(name, _) = &base.node {
                                    if param_names.contains(name) {
                                        // Safe only if param is a static Array<T,N>, not List<T>
                                        if self.param_is_static_array(name, params, context) {
                                            return false;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if self.is_launch_safe_callee(func_expr) {
                    return self.hand_off_touches_param_buffer(args, param_names, params, context);
                }
                // Any other call: check func and args for param usage
                self.expr_touches_param_buffer(func_expr, param_names, params, context)
                    || args.iter().any(|arg| {
                        self.expr_touches_param_buffer(arg, param_names, params, context)
                    })
            }

            // UNSAFE: parameter as index base
            ExpressionKind::Index(base, index) => {
                self.expr_touches_param_buffer(base, param_names, params, context)
                    || self.expr_touches_param_buffer(index, param_names, params, context)
            }

            // UNSAFE: binary operations containing param
            ExpressionKind::Binary(left, _, right) => {
                self.expr_touches_param_buffer(left, param_names, params, context)
                    || self.expr_touches_param_buffer(right, param_names, params, context)
            }

            // UNSAFE: unary operations
            ExpressionKind::Unary(_, expr) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }

            // UNSAFE: member access (other than .length() above)
            ExpressionKind::Member(expr, _) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }

            // UNSAFE: assignment/aliasing. The operator does not matter: the
            // operands of `x op y` are the target and the value checked here.
            ExpressionKind::Assignment(target, _op, value) => {
                // Check if assignment target or value references param
                let target_touches = match &**target {
                    crate::ast::expression::LeftHandSideExpression::Identifier(expr) => {
                        if let ExpressionKind::Identifier(name, _) = &expr.node {
                            param_names.contains(name)
                        } else {
                            false
                        }
                    }
                    crate::ast::expression::LeftHandSideExpression::Member(expr) => {
                        self.expr_touches_param_buffer(expr, param_names, params, context)
                    }
                    crate::ast::expression::LeftHandSideExpression::Index(expr) => {
                        self.expr_touches_param_buffer(expr, param_names, params, context)
                    }
                };
                target_touches
                    || self.expr_touches_param_buffer(value, param_names, params, context)
            }

            // UNSAFE: direct param identifier usage (forwarding, return, aliasing)
            ExpressionKind::Identifier(name, _) => param_names.contains(name),

            // UNSAFE: formatted strings contain param
            ExpressionKind::FormattedString(parts, _) => parts
                .iter()
                .any(|expr| self.expr_touches_param_buffer(expr, param_names, params, context)),

            // UNSAFE: param in collections
            ExpressionKind::List(elements) | ExpressionKind::Array(elements, _) => elements
                .iter()
                .any(|e| self.expr_touches_param_buffer(e, param_names, params, context)),
            ExpressionKind::Map(pairs) => pairs.iter().any(|(k, v)| {
                self.expr_touches_param_buffer(k, param_names, params, context)
                    || self.expr_touches_param_buffer(v, param_names, params, context)
            }),
            ExpressionKind::Tuple(elements) | ExpressionKind::Set(elements) => elements
                .iter()
                .any(|e| self.expr_touches_param_buffer(e, param_names, params, context)),

            // UNSAFE: lambda with param access
            ExpressionKind::Lambda(boxed) => {
                self.body_contains_param_identifier(&boxed.body, param_names, params, context)
            }

            // UNSAFE: logical operations with params
            ExpressionKind::Logical(left, _, right) => {
                self.expr_touches_param_buffer(left, param_names, params, context)
                    || self.expr_touches_param_buffer(right, param_names, params, context)
            }

            // UNSAFE: ranges with params
            ExpressionKind::Range(start, end, _range_type) => {
                self.expr_touches_param_buffer(start, param_names, params, context)
                    || end.as_ref().is_some_and(|e| {
                        self.expr_touches_param_buffer(e, param_names, params, context)
                    })
            }

            // UNSAFE: import paths can reference params
            ExpressionKind::ImportPath(parts, _) => parts
                .iter()
                .any(|part| self.expr_touches_param_buffer(part, param_names, params, context)),

            // UNSAFE: block expressions
            ExpressionKind::Block(stmts, expr) => {
                stmts
                    .iter()
                    .any(|s| self.body_contains_param_identifier(s, param_names, params, context))
                    || self.expr_touches_param_buffer(expr, param_names, params, context)
            }

            // UNSAFE: guard/cast/named argument/conditional/match/enum value can contain param
            ExpressionKind::Guard(_, expr) | ExpressionKind::Cast(expr, _) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }
            ExpressionKind::NamedArgument(_name, expr) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }
            ExpressionKind::Conditional(cond, then_expr, else_expr_opt, _if_type) => {
                self.expr_touches_param_buffer(cond, param_names, params, context)
                    || self.expr_touches_param_buffer(then_expr, param_names, params, context)
                    || else_expr_opt.as_ref().is_some_and(|e| {
                        self.expr_touches_param_buffer(e, param_names, params, context)
                    })
            }
            ExpressionKind::Match(expr, arms) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
                    || arms.iter().any(|arm| {
                        arm.guard.as_ref().is_some_and(|g| {
                            self.expr_touches_param_buffer(g, param_names, params, context)
                        }) || self.body_contains_param_identifier(
                            &arm.body,
                            param_names,
                            params,
                            context,
                        )
                    })
            }
            ExpressionKind::EnumValue(_name, args) => args
                .iter()
                .any(|arg| self.expr_touches_param_buffer(arg, param_names, params, context)),

            // SAFE: literals, type refs, super don't reference params
            ExpressionKind::Literal(_)
            | ExpressionKind::Type(_, _)
            | ExpressionKind::GenericType(_, _, _)
            | ExpressionKind::TypeDeclaration(_, _, _, _)
            | ExpressionKind::StructMember(_, _)
            | ExpressionKind::Super => false,
        }
    }

    /// Helper: checks if a body contains direct usage of a param identifier.
    fn body_contains_param_identifier(
        &self,
        stmt: &Statement,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        match &stmt.node {
            StatementKind::Expression(expr) => {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }
            StatementKind::Variable(vars, _visibility) => vars.iter().any(|v| {
                v.initializer.as_ref().is_some_and(|e| {
                    self.expr_touches_param_buffer(e, param_names, params, context)
                })
            }),
            StatementKind::If(cond, then_stmt, else_stmt, _if_type) => {
                self.expr_touches_param_buffer(cond, param_names, params, context)
                    || self.body_contains_param_identifier(then_stmt, param_names, params, context)
                    || else_stmt.as_ref().is_some_and(|s| {
                        self.body_contains_param_identifier(s, param_names, params, context)
                    })
            }
            StatementKind::While(cond, body_stmt, _while_type) => {
                self.expr_touches_param_buffer(cond, param_names, params, context)
                    || self.body_contains_param_identifier(body_stmt, param_names, params, context)
            }
            StatementKind::For(_vars, iterable, body_stmt) => {
                self.expr_touches_param_buffer(iterable, param_names, params, context)
                    || self.body_contains_param_identifier(body_stmt, param_names, params, context)
            }
            StatementKind::Forall {
                device: _,
                vars: _,
                iterable,
                body: body_stmt,
            } => {
                self.expr_touches_param_buffer(iterable, param_names, params, context)
                    || self.body_contains_param_identifier(body_stmt, param_names, params, context)
            }
            StatementKind::Return(expr_opt) => expr_opt.as_ref().is_some_and(|expr| {
                self.expr_touches_param_buffer(expr, param_names, params, context)
            }),
            StatementKind::Block(stmts) => stmts
                .iter()
                .any(|s| self.body_contains_param_identifier(s, param_names, params, context)),
            _ => false,
        }
    }

    /// Checks if a parameter's declared type is a static array `Array<T,N>`.
    /// Recognizes both forms: `[T;N]` sugar and `Array<T,N>` constructor.
    /// Returns false if the type is dynamic (List<T>) or cannot be determined.
    fn param_is_static_array(
        &self,
        param_name: &str,
        params: &[Parameter],
        _context: &Context,
    ) -> bool {
        let Some(param) = params.iter().find(|p| p.name == param_name) else {
            return false;
        };
        match &param.typ.node {
            ExpressionKind::Type(type_wrapped, _is_nullable) => {
                match &type_wrapped.kind {
                    // [T;N] sugar form
                    TypeKind::Array(_, _) => true,
                    // Array<T,N> constructor form
                    TypeKind::Custom(name, Some(_)) => {
                        use crate::ast::types::BuiltinCollectionKind;
                        BuiltinCollectionKind::from_name(name) == Some(BuiltinCollectionKind::Array)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Checks if a function body performs buffer-touching on params in HOST context.
    /// Returns true if params are accessed outside of forall bodies.
    fn body_touches_param_buffer_in_host_context(
        &self,
        stmt: &Statement,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        match &stmt.node {
            StatementKind::Expression(expr) => {
                self.expr_touches_param_buffer_in_host_context(expr, param_names, params, context)
            }
            StatementKind::Variable(vars, _visibility) => vars.iter().any(|v| {
                v.initializer.as_ref().is_some_and(|e| {
                    self.expr_touches_param_buffer_in_host_context(e, param_names, params, context)
                })
            }),
            StatementKind::If(cond, then_stmt, else_stmt, _if_type) => {
                self.expr_touches_param_buffer_in_host_context(cond, param_names, params, context)
                    || self.body_touches_param_buffer_in_host_context(
                        then_stmt,
                        param_names,
                        params,
                        context,
                    )
                    || else_stmt.as_ref().is_some_and(|s| {
                        self.body_touches_param_buffer_in_host_context(
                            s,
                            param_names,
                            params,
                            context,
                        )
                    })
            }
            StatementKind::While(cond, body_stmt, _while_type) => {
                self.expr_touches_param_buffer_in_host_context(cond, param_names, params, context)
                    || self.body_touches_param_buffer_in_host_context(
                        body_stmt,
                        param_names,
                        params,
                        context,
                    )
            }
            StatementKind::For(_vars, iterable, body_stmt) => {
                self.expr_touches_param_buffer_in_host_context(
                    iterable,
                    param_names,
                    params,
                    context,
                ) || self.body_touches_param_buffer_in_host_context(
                    body_stmt,
                    param_names,
                    params,
                    context,
                )
            }
            StatementKind::Forall {
                device: _,
                vars: _,
                iterable,
                body: _body_stmt,
            } => {
                // Forall body is device context: don't count touches inside it as host context
                // Only check the iterable expression (which is evaluated at host)
                self.expr_touches_param_buffer_in_host_context(
                    iterable,
                    param_names,
                    params,
                    context,
                )
            }
            StatementKind::Return(expr_opt) => expr_opt.as_ref().is_some_and(|expr| {
                self.expr_touches_param_buffer_in_host_context(expr, param_names, params, context)
            }),
            StatementKind::Block(stmts) => stmts.iter().any(|s| {
                self.body_touches_param_buffer_in_host_context(s, param_names, params, context)
            }),
            // Inert statement kinds
            StatementKind::Empty | StatementKind::Break | StatementKind::Continue => false,
            StatementKind::Use(_, _) | StatementKind::Type(_, _) => false,
            StatementKind::Enum(_, _, _, _, _, _) => false,
            StatementKind::Struct(_, _, _, _, _, _) => false,
            StatementKind::Class(_) => false,
            StatementKind::Trait(..) => false,
            StatementKind::FunctionDeclaration(_) => false,
            StatementKind::RuntimeFunctionDeclaration(..) => false,
            StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
            StatementKind::GpuFrame(_, _, _) => false,
            StatementKind::GpuFrameBlock(_) => false,
        }
    }

    /// Checks if an expression performs buffer-touching on params in HOST context.
    fn expr_touches_param_buffer_in_host_context(
        &self,
        expr: &Expression,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        // Same checks as the original expr_touches_param_buffer
        self.expr_touches_param_buffer(expr, param_names, params, context)
    }

    /// Checks if a function body performs buffer-touching on params in DEVICE context.
    /// Returns true if params are accessed ONLY inside forall bodies.
    fn body_touches_param_buffer_in_device_context(
        &self,
        stmt: &Statement,
        param_names: &std::collections::HashSet<String>,
        params: &[Parameter],
        context: &Context,
    ) -> bool {
        match &stmt.node {
            StatementKind::Expression(_expr) => {
                // Expression outside forall is not device context
                false
            }
            StatementKind::Variable(_vars, _visibility) => {
                // Variable declaration outside forall is not device context
                false
            }
            StatementKind::If(_cond, then_stmt, else_stmt, _if_type) => {
                self.body_touches_param_buffer_in_device_context(
                    then_stmt,
                    param_names,
                    params,
                    context,
                ) || else_stmt.as_ref().is_some_and(|s| {
                    self.body_touches_param_buffer_in_device_context(
                        s,
                        param_names,
                        params,
                        context,
                    )
                })
            }
            StatementKind::While(_cond, body_stmt, _while_type) => self
                .body_touches_param_buffer_in_device_context(
                    body_stmt,
                    param_names,
                    params,
                    context,
                ),
            StatementKind::For(_vars, _iterable, body_stmt) => {
                // For loops are not device context (CPU)
                self.body_touches_param_buffer_in_device_context(
                    body_stmt,
                    param_names,
                    params,
                    context,
                )
            }
            StatementKind::Forall {
                device: _,
                vars: _,
                iterable: _,
                body: body_stmt,
            } => {
                // Inside forall body: any buffer touching here is device context
                self.body_touches_param_buffer(body_stmt, param_names, params, context)
            }
            StatementKind::Return(_expr_opt) => {
                // Return outside forall is not device context
                false
            }
            StatementKind::Block(stmts) => stmts.iter().any(|s| {
                self.body_touches_param_buffer_in_device_context(s, param_names, params, context)
            }),
            // Inert statement kinds
            StatementKind::Empty | StatementKind::Break | StatementKind::Continue => false,
            StatementKind::Use(_, _) | StatementKind::Type(_, _) => false,
            StatementKind::Enum(_, _, _, _, _, _) => false,
            StatementKind::Struct(_, _, _, _, _, _) => false,
            StatementKind::Class(_) => false,
            StatementKind::Trait(..) => false,
            StatementKind::FunctionDeclaration(_) => false,
            StatementKind::RuntimeFunctionDeclaration(..) => false,
            StatementKind::IntrinsicFunctionDeclaration(_, _, _, _, _) => false,
            StatementKind::GpuFrame(_, _, _) => false,
            StatementKind::GpuFrameBlock(_) => false,
        }
    }

    /// Validates parameter residency annotations.
    /// A `gpu fn` with an explicit `host` parameter annotation is a conflict.
    fn validate_parameter_residencies(
        &mut self,
        params: &[Parameter],
        properties: &FunctionProperties,
    ) {
        if properties.is_gpu {
            for param in params {
                if let Some(BindingResidency::Host) = param.residency {
                    self.report_error(DiagnosticCode::TypFunctionSignature,
                        format!(
                            "conflict: parameter '{}' cannot be explicitly marked 'host' in a gpu function",
                            param.name
                        ),
                        param.typ.span,
                    );
                }
            }
        }
    }
}

/// Whether `arg`, a call's argument, is one of `param_names` written whole,
/// by position or by name.
fn is_parameter_handed_whole(
    arg: &Expression,
    param_names: &std::collections::HashSet<String>,
) -> bool {
    let value = if let ExpressionKind::NamedArgument(_, value) = &arg.node {
        value.as_ref()
    } else {
        arg
    };
    matches!(&value.node, ExpressionKind::Identifier(name, _) if param_names.contains(name))
}
