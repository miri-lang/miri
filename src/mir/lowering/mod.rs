// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering - converts AST to MIR (Mid-level Intermediate Representation).
//!
//! This module is organized into focused sub-modules:
//! - `context`: Lowering context and state management
//! - `control_flow`: Control flow constructs (if, while, for, break, continue)
//! - `expression`: Expression lowering (~1600 lines)
//! - `statement`: Statement lowering (~350 lines)
//! - `variable`: Variable declaration lowering
//! - `helpers`: Utility functions (resolve_type, bind_pattern, etc.)

pub(crate) mod atomic_writes;
pub mod class_instantiations;
pub mod compilation_ids;
pub(crate) mod constant_table;
pub mod constructors;
pub mod context;
pub mod control_flow;
pub mod copy_guard;
mod derived_hash_call;
mod derived_operator_call;
pub mod dispatch;
pub mod dispatch_symbols;
mod drop_hook_call;
pub mod element_equality;
pub mod expression;
pub(crate) mod field_groups;
pub mod forall_cpu;
pub mod forall_gpu;
mod fresh_value_slots;
mod generic_method_calls;
pub mod gpu_frame;
mod held_by_path;
pub mod helpers;
pub mod inherited_instantiation;
pub mod instance_demand;
pub mod instantiation_limits;
mod integer_ranges;
mod interrupted_evaluations;
mod iterator_loop;
mod kept_parameters;
pub mod kernel_launch;
pub mod loops;
pub mod method_dispatch;
mod out_places;
pub mod reduce_gpu;
pub mod requests;
mod residency_calls;
mod runtime_writes;
pub(crate) mod sequencing;
pub mod slot_adapters;
pub mod statement;
mod stepped_range;
pub(crate) mod stored_values;
mod tuple_captures;
pub mod variable;
pub mod vtable_demand;
pub(crate) mod wrapped_bindings;
mod written_loop;
mod written_parameters;
mod written_receiver;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::node::IdNode;
use crate::ast::statement::{FunctionDeclarationData, Statement, StatementKind};
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{Type, TypeKind, SELF_TYPE_NAME, TUPLE_TYPE_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lambda::LambdaInfo;
use crate::mir::{
    BinOp, Body, Constant, Discriminant, ExecutionModel, LocalDecl, Operand, Place, Rvalue,
    StatementKind as MirStatementKind, StorageClass, Terminator, TerminatorKind,
};
use crate::type_checker::context::GenericDefinition;
use crate::type_checker::{DeclaredFunction, TypeChecker};
pub use requests::{Lowered, LoweringRequests};
use std::collections::HashMap;

// Re-export commonly used items from submodules
pub(crate) use crate::mir::instantiation::{
    apply_generic_sub, has_a_monomorphized_spelling, instantiated_member_type,
    instantiation_argument, is_monomorphizable_type_argument, is_monomorphized_instantiation,
    monomorphized_arguments, type_argument,
};
pub use compilation_ids::{new_shared_compilation_ids, SharedCompilationIds};
pub use context::LoweringContext;
use context::NameBinding;
pub use expression::lower_expression;
pub use generic_method_calls::lower_generic_method_copy;
pub use helpers::{
    bind_pattern, literal_to_u128, lower_body_as_return, lower_to_local, resolve_argument_type,
    resolve_type,
};
use kept_parameters::KeptParameterBindings;
use requests::ArgumentResidency;
use residency_calls::push_grouped_parameter;
pub use statement::lower_statement;
use written_parameters::copy_written_parameters;

/// Lower an AST function declaration to a MIR Body.
///
/// This is the main entry point for MIR lowering. It creates a lowering context,
/// processes parameters, emits guard checks, and lowers the function body.
///
/// # Arguments
///
/// * `ast_func` - The AST statement containing the function declaration
/// * `tc` - The type checker, used to resolve types and look up definitions
/// * `is_release` - Whether this is a release build (strips debug names)
/// * `inject_allocator` - Whether to inject an implicit allocator parameter
///
/// # Errors
///
/// Returns `LoweringError` if the statement is not a function declaration,
/// if expression lowering fails, or if the resulting MIR fails validation.
/// Resolve a function's return type: explicit annotation, then the type
/// checker's inferred function type, else `void`.
fn resolve_function_return_type(
    tc: &TypeChecker,
    ret_type_expr: Option<&Expression>,
    name: &str,
    span: crate::error::syntax::Span,
) -> Type {
    if let Some(ret_expr) = ret_type_expr {
        return resolve_declared_annotation(tc, ret_expr);
    }
    match tc.get_variable_type(name).map(|t| &t.kind) {
        Some(TypeKind::Function(func)) => match &func.return_type {
            Some(rt) => resolve_type(tc, rt),
            None => Type::new(TypeKind::Void, span),
        },
        _ => Type::new(TypeKind::Void, span),
    }
}

/// A written return or parameter type in the canonical form the body's slot
/// for it needs.
///
/// `Option<int?>` reaches lowering as a named type with an argument, not as an
/// optional. Left that way, a `return` into the slot cannot tell that the value
/// must be boxed as `Some`, so a bare or one-layer-short optional is stored raw
/// and the caller reads its payload as the address of an optional. A parameter
/// left that way reads as a value no optional holds, so storing it into an
/// optional local wraps it in a second `Some`.
fn resolve_declared_annotation(tc: &TypeChecker, annotation: &Expression) -> Type {
    variable::canonical_declared_type(tc, &resolve_type(tc, annotation))
}

pub fn lower_function(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
) -> Result<Lowered, LoweringError> {
    lower_function_with_compilation_ids(
        ast_func,
        tc,
        is_release,
        inject_allocator,
        new_shared_compilation_ids(),
    )
}

/// Lower a function while allocating any GPU kernel names from `compilation_ids`,
/// the compilation-wide sequence. The compilation driver passes one shared
/// namer for every body so kernel names are unique within the build and stable
/// across builds; [`lower_function`] wraps this with a private per-call namer.
pub fn lower_function_with_compilation_ids(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_function_body(ast_func, tc, is_release, inject_allocator, compilation_ids)
        .map_err(|error| in_declaring_file(error, ast_func, tc))
}

/// `error`, raised lowering the body of `declaration`, rendered against the
/// file that declares it: a span indexes the file it was read from, and an
/// imported body's span means nothing against the program's own file.
fn in_declaring_file(
    error: LoweringError,
    declaration: &Statement,
    tc: &TypeChecker,
) -> LoweringError {
    error.in_source(tc.declaration_source(declaration.id))
}

fn lower_function_body(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    let decl = function_declaration(ast_func)?;
    let execution_model = resolve_execution_model(&decl.properties);

    // A `gpu fn`'s declared/inferred return type is `Kernel` — the host-side
    // launch handle produced by referencing the kernel, not a value the device
    // code returns. The device body itself returns nothing, so its MIR return
    // local is `void` (writes flow to `out` storage buffers, not a return slot).
    let ret_ty = if execution_model == ExecutionModel::GpuKernel {
        Type::new(TypeKind::Void, ast_func.span)
    } else {
        let written = decl.return_type.as_deref();
        resolve_function_return_type(tc, written, &decl.name, ast_func.span)
    };

    // Initialize lowering context
    let body = Body::new(decl.params.len(), ast_func.span, execution_model);
    let mut ctx = LoweringContext::new(body, tc, is_release);
    ctx.use_compilation_ids(compilation_ids);
    ctx.read_source_of(ast_func)?;
    // Populate generic type parameter names so that `Body::holds_counted` can
    // distinguish unresolved generic placeholders from concrete user types.
    ctx.body.generics.type_params = collect_type_params(decl, tc);
    ctx.body.generics.open_params = ctx.body.generics.type_params.clone();
    let source = FunctionSource::of(decl, ast_func);
    lower_declared_body(ctx, source, ret_ty, inject_allocator)
}

/// A function as its body is lowered from: the one a statement declares, or
/// the lambda literal a `let` binds to a name.
#[derive(Clone, Copy)]
pub(crate) struct FunctionSource<'a> {
    /// The id of the statement or the literal.
    pub(crate) declaration: usize,
    pub(crate) name: &'a str,
    pub(crate) params: &'a [crate::ast::common::Parameter],
    pub(crate) body: Option<&'a Statement>,
    pub(crate) properties: &'a crate::ast::common::FunctionProperties,
    pub(crate) span: Span,
}

impl<'a> FunctionSource<'a> {
    /// The function `decl`, which `statement` declares.
    pub(crate) fn of(decl: &'a FunctionDeclarationData, statement: &Statement) -> Self {
        Self {
            declaration: statement.id,
            name: &decl.name,
            params: &decl.params,
            body: decl.body.as_deref(),
            properties: &decl.properties,
            span: statement.span,
        }
    }
}

/// Lower `function`, which the body `parent` is lowering declares as
/// `source`, as a function of its own returning `return_type`, exactly as a
/// top-level function is lowered, and keep it beside that body: the one body
/// device code reaches, which every body calls directly. The type checker
/// admitted it only because it captures nothing, so it takes exactly the
/// parameters it declares. The functions its body declares and reads are
/// lowered the same way in turn ([`LoweringContext::lowers_device_code`]).
pub(crate) fn lower_nested_function(
    parent: &mut LoweringContext,
    function: &DeclaredFunction,
    source: FunctionSource<'_>,
    return_type: Type,
) -> Result<(), LoweringError> {
    let execution_model = resolve_execution_model(source.properties);
    let body = Body::new(source.params.len(), source.span, execution_model);
    let mut ctx = LoweringContext::new(body, parent.type_checker, parent.is_release);
    ctx.use_compilation_ids(parent.compilation_ids.clone());
    ctx.read_source_like(parent);
    ctx.inherit_instantiation(parent);
    ctx.lowers_device_code = true;
    let lowered = lower_declared_body(ctx, source, return_type, true)?;
    parent.lambda_bodies.push(LambdaInfo {
        symbol: parent.function_symbol(function),
        body: lowered.body,
        requests: lowered.requests,
        captures: Vec::new(),
    });
    parent.lambda_bodies.extend(lowered.lambdas);
    Ok(())
}

/// The declaration `ast_func` makes, which every caller here hands a
/// function declaration.
fn function_declaration(ast_func: &Statement) -> Result<&FunctionDeclarationData, LoweringError> {
    let StatementKind::FunctionDeclaration(decl) = &ast_func.node else {
        return Err(LoweringError::unsupported_statement(
            "Expected FunctionDeclaration".to_string(),
            ast_func.span,
        ));
    };
    Ok(decl)
}

/// Lower `source` into `ctx`, set up for it with its source file and the
/// type parameters it reads: its parameters, the allocator when
/// `inject_allocator` asks for it, and its body returning `ret_ty`.
fn lower_declared_body(
    mut ctx: LoweringContext,
    source: FunctionSource<'_>,
    ret_ty: Type,
    inject_allocator: bool,
) -> Result<Lowered, LoweringError> {
    let FunctionSource {
        declaration,
        name,
        params,
        body,
        span,
        ..
    } = source;

    // _0: Return value
    ctx.body.new_local(LocalDecl::new(ret_ty.clone(), span));

    // Lower parameters and record out-param flags.
    ctx.body.signature.out_params = params.iter().map(|p| p.is_out).collect();
    for param in params.iter() {
        let param_ty = ctx.declared_type(&param.typ);
        ctx.push_param(param.name.clone(), param_ty, param.typ.span);
    }
    assign_gpu_param_storage_classes(&mut ctx, params.len());

    // Implicit Allocator Injection — supports the "Call Site Allocator Injection" strategy.
    // GPU kernels run device-side and have no CPU allocator, so they never carry
    // the implicit param (the WGSL backend would otherwise see an unmappable param).
    if inject_allocator && ctx.body.execution_model != ExecutionModel::GpuKernel {
        inject_allocator_param(&mut ctx, name, span);
    }

    let owned =
        kept_parameters::record_and_bind_kept_parameters(&mut ctx, declaration, params, span)?;
    let copies = copy_written_parameters(&mut ctx, params);

    // Emit guard checks for parameters with guards
    emit_parameter_guards(&mut ctx, name, params)?;

    // Lower body with support for implicit return
    if let Some(body) = body {
        lower_body_as_return(&mut ctx, body, &ret_ty)?;
    }
    copies.close(&mut ctx, span);
    owned.close(&mut ctx, span);

    finalize_body(&mut ctx, span)
}

/// The substitution that reads `Self` as `self_type`, the class a body is
/// lowered for.
///
/// `Self` names no declared type, so codegen would find no layout for it: a
/// projection off a binding left at `Self` would read every field at the
/// wrong offset, and reference counting would take the value for an
/// uncounted parameter. Every type a class body declares is read through this
/// map with [`apply_generic_sub`], which walks every type that can nest one.
/// The pin stays out of a body's `generic_subs`, so it never changes the
/// symbol a body is named by or whether it counts as an instantiation.
pub(crate) fn self_substitution(self_type: &Type) -> HashMap<String, Type> {
    HashMap::from([(SELF_TYPE_NAME.to_string(), self_type.clone())])
}

/// The type `Self` reads as in a body lowered for `self_type`.
///
/// The body a generic class shares among its instantiations is lowered for
/// the class named bare, yet `Self` there is the class at its own open
/// parameters (`G<U>`), as the checker types `self` in the class's own
/// methods. Read as the bare name instead, a trait default's `Holder<Self>`
/// would name `Holder<G>`: an instance with no type arguments that no copy
/// can lay out, which the shared body would then ask to be built. Only a
/// trait default's copy reads `Self` through this: a class's own methods were
/// checked with `Self` already at the class's parameters.
fn self_reading(tc: &TypeChecker, self_type: &Type) -> Type {
    let TypeKind::Custom(class_name, None) = &self_type.kind else {
        return self_type.clone();
    };
    let own =
        inherited_instantiation::own_parameters_as_arguments(tc.type_definitions(), class_name);
    if own.is_empty() {
        return self_type.clone();
    }
    let args = own
        .into_iter()
        .map(|param| IdNode::new(0, TypeArgKind::Type(Box::new(param), false), self_type.span))
        .collect();
    Type::new(
        TypeKind::Custom(class_name.clone(), Some(args)),
        self_type.span,
    )
}

/// Whether `method_name` lowered for `self_type` is the copy of a trait
/// default the class inherits rather than a method a class declares.
fn is_trait_default_copy(tc: &TypeChecker, self_type: &Type, method_name: &str) -> bool {
    let TypeKind::Custom(class_name, _) = &self_type.kind else {
        return false;
    };
    matches!(
        crate::type_checker::context::resolve_method_source(
            tc.type_definitions(),
            class_name,
            method_name
        ),
        Some(crate::type_checker::context::MethodSource::Default(_))
    )
}

/// Whether `ty` spells `Self` anywhere: a trait's `Self` parameter, as the
/// checker resolves it, or the bare keyword, as a signature writes it.
pub(crate) fn spells_self(ty: &Type) -> bool {
    let names_self = |kind: &TypeKind| {
        matches!(kind, TypeKind::Generic(name, _) | TypeKind::Custom(name, None)
            if name == SELF_TYPE_NAME)
    };
    crate::type_checker::instantiation_requirements::spells_a_type(&ty.kind, &names_self)
}

/// `ty` with `Self` read as `self_type`; a type naming no `Self` is
/// returned as it is, without building a substitution.
pub(crate) fn read_self_as(ty: &Type, self_type: &Type) -> Type {
    if !spells_self(ty) {
        return ty.clone();
    }
    apply_generic_sub(ty, &self_substitution(self_type))
}

// The three helpers below are the shared substitution machinery for generic
// class monomorphization. `build_class_generic_substitution` drives constructor
// field-type substitution; the single-type and `type_params`-rebuild
// convenience wrappers are not yet consumed and carry a dead-code allowance
// until their step lands.

/// Build the substitution map from a generic class's declared parameters to the
/// concrete type arguments of a resolved instantiation.
///
/// `resolved_class_ty` is the resolved `Custom(name, Some(args))` produced by
/// type resolution: each argument expression wraps a concrete `Type`
/// (`ExpressionKind::Type`). Every declared generic (`T`, `K`, …) is paired
/// positionally with its argument, extracted through
/// [`TypeChecker::extract_type_from_expression`] so no type-name string table is
/// hand-rolled. A value-generic (size) slot whose argument is not a type
/// expression is skipped, leaving that name unmapped.
pub(crate) fn build_class_generic_substitution(
    tc: &TypeChecker,
    def_generics: &[GenericDefinition],
    resolved_class_ty: &Type,
) -> HashMap<String, Type> {
    let mut subs = HashMap::new();
    let TypeKind::Custom(_, Some(args)) = &resolved_class_ty.kind else {
        return subs;
    };
    for (generic, arg) in def_generics.iter().zip(args) {
        if let Ok(concrete) = tc.extract_type_from_argument(arg) {
            subs.insert(generic.name.clone(), concrete);
        }
    }
    subs
}

/// Substitute a generic class's parameters inside a single field/return `Type`.
///
/// Convenience over [`build_class_generic_substitution`] + [`apply_generic_sub`]
/// for the single-type case (a field type, a method return type). Callers that
/// substitute many types should build the map once and reuse [`apply_generic_sub`].
#[allow(dead_code)]
pub(crate) fn substitute_class_generics(
    tc: &TypeChecker,
    def_generics: &[GenericDefinition],
    resolved_class_ty: &Type,
    ty: &Type,
) -> Type {
    let subs = build_class_generic_substitution(tc, def_generics, resolved_class_ty);
    apply_generic_sub(ty, &subs)
}

/// Rebuild a monomorphized class body's `type_params`, dropping every generic
/// name pinned to a concrete type by `subs`.
///
/// The names left behind are the still-opaque generics — an unsubstituted
/// value-generic size or a nested generic — that RC insertion must keep treating as
/// unresolved. A substituted scalar `T` is removed so RC insertion sees it as the
/// concrete scalar the instantiation monomorphized to rather than an opaque
/// (managed) placeholder.
#[allow(dead_code)]
pub(crate) fn rebuild_class_type_params(
    def_generics: &[GenericDefinition],
    subs: &HashMap<String, Type>,
) -> Vec<String> {
    def_generics
        .iter()
        .map(|generic| generic.name.clone())
        .filter(|name| !subs.contains_key(name))
        .collect()
}

/// Whether a per-instantiation body can be named for a receiver typed `kind`.
///
/// Only the class-reference spelling (`Custom("List", Some([...]))`) carries the
/// arguments a mangled symbol is built from; the canonical variants
/// (`TypeKind::List(...)`) name no arguments to mangle. Every argument must have
/// a token too — a type argument's type, or a value generic's constant.
pub(crate) fn can_be_monomorphized_at(kind: &TypeKind) -> bool {
    let TypeKind::Custom(_, Some(args)) = kind else {
        return false;
    };
    args.iter()
        .all(crate::mir::symbol::token::argument_has_a_mangled_token)
}

/// Lower a generic function with concrete type substitutions to produce a
/// specialised MIR Body.
///
/// This is used by the monomorphisation pass in the pipeline after all call
/// sites have been lowered. `mangled_name` is the already-computed symbol
/// (e.g. `identity__int`) and `subs` maps each generic parameter name to its
/// concrete type.
/// Resolve a generic function's return type (same precedence as
/// [`resolve_function_return_type`]) with the generic substitution applied.
fn resolve_generic_return_type(
    tc: &TypeChecker,
    ret_type_expr: Option<&Expression>,
    name: &str,
    span: crate::error::syntax::Span,
    subs: &HashMap<String, Type>,
) -> Type {
    if let Some(ret_expr) = ret_type_expr {
        return apply_generic_sub(&resolve_declared_annotation(tc, ret_expr), subs);
    }
    match tc.get_variable_type(name).map(|t| &t.kind) {
        Some(TypeKind::Function(func)) => match &func.return_type {
            Some(rt) => apply_generic_sub(&resolve_type(tc, rt), subs),
            None => Type::new(TypeKind::Void, span),
        },
        _ => Type::new(TypeKind::Void, span),
    }
}

pub fn lower_generic_instantiation(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    subs: &HashMap<String, Type>,
) -> Result<Lowered, LoweringError> {
    lower_generic_instantiation_with_compilation_ids(
        ast_func,
        tc,
        is_release,
        inject_allocator,
        subs,
        new_shared_compilation_ids(),
    )
}

/// [`lower_generic_instantiation`] that allocates GPU kernel names from the
/// compilation-wide `compilation_ids` instead of a private per-call one.
pub fn lower_generic_instantiation_with_compilation_ids(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    subs: &HashMap<String, Type>,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_instantiation_core(
        ast_func,
        tc,
        is_release,
        inject_allocator,
        subs,
        &[],
        compilation_ids,
    )
}

/// Lower a residency-specialized instantiation of a `GpuLaunchSafe` function.
///
/// `arguments[i]` says where the argument parameter `i` receives at the call
/// site lives. Stamping its persistent device handle (and `Gpu` residency) on
/// the parameter local before the body is lowered means the body's `forall`
/// capture resolves to that same device buffer — the whole GPU launch path is
/// reused unchanged. A gpu-resident struct arrives as its fields, so its
/// parameter is one parameter per field here. A generic function
/// is specialized at the instantiation `subs` the call reaches, so its kernels
/// are compiled at those types; `subs` is empty for a function that is not
/// generic. The closures written in the body are emitted again for each
/// specialization, so `arguments` reaches their symbols too: the residency
/// pattern tells apart the copies of lowerings at one instantiation.
pub fn lower_residency_instantiation_with_compilation_ids(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    subs: &HashMap<String, Type>,
    arguments: &[ArgumentResidency],
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_instantiation_core(
        ast_func,
        tc,
        is_release,
        inject_allocator,
        subs,
        arguments,
        compilation_ids,
    )
}

/// Shared core for generic and residency instantiations. `subs` monomorphizes
/// generic type parameters; `arguments` stamps device handles onto gpu-
/// resident parameters. The two axes are independent and may combine.
fn lower_instantiation_core(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    subs: &HashMap<String, Type>,
    arguments: &[ArgumentResidency],
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_instantiation_body(
        ast_func,
        tc,
        is_release,
        inject_allocator,
        subs,
        arguments,
        compilation_ids,
    )
    .map_err(|error| in_declaring_file(error, ast_func, tc))
}

fn lower_instantiation_body(
    ast_func: &Statement,
    tc: &TypeChecker,
    is_release: bool,
    inject_allocator: bool,
    subs: &HashMap<String, Type>,
    arguments: &[ArgumentResidency],
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    let StatementKind::FunctionDeclaration(decl) = &ast_func.node else {
        return Err(LoweringError::unsupported_statement(
            "Expected FunctionDeclaration".to_string(),
            ast_func.span,
        ));
    };
    let name = &decl.name;
    let params = &decl.params;
    let ret_type_expr = &decl.return_type;
    let body_stmt = &decl.body;
    let props = &decl.properties;

    let ret_ty =
        resolve_generic_return_type(tc, ret_type_expr.as_deref(), name, ast_func.span, subs);

    let execution_model = resolve_execution_model(props);

    let body = Body::new(params.len(), ast_func.span, execution_model);
    let mut ctx = LoweringContext::new(body, tc, is_release);
    ctx.use_compilation_ids(compilation_ids);
    ctx.read_source_of(ast_func)?;

    // A parameter `subs` binds to a concrete type is no placeholder in this
    // body: a type spelling its name names the program's type of that name,
    // which a module's parameter may share. Only the parameters the
    // substitution leaves open are laid out and counted as placeholders.
    let (open_params, bound_params) = substitution_parameters(subs, tc);
    ctx.body.generics.type_params = open_params.clone();
    ctx.body.generics.open_params = open_params;
    ctx.body.generics.bound_params = bound_params;
    // Carry the substitution so that a type the type checker recorded against
    // the generic parameter — an operand of an operator, an intrinsic element
    // read — resolves to the instantiation's concrete type. Without it the
    // operator dispatch sees a parameter that names no class and compares the
    // operands' addresses.
    ctx.generic_subs = subs.clone();

    // _0: Return value (concrete type)
    ctx.body
        .new_local(LocalDecl::new(ret_ty.clone(), ast_func.span));

    declare_instantiation_parameters(&mut ctx, params, arguments);
    stamp_residency_param_handles(&mut ctx, &ArgumentResidency::handles(arguments));
    ctx.residency_handles = ArgumentResidency::named_by(arguments);
    let operand_count = ctx.body.arg_count;
    assign_gpu_param_storage_classes(&mut ctx, operand_count);

    if inject_allocator {
        inject_allocator_param(&mut ctx, name, ast_func.span);
    }

    let owned = if takes_fields(arguments) {
        // Such a function names its parameters only in its `forall` bodies
        // and in calls of functions that do too, so it keeps none of them.
        KeptParameterBindings::none()
    } else {
        kept_parameters::record_and_bind_kept_parameters(
            &mut ctx,
            ast_func.id,
            params,
            ast_func.span,
        )?
    };
    let copies = copy_written_parameters(&mut ctx, params);

    emit_parameter_guards(&mut ctx, name, params)?;

    if let Some(body_box) = body_stmt {
        lower_body_as_return(&mut ctx, body_box, &ret_ty)?;
    }
    copies.close(&mut ctx, ast_func.span);
    owned.close(&mut ctx, ast_func.span);

    finalize_body(&mut ctx, ast_func.span)
}

/// Whether one of `arguments` is a struct handed as its fields.
fn takes_fields(arguments: &[ArgumentResidency]) -> bool {
    (arguments.iter()).any(|argument| matches!(argument, ArgumentResidency::Fields(_)))
}

/// Declares `params`, each type read at the instantiation `ctx` lowers, and
/// records which are `out`. A parameter whose argument arrives as the fields
/// of a gpu-resident struct is one parameter per field, each `out` when the
/// struct is.
fn declare_instantiation_parameters(
    ctx: &mut LoweringContext,
    params: &[crate::ast::common::Parameter],
    arguments: &[ArgumentResidency],
) {
    let mut out_params = Vec::with_capacity(params.len());
    for (position, param) in params.iter().enumerate() {
        let declared = resolve_declared_annotation(ctx.type_checker, &param.typ);
        let ty = apply_generic_sub(&declared, &ctx.generic_subs);
        let span = param.typ.span;
        let first = ctx.body.local_decls.len();
        let is_split = matches!(arguments.get(position), Some(ArgumentResidency::Fields(_)))
            && push_grouped_parameter(ctx, &param.name, &ty, span);
        if !is_split {
            ctx.push_param(param.name.clone(), ty, span);
        }
        let operands = ctx.body.local_decls.len() - first;
        out_params.extend(std::iter::repeat_n(param.is_out, operands));
    }
    ctx.body.arg_count = out_params.len();
    ctx.body.signature.out_params = out_params;
}

/// Stamp the caller's device handle and `Gpu` residency onto each specialized
/// parameter local. Parameter `i` lives at local `i + 1` (`_0` is the return
/// slot). A `None` entry leaves the parameter host-resident.
fn stamp_residency_param_handles(
    ctx: &mut LoweringContext,
    param_handles: &[Option<crate::mir::body::DeviceHandleId>],
) {
    for (i, handle) in param_handles.iter().enumerate() {
        let Some(handle) = handle else { continue };
        let local = i + 1;
        if local < ctx.body.local_decls.len() {
            ctx.body.local_decls[local].device_handle = Some(*handle);
            ctx.body.local_decls[local].residency = crate::mir::body::BindingResidency::Gpu;
            // The parameter borrows the caller's device buffer; it must not be
            // released when the specialized body's scope exits.
            ctx.body.local_decls[local].device_handle_borrowed = true;
        }
    }
}

/// Lower a stdlib class method to a MIR Body.
///
/// Unlike [`lower_function`], this variant:
/// - Prepends an implicit `self` parameter (registered in `variable_map`)
/// - Registers the allocator in the function ABI (`body.arg_count`) but NOT in
///   the lowering context's `variable_map`
///
/// Keeping the allocator out of `variable_map` prevents the auto-injector from
/// appending it to calls to runtime C functions inside the method body. Those C
/// functions do not accept an allocator parameter.
///
/// # Arguments
///
/// * `ast_method` - The AST statement containing the method declaration
/// * `self_type` - The type of the implicit `self` parameter
/// * `tc` - The type checker, used to resolve types and look up definitions
/// * `is_release` - Whether this is a release build (strips debug names)
///
/// # Errors
///
/// Returns `LoweringError` if the statement is not a function declaration,
/// if expression lowering fails, or if the resulting MIR fails validation.
/// Enum/class-level generic names (e.g. `T`, `E` from `Result<T, E>`) declared
/// on the receiver's type definition. `collect_type_params` only catches
/// `TypeKind::Generic`, missing names that resolve to `Custom("T", None)` for
/// enum/class methods; reading them from the type definition closes that gap so
/// RC insertion does not treat unresolved placeholders as concrete heap-managed types.
fn class_level_generic_names(self_type: &Type, tc: &TypeChecker) -> Vec<String> {
    if let (TypeKind::Option(_), Some(optional)) = (&self_type.kind, tc.optional_enum()) {
        return vec![optional.parameter.clone()];
    }
    let TypeKind::Custom(class_name, _) = &self_type.kind else {
        return Vec::new();
    };
    let Some(type_def) = tc.type_definitions().get(class_name.as_str()) else {
        return Vec::new();
    };
    let generics = match type_def {
        crate::type_checker::context::TypeDefinition::Enum(ed) => ed.generics.as_deref(),
        crate::type_checker::context::TypeDefinition::Class(cd) => cd.generics.as_deref(),
        _ => None,
    };
    generics
        .map(|gens| gens.iter().map(|g| g.name.clone()).collect())
        .unwrap_or_default()
}

pub fn lower_class_method(
    ast_method: &Statement,
    self_type: Type,
    tc: &TypeChecker,
    is_release: bool,
) -> Result<Lowered, LoweringError> {
    lower_class_method_impl(
        ast_method,
        self_type,
        tc,
        is_release,
        &HashMap::new(),
        new_shared_compilation_ids(),
    )
}

/// [`lower_class_method`] that allocates GPU kernel names from the
/// compilation-wide `compilation_ids` instead of a private per-call one.
pub fn lower_class_method_with_compilation_ids(
    ast_method: &Statement,
    self_type: Type,
    tc: &TypeChecker,
    is_release: bool,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_class_method_impl(
        ast_method,
        self_type,
        tc,
        is_release,
        &HashMap::new(),
        compilation_ids,
    )
}

/// Lower a class method with `self` typed as `self_type` and every generic
/// parameter its body names read through `subs`: the return type, parameter
/// types and `type_params` are rebuilt through it, so a scalar `T` pinned to a
/// concrete type is no longer an opaque managed placeholder.
///
/// A class's copy of a trait default it inherits passes what its `extends`
/// and `implements` clauses pin the trait's own parameters to: `class Impl
/// implements Op<int>` leaves no type argument on the receiver, yet fixes
/// `Op`'s `T`, and a bare `T` would be an opaque managed value released as
/// one. An instantiation's copy passes that instantiation's arguments as well,
/// while `self_type` carries the class's own — so a trait parameter sharing a
/// class parameter's name reads the trait's pin in the body without retyping
/// `self`.
pub fn lower_class_method_at_with_compilation_ids(
    ast_method: &Statement,
    self_type: Type,
    tc: &TypeChecker,
    is_release: bool,
    pinned: &HashMap<String, Type>,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_class_method_impl(
        ast_method,
        self_type,
        tc,
        is_release,
        pinned,
        compilation_ids,
    )
}

/// Build the `self` type for a monomorphized method: `Custom(class, Some(args))`
/// with one type argument per declared class generic, in declaration order, so
/// codegen's positional field-type substitution resolves a scalar `T` field to
/// its concrete width. A generic absent from `subs` (an unsubstituted
/// value-generic size) is emitted as a bare identifier placeholder that codegen
/// leaves untouched. Falls back to the bare class type when the class is
/// non-generic. The enum `T?` spells is `T?` at its argument: its methods
/// hold their receiver as every caller does.
pub fn monomorphized_self_type(
    class_name: &str,
    tc: &TypeChecker,
    subs: &HashMap<String, Type>,
    span: crate::error::syntax::Span,
) -> Type {
    let generics = match tc.type_definitions().get(class_name) {
        Some(
            definition @ (crate::type_checker::context::TypeDefinition::Class(_)
            | crate::type_checker::context::TypeDefinition::Enum(_)),
        ) => definition.generics(),
        _ => None,
    };
    let Some(generics) = generics.filter(|g| !g.is_empty()) else {
        return Type::new(TypeKind::Custom(class_name.to_string(), None), span);
    };
    if let (Some(optional), [payload]) = (tc.optional_enum(), generics) {
        if optional.name == class_name {
            let payload = subs
                .get(&payload.name)
                .cloned()
                .unwrap_or_else(|| Type::new(TypeKind::Custom(payload.name.clone(), None), span));
            return crate::type_checker::optional_enum::OptionalEnum::type_at(payload);
        }
    }
    if class_name == TUPLE_TYPE_NAME {
        if let Some(tuple) = held_tuple_type(generics, subs, span) {
            return tuple;
        }
    }
    let args = generics
        .iter()
        .map(|g| {
            let ty = match subs.get(&g.name) {
                Some(ty) => ty.clone(),
                None => Type::new(TypeKind::Custom(g.name.clone(), None), span),
            };
            IdNode::new(0, TypeArgKind::Type(Box::new(ty), false), span)
        })
        .collect();
    Type::new(TypeKind::Custom(class_name.to_string(), Some(args)), span)
}

/// The tuple a method of the tuple class instantiated at `subs` takes as
/// `self`: as many elements of the class's element type as its length says,
/// held as any tuple of that shape is, so a call passes the receiver it has.
/// `None` when `subs` does not settle both.
fn held_tuple_type(
    generics: &[GenericDefinition],
    subs: &HashMap<String, Type>,
    span: crate::error::syntax::Span,
) -> Option<Type> {
    let [element, length] = generics else {
        return None;
    };
    let element = subs.get(&element.name)?;
    let length = crate::type_checker::generics::extract_value_generic(subs.get(&length.name)?)?;
    let length = usize::try_from(crate::ast::type_arguments::argument_value(length)?).ok()?;
    let element = IdNode::new(0, TypeArgKind::Type(Box::new(element.clone()), false), span);
    Some(Type::new(TypeKind::Tuple(vec![element; length]), span))
}

fn lower_class_method_impl(
    ast_method: &Statement,
    self_type: Type,
    tc: &TypeChecker,
    is_release: bool,
    subs: &HashMap<String, Type>,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    lower_class_method_body(ast_method, self_type, tc, is_release, subs, compilation_ids)
        .map_err(|error| in_declaring_file(error, ast_method, tc))
}

/// The internal error for lowering a method that declares type parameters
/// of its own with one of them pinned to nothing: such a method has no body
/// shared by every type argument, so only a copy its calls name, lowered at
/// their arguments, is ever lowered.
fn refuse_unpinned_method_parameters(
    decl: &crate::ast::FunctionDeclarationData,
    subs: &HashMap<String, Type>,
    span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    let unpinned = decl.generics.iter().flatten().find_map(|generic| {
        let ExpressionKind::GenericType(name, _, _) = &generic.node else {
            return None;
        };
        let ExpressionKind::Identifier(name, _) = &name.node else {
            return None;
        };
        (!subs.contains_key(name)).then_some(name)
    });
    let Some(parameter) = unpinned else {
        return Ok(());
    };
    Err(LoweringError::internal(
        DiagnosticCode::MirInvalidInstantiationArgument,
        format!(
            "the method `{}` reached lowering as a body shared by every type argument, with \
             its own type parameter `{parameter}` pinned to nothing",
            decl.name
        ),
        span,
    ))
}

fn lower_class_method_body(
    ast_method: &Statement,
    self_type: Type,
    tc: &TypeChecker,
    is_release: bool,
    subs: &HashMap<String, Type>,
    compilation_ids: SharedCompilationIds,
) -> Result<Lowered, LoweringError> {
    let StatementKind::FunctionDeclaration(decl) = &ast_method.node else {
        return Err(LoweringError::unsupported_statement(
            "Expected FunctionDeclaration for class method".to_string(),
            ast_method.span,
        ));
    };
    refuse_unpinned_method_parameters(decl, subs, ast_method.span)?;
    let params = decl.explicit_params();
    let ret_type_expr = &decl.return_type;
    let body_stmt = &decl.body;
    let props = &decl.properties;
    let lowers_trait_default = is_trait_default_copy(tc, &self_type, &decl.name);
    let reads_self_as = if lowers_trait_default {
        self_reading(tc, &self_type)
    } else {
        self_type.clone()
    };
    let mut body_subs = subs.clone();
    body_subs.insert(SELF_TYPE_NAME.to_string(), reads_self_as.clone());

    let ret_ty = ret_type_expr.as_deref().map_or_else(
        || Type::new(TypeKind::Void, ast_method.span),
        |e| apply_generic_sub(&resolve_declared_annotation(tc, e), &body_subs),
    );

    let execution_model = resolve_execution_model(props);

    // For instance methods: arg_count = 1 (self) + explicit params.
    // For static methods: arg_count = explicit params (no self).
    // The allocator is counted below but not added to variable_map.
    let has_self = !props.is_static;
    let body = Body::new(
        params.len() + if has_self { 1 } else { 0 },
        ast_method.span,
        execution_model,
    );
    let mut ctx = LoweringContext::new(body, tc, is_release);
    ctx.use_compilation_ids(compilation_ids);
    ctx.read_source_of(ast_method)?;
    // `Self` inside this body names the class being lowered. Recorded so that a
    // declared type spelling `Self` resolves to the class's real layout instead
    // of falling through codegen's unknown-type path.
    ctx.set_self_type(self_type.clone(), &reads_self_as);
    ctx.lowers_trait_default = lowers_trait_default;
    // Carry the instantiation substitution so an intrinsic element read typed
    // `T` (e.g. `self.items.element_at(0)`) resolves to the concrete
    // instantiation type instead of the pointer-width fallback.
    ctx.generic_subs = subs.clone();

    // A field declared `value T` is stored at the instance's argument. RC insertion
    // decides by that type whether assigning into the field claims the value,
    // so a bare spelling of the class in this body must read at the instance
    // being lowered, or an instantiation at a managed type would store what it
    // never retained and the caller would release it out from under the field.
    if !subs.is_empty() {
        ctx.body.generics.instance = Some(self_type.clone());
    }

    // Method-own generics plus class-level generics that appear in param/return
    // types (e.g. T in List<T>), minus any name pinned to a concrete type by
    // `subs`. Dropping substituted names lets RC insertion treat a monomorphized
    // scalar `T` as concrete rather than an opaque managed placeholder. For the
    // non-monomorphized path `subs` is empty, so nothing is dropped.
    let mut type_params = collect_type_params(decl, tc);
    for name in class_level_generic_names(&self_type, tc) {
        type_params.insert(name);
    }
    type_params.retain(|name| !subs.contains_key(name));
    let (open_through_subs, bound_params) = substitution_parameters(subs, tc);
    ctx.body.generics.open_params = type_params.union(&open_through_subs).cloned().collect();
    ctx.body.generics.bound_params = bound_params;
    ctx.body.generics.type_params = type_params;

    // _0: Return value
    ctx.body
        .new_local(LocalDecl::new(ret_ty.clone(), ast_method.span));

    // _1: self parameter (instance methods only; the class instance, registered in variable_map).
    // Static methods skip this slot entirely.
    if has_self {
        let receiver = ctx.push_param("self".to_string(), self_type.clone(), ast_method.span);
        ctx.body.signature.receiver = Some(receiver);
        ctx.body.signature.lends_result = tc.lends_result(&self_type, &decl.name);
    }

    // Remaining explicit parameters (registered in variable_map).
    // For instance methods, ABI param 0 is `self`, `out` when the method restores it; explicit
    // params follow at 1..=N.
    // For static methods, explicit params start at 0.
    // The allocator is appended below as a non-out ABI param.
    let mut out_params = Vec::with_capacity(params.len() + 2);
    if has_self {
        out_params.push(tc.restores_receiver(&self_type, &decl.name));
    }
    for param in params.iter() {
        let written = apply_generic_sub(&resolve_declared_annotation(tc, &param.typ), subs);
        let param_ty = read_self_as(&written, &reads_self_as);
        ctx.push_param(param.name.clone(), param_ty, param.typ.span);
        out_params.push(param.is_out);
    }

    // Inject allocator into the ABI for call-site compatibility.
    // We MUST register it in variable_map so that method-to-method calls can pass the allocator.
    let allocator_decl = LocalDecl::new(Type::new(TypeKind::Int, ast_method.span), ast_method.span);
    let alloc_local = ctx.body.new_local(allocator_decl);
    ctx.bind_local_name("allocator".to_string(), alloc_local);
    ctx.body.signature.allocator = Some(alloc_local);
    ctx.body.arg_count += 1;
    out_params.push(false);
    ctx.body.signature.out_params = out_params;

    let named = kept_parameters::NamedParameters {
        receiver: has_self.then_some(ast_method.span),
        params,
    };
    let owned = kept_parameters::record_and_bind_kept_method_parameters(
        &mut ctx,
        ast_method.id,
        named,
        ast_method.span,
    )?;
    kept_parameters::record_lent_value_parameters(&mut ctx, (&self_type, &decl.name), has_self);
    let copies = copy_written_parameters(&mut ctx, params);

    // A method checks its parameters' guards on entry, as a function does.
    emit_parameter_guards(&mut ctx, &decl.name, params)?;

    // Lower body
    if let Some(body_box) = body_stmt {
        lower_body_as_return(&mut ctx, body_box, &ret_ty)?;
    }
    copies.close(&mut ctx, ast_method.span);
    owned.close(&mut ctx, ast_method.span);

    finalize_body(&mut ctx, ast_method.span)
}

/// Resolve execution model from function properties.
pub(super) fn resolve_execution_model(
    props: &crate::ast::common::FunctionProperties,
) -> ExecutionModel {
    if props.is_gpu {
        ExecutionModel::GpuKernel
    } else if props.is_async {
        ExecutionModel::Async
    } else {
        ExecutionModel::Cpu
    }
}

/// Assign WGSL storage classes to the parameters of an explicit `gpu fn`: a
/// buffer-shaped parameter becomes a `GpuGlobal` `var<storage>` binding, and a
/// scalar with a GPU wire lane a `UniformBuffer` field of the kernel's scalar
/// inputs, which the launch fills from the call's scalar arguments. An `out`
/// buffer and a buffer of atomics bind read-write; a scalar binds no storage.
/// A no-op for non-GPU functions; `forall_gpu` assigns its own kernels'
/// classes.
fn assign_gpu_param_storage_classes(ctx: &mut LoweringContext, param_count: usize) {
    if ctx.body.execution_model != ExecutionModel::GpuKernel {
        return;
    }
    let signature = &ctx.body.signature;
    let read_write = (1..=param_count)
        .map(|param_idx| {
            let kind = &ctx.body.local_decls[param_idx].ty.kind;
            let is_out = signature.out_params.get(param_idx - 1) == Some(&true);
            is_gpu_storage_param(kind) && (is_out || holds_atomic_elements(kind))
        })
        .collect();
    ctx.body.signature.storage_read_write = read_write;
    for param_idx in 1..=param_count {
        let kind = &ctx.body.local_decls[param_idx].ty.kind;
        if is_gpu_storage_param(kind) {
            ctx.body.local_decls[param_idx].storage_class = StorageClass::GpuGlobal;
        } else if crate::ast::gpu_wire::scalar_capture_wire(kind).is_some() {
            ctx.body.local_decls[param_idx].storage_class = StorageClass::UniformBuffer;
        }
    }
}

/// Whether a buffer of `kind` holds atomic elements, which WGSL keeps only in
/// a read-write binding whatever the kernel does with them.
fn holds_atomic_elements(kind: &TypeKind) -> bool {
    (kind.sequence_element_kind())
        .and_then(crate::ast::types::atomic_inner_kind)
        .is_some()
}

/// True for parameter types the GPU dispatcher marshals as a storage buffer
/// (host-side `MiriArray`-shaped). Mirrors the buffer-capture classification
/// used by the `forall` path.
fn is_gpu_storage_param(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array(_, _) | TypeKind::List(_) => true,
        TypeKind::Custom(name, _) => matches!(
            crate::ast::types::BuiltinCollectionKind::from_name(name),
            Some(
                crate::ast::types::BuiltinCollectionKind::Array
                    | crate::ast::types::BuiltinCollectionKind::List
            )
        ),
        _ => false,
    }
}

/// Collect generic type parameter names from a function declaration.
///
/// Extracts names from:
/// - Explicit generic declarations in `decl.generics` (e.g. `fn foo<T, K>(...)`)
/// - `TypeKind::Generic` names found in parameter types (captures class-level
///   generics that appear in method signatures, e.g. `T` in `List<T>::push(item: T)`)
/// - `TypeKind::Generic` names found in the return type
///
/// The resulting set is stored in `Generics::type_params` and used by `Body::holds_counted`
/// to distinguish unresolved generic placeholders from concrete user-defined types.
fn collect_type_params(
    decl: &crate::ast::statement::FunctionDeclarationData,
    tc: &TypeChecker,
) -> std::collections::HashSet<String> {
    let mut params = std::collections::HashSet::new();

    // Explicit generic declarations (e.g., `fn foo<T>(...)`)
    if let Some(gens) = &decl.generics {
        for gen_expr in gens {
            if let ExpressionKind::GenericType(name_expr, _, _) = &gen_expr.node {
                if let ExpressionKind::Identifier(name, _) = &name_expr.node {
                    params.insert(name.clone());
                }
            }
        }
    }

    // Generic names appearing in parameter types (catches class-level generics)
    for param in &decl.params {
        collect_generic_names_from_type(
            &resolve_type(tc, &param.typ),
            tc.type_definitions(),
            &mut params,
        );
    }

    // Generic names appearing in the return type
    if let Some(ret_expr) = &decl.return_type {
        collect_generic_names_from_type(
            &resolve_type(tc, ret_expr),
            tc.type_definitions(),
            &mut params,
        );
    }

    params
}

/// The parameters a body lowered under `subs` leaves open, and the ones it
/// binds.
///
/// A parameter substituted by a concrete type is bound. One substituted by a
/// type still naming a parameter — a callee reached from a shared body at that
/// body's own open parameter (`getN<T>` called inside `Box<T>`) — is not: the
/// body is shared by every instantiation, and the parameters that type names
/// are the ones it leaves open.
fn substitution_parameters(
    subs: &HashMap<String, Type>,
    tc: &TypeChecker,
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let definitions = tc.type_definitions();
    let mut open = std::collections::HashSet::new();
    let mut bound = std::collections::HashSet::new();
    for (name, ty) in subs {
        let still_open = crate::mir::instantiation::shape::open_parameter_names(ty, definitions);
        if still_open.is_empty() {
            bound.insert(name.clone());
        } else {
            open.extend(still_open);
        }
    }
    (open, bound)
}

/// Recursively collect the type parameter names a resolved type reads: each
/// `TypeKind::Generic`, and each type argument written as a bare name the type
/// table does not define (`T` in `List<T>` before normalization), inside every
/// type that can carry one — an optional, a collection, a tuple, a result, a
/// future, a function's parameters and return.
/// The type argument a closure type's parameter or return written as a type
/// stands for.
fn written_type_argument(expr: &Expression) -> Option<TypeArgument> {
    let ExpressionKind::Type(ty, nullable) = &expr.node else {
        return None;
    };
    Some(IdNode::new(
        expr.id,
        TypeArgKind::Type(ty.clone(), *nullable),
        expr.span,
    ))
}

fn collect_generic_names_from_type(
    ty: &Type,
    definitions: &HashMap<String, crate::type_checker::context::TypeDefinition>,
    params: &mut std::collections::HashSet<String>,
) {
    // A value argument (`3`, `Size + 1`) names no type parameter a body holds
    // a value of, so only a type is read. A bare name no definition owns is a
    // parameter still awaiting its argument.
    let mut collect_argument = |arg: &TypeArgument| {
        let TypeArgKind::Type(inner, _) = &arg.node else {
            return;
        };
        if let TypeKind::Custom(name, None) = &inner.kind {
            if !definitions.contains_key(name) {
                params.insert(name.clone());
            }
            return;
        }
        collect_generic_names_from_type(inner, definitions, params);
    };
    match &ty.kind {
        TypeKind::Generic(name, _) => {
            params.insert(name.clone());
        }
        TypeKind::Option(inner) | TypeKind::Linear(inner) | TypeKind::Meta(inner) => {
            collect_generic_names_from_type(inner, definitions, params)
        }
        // Canonical collection variants may appear when resolve_type reads a raw
        // type expression from the parser before normalization.
        TypeKind::List(elem) | TypeKind::Set(elem) | TypeKind::Future(elem) => {
            collect_argument(elem)
        }
        TypeKind::Array(elem, _) => collect_argument(elem),
        TypeKind::Map(first, second) | TypeKind::Result(first, second) => {
            collect_argument(first);
            collect_argument(second);
        }
        TypeKind::Tuple(elements) | TypeKind::OneOf(elements) => {
            elements.iter().for_each(collect_argument)
        }
        TypeKind::Custom(_, Some(args)) => args.iter().for_each(collect_argument),
        TypeKind::Function(function) => {
            function
                .params
                .iter()
                .filter_map(|param| written_type_argument(&param.typ))
                .for_each(|arg| collect_argument(&arg));
            if let Some(arg) = function
                .return_type
                .as_deref()
                .and_then(written_type_argument)
            {
                collect_argument(&arg);
            }
        }
        // A named type without arguments and every type built from nothing
        // read no parameter.
        TypeKind::Custom(_, None)
        | TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error => {}
    }
}

/// Bind the allocator every call made in this body passes on to a local
/// holding zero, for a body whose own signature carries none: the entry point,
/// and a body the runtime calls with a fixed signature. Initialized so no call
/// reads an undefined value.
pub(crate) fn bind_null_allocator(ctx: &mut LoweringContext, span: crate::error::syntax::Span) {
    let allocator_type = Type::new(TypeKind::Int, span);
    let alloc_local = ctx.push_local("allocator".to_string(), allocator_type.clone(), span);
    ctx.body.signature.allocator = Some(alloc_local);
    let null_allocator = Operand::Constant(Box::new(Constant {
        span,
        ty: allocator_type,
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I32(0)),
    }));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(alloc_local), Rvalue::Use(null_allocator)),
        span,
    });
}

/// Inject an allocator parameter into the lowering context.
///
/// For `main`, creates a local variable initialized to 0 (cannot inject a parameter
/// as it would break the entry point signature). For all other functions, appends
/// an additional parameter to the function signature.
fn inject_allocator_param(
    ctx: &mut LoweringContext,
    function_name: &str,
    span: crate::error::syntax::Span,
) {
    let allocator_type = Type::new(TypeKind::Int, span);

    if function_name == "main" {
        // For main, create a local variable instead of a parameter to preserve
        // the entry point ABI.
        bind_null_allocator(ctx, span);
    } else {
        let alloc_local = ctx.push_param("allocator".to_string(), allocator_type, span);
        ctx.body.signature.allocator = Some(alloc_local);
        ctx.body.arg_count += 1;
    }
}

/// Emit guard checks for parameters that have guard conditions.
///
/// For each parameter with a guard (e.g., `n > 0`), emits a comparison followed
/// by a conditional branch to an unreachable block on failure.
fn emit_parameter_guards(
    ctx: &mut LoweringContext,
    function: &str,
    params: &[crate::ast::common::Parameter],
) -> Result<(), LoweringError> {
    for param in params {
        emit_param_guard(ctx, function, param)?;
    }
    Ok(())
}

/// Emit the comparison + fail-on-false branch for a single guarded parameter.
/// Parameters without a (supported) guard are left untouched.
fn emit_param_guard(
    ctx: &mut LoweringContext,
    function: &str,
    param: &crate::ast::common::Parameter,
) -> Result<(), LoweringError> {
    let Some(guard) = &param.guard else {
        return Ok(());
    };
    let param_local = match ctx.resolve_name(&param.name) {
        Some(NameBinding::Local(local)) => *local,
        // Parameters are bound before the body; no loop binds one yet.
        Some(NameBinding::ElementSlot(_)) | None => return Ok(()),
    };
    let ExpressionKind::Guard(guard_op, guard_value) = &guard.node else {
        return Ok(());
    };
    let refusal = GuardRefusal {
        message: guard_refusal_message(function, &param.name, guard_op, guard_value),
        span: guard.span,
    };
    if let Some(negated) = membership_guard(guard_op) {
        return emit_membership_guard(ctx, param, guard_value, guard, negated, refusal);
    }

    let arg_watermark = ctx.body.local_decls.len();
    let guard_val = lower_expression(ctx, guard_value, None)?;
    let Some(bin_op) = guard_op_to_binop(guard_op) else {
        return Ok(());
    };

    let check_result = ctx.push_temp(Type::new(TypeKind::Boolean, guard.span), guard.span);
    let lowered_through_trait = emit_guard_trait_comparison(
        ctx,
        GuardComparison {
            param_local,
            guard_val: guard_val.clone(),
            check_result,
            arg_watermark,
        },
        guard_op,
        guard,
    )?;
    if !lowered_through_trait {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(check_result),
                Rvalue::BinaryOp(
                    bin_op,
                    Box::new(Operand::Copy(Place::new(param_local))),
                    Box::new(guard_val),
                ),
            ),
            span: guard.span,
        });
    }
    emit_guard_fail_branch(ctx, check_result, refusal);
    Ok(())
}

/// What a failing guard reports, and where the guard is written.
struct GuardRefusal {
    message: String,
    span: crate::error::syntax::Span,
}

/// The sentence a failing guard ends the program with: the function, the
/// parameter and what the guard requires of it (`pos: x must be > 0`).
fn guard_refusal_message(
    function: &str,
    param: &str,
    op: &crate::ast::operator::GuardOp,
    value: &Expression,
) -> String {
    let requirement = op.requirement();
    let value = crate::ast::formatter::expression_text(value);
    format!("{function}: {param} {requirement} {value}")
}

/// For a membership guard, whether it is negated (`not in`); `None` for any
/// other guard.
fn membership_guard(op: &crate::ast::operator::GuardOp) -> Option<bool> {
    use crate::ast::operator::GuardOp;
    match op {
        GuardOp::In => Some(false),
        GuardOp::NotIn => Some(true),
        GuardOp::NotEqual
        | GuardOp::LessThan
        | GuardOp::LessThanEqual
        | GuardOp::GreaterThan
        | GuardOp::GreaterThanEqual
        | GuardOp::Not => None,
    }
}

/// Emit `param in value` — negated for `not in` — and the fail branch, so a
/// membership guard answers as the same test written in the body does: a set
/// or map through its runtime lookup, a list or array through `contains`.
fn emit_membership_guard(
    ctx: &mut LoweringContext,
    param: &crate::ast::common::Parameter,
    guard_value: &Expression,
    guard: &Expression,
    negated: bool,
    refusal: GuardRefusal,
) -> Result<(), LoweringError> {
    let test = Expression {
        id: guard.id,
        node: ExpressionKind::Binary(
            Box::new(Expression {
                id: guard.id,
                node: ExpressionKind::Identifier(param.name.clone(), None),
                span: guard.span,
            }),
            crate::ast::operator::BinaryOp::In,
            Box::new(guard_value.clone()),
        ),
        span: guard.span,
    };
    let found = ctx.push_temp(Type::new(TypeKind::Boolean, guard.span), guard.span);
    lower_expression(ctx, &test, Some(Place::new(found)))?;
    let check_result = if negated {
        let kept = ctx.push_temp(Type::new(TypeKind::Boolean, guard.span), guard.span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(kept),
                Rvalue::UnaryOp(
                    crate::mir::UnOp::Not,
                    Box::new(Operand::Copy(Place::new(found))),
                ),
            ),
            span: guard.span,
        });
        kept
    } else {
        found
    };
    emit_guard_fail_branch(ctx, check_result, refusal);
    Ok(())
}

/// The pieces a guard comparison is built from.
struct GuardComparison {
    param_local: crate::mir::Local,
    guard_val: Operand,
    check_result: crate::mir::Local,
    arg_watermark: usize,
}

/// Emit the guard's comparison as a call to the operator trait method the
/// parameter's type defines, returning whether it did.
///
/// A guard is the same operator the author could have written in the body, so
/// it has to answer the same way. Without this a `String` parameter guard would
/// compare the two operands' addresses.
fn emit_guard_trait_comparison(
    ctx: &mut LoweringContext,
    comparison: GuardComparison,
    guard_op: &crate::ast::operator::GuardOp,
    guard: &Expression,
) -> Result<bool, LoweringError> {
    let Some(binary_op) = guard_op_to_binary_op(guard_op) else {
        return Ok(false);
    };
    let param_ty = ctx.body.local_decls[comparison.param_local.0].ty.clone();
    let operands = crate::mir::lowering::expression::binary_expr::OperatorOperands {
        lhs_op: Operand::Copy(Place::new(comparison.param_local)),
        rhs_op: comparison.guard_val,
        written: None,
    };
    let lowered = crate::mir::lowering::expression::binary_expr::try_lower_operator_trait_call(
        ctx,
        &param_ty,
        &binary_op,
        operands,
        guard.span,
        Some(Place::new(comparison.check_result)),
        comparison.arg_watermark,
    )?;
    Ok(lowered.is_some())
}

/// Map a guard operator to the binary operator it spells (None if the guard is
/// not a comparison between two values).
fn guard_op_to_binary_op(
    op: &crate::ast::operator::GuardOp,
) -> Option<crate::ast::operator::BinaryOp> {
    use crate::ast::operator::{BinaryOp, GuardOp};
    match op {
        GuardOp::GreaterThan => Some(BinaryOp::GreaterThan),
        GuardOp::GreaterThanEqual => Some(BinaryOp::GreaterThanEqual),
        GuardOp::LessThan => Some(BinaryOp::LessThan),
        GuardOp::LessThanEqual => Some(BinaryOp::LessThanEqual),
        GuardOp::NotEqual | GuardOp::Not => Some(BinaryOp::NotEqual),
        GuardOp::In | GuardOp::NotIn => None,
    }
}

/// Map a guard operator to its MIR comparison op (None if unsupported).
fn guard_op_to_binop(op: &crate::ast::operator::GuardOp) -> Option<BinOp> {
    match op {
        crate::ast::operator::GuardOp::GreaterThan => Some(BinOp::Gt),
        crate::ast::operator::GuardOp::GreaterThanEqual => Some(BinOp::Ge),
        crate::ast::operator::GuardOp::LessThan => Some(BinOp::Lt),
        crate::ast::operator::GuardOp::LessThanEqual => Some(BinOp::Le),
        crate::ast::operator::GuardOp::NotEqual | crate::ast::operator::GuardOp::Not => {
            Some(BinOp::Ne)
        }
        crate::ast::operator::GuardOp::In | crate::ast::operator::GuardOp::NotIn => None,
    }
}

/// Branch on `check_result`: continue when true, else report the refusal
/// through the runtime's guard trap, which ends the program. Leaves the current
/// block at the continue path.
fn emit_guard_fail_branch(
    ctx: &mut LoweringContext,
    check_result: crate::mir::Local,
    refusal: GuardRefusal,
) {
    let span = refusal.span;
    let continue_bb = ctx.new_basic_block();
    let fail_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(check_result)),
            targets: vec![(Discriminant::bool_true(), continue_bb)],
            otherwise: fail_bb,
        },
        span,
    ));
    ctx.set_current_block(fail_bb);
    let message = ctx.push_temp(Type::new(TypeKind::String, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(message),
            Rvalue::Use(Operand::Constant(Box::new(crate::mir::Constant {
                span,
                ty: Type::new(TypeKind::String, span),
                literal: crate::ast::literal::Literal::String(refusal.message),
            }))),
        ),
        span,
    });
    emit_diverging_intrinsic_and_seal(
        ctx,
        &crate::mir::compiler_intrinsics::GUARD_FAILED_PANIC,
        vec![Operand::Copy(Place::new(message))],
        span,
    );
    ctx.set_current_block(continue_bb);
}

/// Call `intrinsic`, which never returns, with `args`, and continue in a new
/// block that follows the call, which is returned and made current. The call
/// writes no value, and no path reaches a read of one after it.
pub(crate) fn emit_diverging_intrinsic(
    ctx: &mut LoweringContext,
    intrinsic: &crate::mir::compiler_intrinsics::Intrinsic,
    args: Vec<Operand>,
    span: crate::error::syntax::Span,
) -> crate::mir::BasicBlock {
    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let after = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: Operand::runtime(intrinsic.callee(), span),
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(void_temp),
            target: Some(after),
        },
        span,
    ));
    ctx.set_current_block(after);
    after
}

/// Call `intrinsic`, which never returns, with `args`, and end the block that
/// follows the call as unreachable.
pub(crate) fn emit_diverging_intrinsic_and_seal(
    ctx: &mut LoweringContext,
    intrinsic: &crate::mir::compiler_intrinsics::Intrinsic,
    args: Vec<Operand>,
    span: crate::error::syntax::Span,
) {
    emit_diverging_intrinsic(ctx, intrinsic, args, span);
    ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span));
}

/// Finalize the lowering context: pop root scope, ensure termination, and validate.
///
/// This shared logic is used by both [`lower_function`] and [`lower_class_method`]
/// to avoid duplicating the post-lowering finalization sequence.
///
/// # Errors
///
/// Returns `LoweringError` if the MIR body fails validation.
fn finalize_body(
    ctx: &mut LoweringContext,
    span: crate::error::syntax::Span,
) -> Result<Lowered, LoweringError> {
    // Pop root scope variables if falling through
    if ctx.body.basic_blocks[ctx.current_block.0]
        .terminator
        .is_none()
    {
        ctx.pop_scope(span);
    }

    // Ensure the last block has a terminator
    let last_block_idx = ctx.current_block.0;
    if ctx.body.basic_blocks[last_block_idx].terminator.is_none() {
        ctx.set_terminator(Terminator::new(TerminatorKind::Return, span));
    }

    // Validate the body
    if let Err(msg) = ctx.body.validate() {
        return Err(LoweringError::internal(
            DiagnosticCode::MirValidationFailed,
            format!("MIR body failed validation: {}", msg),
            span,
        ));
    }

    ctx.record_local_class_instantiations();

    let body = std::mem::replace(&mut ctx.body, Body::new(0, span, ExecutionModel::Cpu));
    Ok(Lowered {
        body,
        requests: std::mem::take(&mut ctx.requests),
        lambdas: std::mem::take(&mut ctx.lambda_bodies),
    })
}

#[cfg(test)]
mod class_generic_substitution_tests {
    use super::*;

    use crate::ast::IdNode;
    use crate::error::syntax::Span;

    fn generic(name: &str) -> GenericDefinition {
        GenericDefinition::unbounded(name.to_string())
    }

    fn generic_field(name: &str) -> Type {
        Type::new(
            TypeKind::Generic(name.to_string(), crate::ast::bounds::Bounds::none()),
            Span::new(0, 0),
        )
    }

    /// Build a resolved `Custom(class, Some(args))` whose argument expressions
    /// each wrap a concrete `Type` — the shape type resolution produces.
    fn instantiation(tc: &TypeChecker, class: &str, args: Vec<Type>) -> Type {
        let arg_exprs = args
            .into_iter()
            .map(|ty| tc.create_type_argument(ty))
            .collect();
        Type::new(
            TypeKind::Custom(class.to_string(), Some(arg_exprs)),
            Span::new(0, 0),
        )
    }

    #[test]
    fn substitution_map_pairs_generics_with_resolved_args() {
        let tc = TypeChecker::new();
        let defs = [generic("K"), generic("V")];
        let ty = instantiation(
            &tc,
            "Pair",
            vec![
                Type::new(TypeKind::Int, Span::new(0, 0)),
                Type::new(TypeKind::Float, Span::new(0, 0)),
            ],
        );
        let subs = build_class_generic_substitution(&tc, &defs, &ty);
        assert_eq!(subs.len(), 2);
        assert_eq!(subs["K"].kind, TypeKind::Int);
        assert_eq!(subs["V"].kind, TypeKind::Float);
    }

    #[test]
    fn substitutes_generic_field_type_to_concrete() {
        let tc = TypeChecker::new();
        let defs = [generic("T")];
        let ty = instantiation(
            &tc,
            "Box",
            vec![Type::new(TypeKind::Float, Span::new(0, 0))],
        );
        let substituted = substitute_class_generics(&tc, &defs, &ty, &generic_field("T"));
        assert_eq!(substituted.kind, TypeKind::Float);
    }

    #[test]
    fn substitutes_bare_identifier_generic_field_to_concrete() {
        // A generic param written as a plain identifier resolves to `Custom(name, None)`.
        let tc = TypeChecker::new();
        let defs = [generic("T")];
        let ty = instantiation(
            &tc,
            "Box",
            vec![Type::new(TypeKind::Float, Span::new(0, 0))],
        );
        let bare = Type::new(TypeKind::Custom("T".to_string(), None), Span::new(0, 0));
        let substituted = substitute_class_generics(&tc, &defs, &ty, &bare);
        assert_eq!(substituted.kind, TypeKind::Float);
    }

    #[test]
    fn leaves_unrelated_field_type_unchanged() {
        let tc = TypeChecker::new();
        let defs = [generic("T")];
        let ty = instantiation(
            &tc,
            "Box",
            vec![Type::new(TypeKind::Float, Span::new(0, 0))],
        );
        let unrelated = Type::new(TypeKind::String, Span::new(0, 0));
        let substituted = substitute_class_generics(&tc, &defs, &ty, &unrelated);
        assert_eq!(substituted.kind, TypeKind::String);
    }

    #[test]
    fn rebuilt_type_params_exclude_substituted_names() {
        let tc = TypeChecker::new();
        let defs = [generic("T")];
        let ty = instantiation(
            &tc,
            "Box",
            vec![Type::new(TypeKind::Float, Span::new(0, 0))],
        );
        let subs = build_class_generic_substitution(&tc, &defs, &ty);
        assert_eq!(
            rebuild_class_type_params(&defs, &subs),
            Vec::<String>::new()
        );
    }

    #[test]
    fn rebuilt_type_params_keep_unsubstituted_names() {
        // A value-generic (size) slot not yet folded is not a type, so it
        // stays unmapped and its name survives the rebuild.
        let tc = TypeChecker::new();
        let defs = [generic("T"), generic("Size")];
        let size_expr = IdNode::new(
            0,
            crate::ast::type_arguments::TypeArgKind::Value(
                crate::ast::type_arguments::ValueArg::Name("Size".to_string()),
            ),
            Span::new(0, 0),
        );
        let ty = Type::new(
            TypeKind::Custom(
                "Buffer".to_string(),
                Some(vec![
                    tc.create_type_argument(Type::new(TypeKind::Float, Span::new(0, 0))),
                    size_expr,
                ]),
            ),
            Span::new(0, 0),
        );
        let subs = build_class_generic_substitution(&tc, &defs, &ty);
        assert!(subs.contains_key("T"));
        assert!(!subs.contains_key("Size"));
        assert_eq!(
            rebuild_class_type_params(&defs, &subs),
            vec!["Size".to_string()]
        );
    }

    #[test]
    fn non_generic_instantiation_yields_empty_map() {
        let tc = TypeChecker::new();
        let defs = [generic("T")];
        let plain = Type::new(TypeKind::Custom("Box".to_string(), None), Span::new(0, 0));
        assert!(build_class_generic_substitution(&tc, &defs, &plain).is_empty());
    }
}
