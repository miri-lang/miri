// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Statement lowering - converts AST statements to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::operator::AssignmentOp;
use crate::ast::statement::{Statement, StatementKind};
use crate::ast::types::{Type, TypeDeclarationKind, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::declaration::{
    ClassDecl, Declaration, EnumDecl, FieldDecl, MethodDecl, StructDecl, TraitDecl, TypeAliasDecl,
    VariantDecl,
};
use crate::mir::lambda::LambdaInfo;
use crate::mir::lowering::variable::{
    release_consumed_binding, store_handed_payload, store_hands_over_payload,
};
use crate::mir::module::{Import, ImportItem, ImportKind, ImportSource};
use crate::mir::symbol::{ClosureKind, Symbol};
use crate::mir::types::MirType;
use crate::mir::{
    Operand, Place, Rvalue, StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::context::{GenericDefinition, TypeDefinition};
use crate::type_checker::DeclaredFunction;

use super::context::LoweringContext;
use super::control_flow::{
    lower_break, lower_continue, lower_for, lower_if, lower_pass_return, lower_while,
};
use super::expression::lower_expression;
use super::helpers::{
    coerce_rvalue_in, mir_types_structurally_match, release_coerced_source, resolve_type,
};
use super::variable::lower_variable;

/// Lower an AST statement to MIR.
///
/// Dispatches on the statement kind and delegates to specialized lowering functions
/// for control flow, variable declarations, type declarations, and imports.
///
/// # Errors
///
/// Returns `LoweringError` if any sub-expression or sub-statement fails to lower.
pub fn lower_statement(ctx: &mut LoweringContext, stmt: &Statement) -> Result<(), LoweringError> {
    ctx.leave_terminated_block();
    let mark = ctx.statement_temps_mark();
    ctx.interrupting_evaluation(|ctx| lower_statement_kind(ctx, stmt))?;
    if stores_a_borrowed_resource(ctx, stmt) {
        ctx.keep_statement_temps(mark);
    } else {
        ctx.release_statement_temps(mark, stmt.span);
    }
    Ok(())
}

/// Whether `stmt` stores, into a binding or a place that outlives it, a
/// resource it may borrow out of an object the statement built: a
/// declaration or an assignment whose value holds a resource and is not an
/// operator applied to a named place (`x + mk(2).n`), whose result is the
/// operator's own or a borrow of that place. Every temporary such a
/// statement handed to itself lives as long as the scope holding it, since
/// what the binding borrows from is among them; any other statement
/// releases its temporaries where it ends
/// ([`LoweringContext::register_statement_temp`]).
fn stores_a_borrowed_resource(ctx: &LoweringContext, stmt: &Statement) -> bool {
    let may_borrow =
        |value: &Expression| ctx.reads_a_resource(value) && !is_operator_on_a_place(value);
    match &stmt.node {
        StatementKind::Variable(decls, _) => (decls.iter())
            .filter_map(|decl| decl.initializer.as_deref())
            .any(may_borrow),
        StatementKind::Expression(expr) => matches!(
            &expr.node,
            ExpressionKind::Assignment(_, AssignmentOp::Assign, value) if may_borrow(value)
        ),
        StatementKind::Block(..)
        | StatementKind::Return(..)
        | StatementKind::If(..)
        | StatementKind::Break
        | StatementKind::Continue
        | StatementKind::While(..)
        | StatementKind::For(..)
        | StatementKind::Forall { .. }
        | StatementKind::GpuFrame(..)
        | StatementKind::GpuFrameBlock(..)
        | StatementKind::Struct(..)
        | StatementKind::Enum(..)
        | StatementKind::Class(..)
        | StatementKind::Trait(..)
        | StatementKind::Type(..)
        | StatementKind::Use(..)
        | StatementKind::Empty
        | StatementKind::FunctionDeclaration(..)
        | StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => false,
    }
}

/// Whether `value` applies an operator to a place rooted at a name: a
/// variable, or a field or element of one.
fn is_operator_on_a_place(value: &Expression) -> bool {
    if let ExpressionKind::Binary(receiver, _, _) | ExpressionKind::Unary(_, receiver) = &value.node
    {
        return is_rooted_at_a_name(receiver);
    }
    false
}

/// Whether `expr` names a variable, or a field or element of one.
fn is_rooted_at_a_name(expr: &Expression) -> bool {
    if let ExpressionKind::Member(object, _) | ExpressionKind::Index(object, _) = &expr.node {
        return is_rooted_at_a_name(object);
    }
    matches!(expr.node, ExpressionKind::Identifier(..))
}

/// Lower `stmt` by its kind ([`lower_statement`]).
fn lower_statement_kind(ctx: &mut LoweringContext, stmt: &Statement) -> Result<(), LoweringError> {
    match &stmt.node {
        StatementKind::Block(stmts) => lower_block(ctx, stmts, stmt.span),
        StatementKind::Return(ret_expr) => lower_return(ctx, ret_expr.as_deref(), stmt.span),
        StatementKind::Variable(decls, _) => lower_variable(ctx, decls, &stmt.span),
        StatementKind::Expression(expr) => lower_expression_stmt(ctx, expr),
        StatementKind::If(cond, then_block, else_block_opt, if_type) => {
            lower_if(ctx, &stmt.span, cond, then_block, else_block_opt, if_type)
        }
        StatementKind::Break => lower_break(ctx, &stmt.span),
        StatementKind::Continue => lower_continue(ctx, &stmt.span),
        StatementKind::While(cond, body, while_type) => {
            lower_while(ctx, &stmt.span, cond, body, while_type)
        }
        StatementKind::For(decls, iterable, body) => {
            lower_for(ctx, (stmt.id, &stmt.span), decls, iterable, body)
        }
        StatementKind::Forall {
            device,
            vars,
            iterable,
            body,
        } => {
            // Route to GPU if explicitly requested, or if the body captures GPU-resident data.
            // Otherwise use CPU sequential backend.
            let is_explicit = matches!(device, crate::ast::statement::AcceleratorTarget::Gpu);
            if !is_explicit
                && super::forall_cpu::lower_forall_over_lent_fields(
                    ctx, &stmt.span, vars, iterable, body,
                )?
            {
                return Ok(());
            }
            if is_explicit || super::forall_cpu::names_gpu_binding(ctx, body, vars) {
                let config = crate::mir::backend::BackendConfig::WEB_GPU;
                super::forall_gpu::lower_forall_gpu(
                    ctx, &config, &stmt.span, stmt.id, vars, iterable, body,
                )
            } else {
                super::forall_cpu::lower_forall_cpu(ctx, &stmt.span, vars, iterable, body)
            }
        }
        StatementKind::GpuFrame(decls, iterable, body) => {
            super::gpu_frame::lower_gpu_frame(ctx, &stmt.span, stmt.id, decls, iterable, body)
        }
        StatementKind::GpuFrameBlock(block) => {
            super::gpu_frame::lower_gpu_frame_block(ctx, &stmt.span, stmt.id, block)
        }
        StatementKind::Struct(name_expr, _, _, _, _, _) => {
            lower_struct_decl(ctx, name_expr);
            Ok(())
        }
        StatementKind::Enum(name_expr, _, _, _, _, _) => {
            lower_enum_decl(ctx, name_expr);
            Ok(())
        }
        StatementKind::Class(class_data) => {
            lower_class_decl(ctx, &class_data.name);
            Ok(())
        }
        StatementKind::Trait(name_expr, _, _, _, _, _) => {
            lower_trait_decl(ctx, name_expr);
            Ok(())
        }
        StatementKind::Type(decls, _) => {
            lower_type_alias(ctx, decls);
            Ok(())
        }
        StatementKind::Use(import_path_expr, alias_opt) => {
            lower_use_stmt(ctx, import_path_expr, alias_opt.as_deref());
            Ok(())
        }
        StatementKind::Empty => Ok(()),
        StatementKind::FunctionDeclaration(decl) => lower_nested_function_decl(ctx, decl, stmt),
        StatementKind::RuntimeFunctionDeclaration(..)
        | StatementKind::IntrinsicFunctionDeclaration(..) => Ok(()),
    }
}

fn lower_block(
    ctx: &mut LoweringContext,
    stmts: &[Statement],
    span: Span,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    for s in stmts {
        lower_statement(ctx, s)?;
    }
    ctx.pop_scope(span);
    Ok(())
}

fn lower_return(
    ctx: &mut LoweringContext,
    ret_expr: Option<&Expression>,
    span: Span,
) -> Result<(), LoweringError> {
    if let Some(pass) = ctx.pass_loop().cloned() {
        // The type checker refuses a value returned from a pass body.
        if ret_expr.is_some() {
            return Err(LoweringError::unsupported_statement(
                "a 'return' in a 'forall' body takes no value",
                span,
            ));
        }
        return lower_pass_return(ctx, &pass, &span);
    }
    if let Some(expr) = ret_expr.filter(|expr| store_hands_over_payload(ctx, expr)) {
        store_handed_payload(ctx, crate::mir::Local(0), expr, span)?;
        release_consumed_binding(ctx, expr, span)?;
    } else if let Some(expr) = ret_expr {
        let ret_ty = ctx.body.local_decls[0].ty.clone();
        // The returned expression's type is read through the instantiation
        // substitution: a body lowered for `Container<String>` returns `String`
        // where the type checker recorded `T`. Read raw, the two spellings never
        // match, so the value takes a detour through a temp that is retained for
        // the read and released after it — leaving the returned value with no
        // holder at all.
        let types_match = ctx
            .recorded_type(expr.id)
            .map(|ety| {
                let em = MirType::from_type_kind(&ety.kind);
                let rm = MirType::from_type_kind(&ret_ty.kind);
                em == rm || mir_types_structurally_match(&em, &rm)
            })
            .unwrap_or(false);

        if types_match {
            lower_expression(ctx, expr, Some(Place::new(crate::mir::Local(0))))?;
        } else {
            let watermark = ctx.body.local_decls.len();
            let ret_val = lower_expression(ctx, expr, None)?;
            let val_ty = super::helpers::operand_value_type(ctx, &ret_val);
            let rvalue = if val_ty.kind != ret_ty.kind {
                coerce_rvalue_in(ctx, ret_val.clone(), &val_ty, &ret_ty, span)
            } else {
                Rvalue::Use(ret_val.clone())
            };
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(crate::mir::Local(0)), rvalue),
                span,
            });
            release_coerced_source(ctx, &ret_val, &val_ty, &ret_ty, watermark, span);
        }
    }
    // Emit StorageDead for all live named locals before returning so RC insertion
    // can insert DecRef for any managed values still in scope (early-return).
    ctx.emit_return_cleanup(span);
    ctx.set_terminator(Terminator::new(TerminatorKind::Return, span));
    Ok(())
}

fn lower_expression_stmt(
    ctx: &mut LoweringContext,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let rhs_watermark = ctx.body.local_decls.len();
    let operand = lower_expression(ctx, expr, None)?;
    // The store read an assignment's value, and nothing reads it here: reading
    // the place again would check its index twice.
    if matches!(expr.node, ExpressionKind::Assignment(..)) {
        if let Some(place) = operand.place() {
            ctx.emit_temp_drop(place.local, rhs_watermark, expr.span);
        }
        return Ok(());
    }
    // A discarded whole value is released by the temporary of the statement
    // holding it, and a binding the statement did not create keeps holding it:
    // copying it into another temporary only to release that would add a
    // holder the source never named. A projection is still read, since reading an element
    // checks its index.
    if let Operand::Copy(place) = &operand {
        if place.projection.is_empty() {
            ctx.emit_temp_drop(place.local, rhs_watermark, expr.span);
            return Ok(());
        }
    }

    // `operand.ty()` returns the base local's type and ignores projections.
    // For projected places like `a[0]` (returns Array instead of element type)
    // fall back to the type checker. For constants / plain locals use the
    // operand type directly to avoid the type checker returning the LHS type
    // (e.g. `int?` for `x = 20` when x is `int?`).
    let ty = match &operand {
        Operand::Constant(c) => c.ty.clone(),
        Operand::Function(function) => function.ty.clone(),
        Operand::Copy(place) | Operand::Move(place) => {
            if !place.projection.is_empty() {
                ctx.recorded_type(expr.id)
                    .unwrap_or_else(|| ctx.body.local_decls[place.local.0].ty.clone())
            } else {
                ctx.body.local_decls[place.local.0].ty.clone()
            }
        }
    };

    let temp = ctx.push_temp(ty, expr.span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(operand.clone())),
        span: expr.span,
    });
    ctx.emit_temp_drop(temp, 0, expr.span);

    if let Operand::Copy(place) | Operand::Move(place) = &operand {
        if place.local != temp {
            ctx.emit_temp_drop(place.local, rhs_watermark, expr.span);
        }
    }
    Ok(())
}

fn extract_identifier(expr: &Expression) -> Option<&str> {
    if let ExpressionKind::Identifier(name, _) = &expr.node {
        Some(name)
    } else {
        None
    }
}

fn collect_generics(generics: Option<&Vec<GenericDefinition>>) -> Vec<String> {
    generics
        .map(|gs| gs.iter().map(|g| g.name.clone()).collect())
        .unwrap_or_default()
}

fn lower_struct_decl(ctx: &mut LoweringContext, name_expr: &Expression) {
    let Some(name) = ctx.type_checker.type_identity_named_by(name_expr) else {
        return;
    };
    let Some(TypeDefinition::Struct(def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(name)
    else {
        return;
    };
    let fields = def
        .fields
        .iter()
        .enumerate()
        .map(|(idx, (field_name, ty, vis))| FieldDecl {
            name: field_name.clone(),
            ty: ty.clone(),
            visibility: vis.clone(),
            index: idx,
            mutable: false,
        })
        .collect();
    let generics = collect_generics(def.generics.as_ref());
    ctx.declarations.push(Declaration::Struct(StructDecl {
        name: name.to_string(),
        fields,
        generics,
        module: def.module.clone(),
    }));
}

fn lower_enum_decl(ctx: &mut LoweringContext, name_expr: &Expression) {
    let Some(name) = ctx.type_checker.type_identity_named_by(name_expr) else {
        return;
    };
    let Some(TypeDefinition::Enum(def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(name)
    else {
        return;
    };
    let variants = def
        .variants
        .iter()
        .enumerate()
        .map(|(idx, (variant_name, associated_types))| VariantDecl {
            name: variant_name.clone(),
            fields: associated_types.clone(),
            discriminant: idx,
        })
        .collect();
    let generics = collect_generics(def.generics.as_ref());
    ctx.declarations.push(Declaration::Enum(EnumDecl {
        name: name.to_string(),
        variants,
        generics,
        module: def.module.clone(),
    }));
}

fn lower_class_decl(ctx: &mut LoweringContext, name_expr: &Expression) {
    let Some(name) = ctx.type_checker.type_identity_named_by(name_expr) else {
        return;
    };
    let Some(TypeDefinition::Class(def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(name)
    else {
        return;
    };
    let fields = build_field_decls(def);
    let methods = build_method_decls(def);
    let generics = collect_generics(def.generics.as_ref());
    ctx.declarations.push(Declaration::Class(ClassDecl {
        name: name.to_string(),
        fields,
        methods,
        generics,
        base_class: def.base_class.clone(),
        traits: def.traits.clone(),
        module: def.module.clone(),
    }));
}

/// Build the lowered field declarations for a class.
fn build_field_decls(def: &crate::type_checker::context::ClassDefinition) -> Vec<FieldDecl> {
    def.fields
        .iter()
        .enumerate()
        .map(|(idx, (field_name, field_info))| FieldDecl {
            name: field_name.clone(),
            ty: field_info.ty.clone(),
            visibility: field_info.visibility.clone(),
            index: idx,
            mutable: field_info.mutable,
        })
        .collect()
}

/// Build the lowered method declarations for a class.
fn build_method_decls(def: &crate::type_checker::context::ClassDefinition) -> Vec<MethodDecl> {
    def.methods
        .iter()
        .map(|(method_name, method_info)| MethodDecl {
            name: method_name.clone(),
            params: method_info.params.clone(),
            return_type: method_info.return_type.clone(),
            visibility: method_info.visibility.clone(),
            is_constructor: method_info.is_constructor,
        })
        .collect()
}

fn lower_trait_decl(ctx: &mut LoweringContext, name_expr: &Expression) {
    let Some(name) = ctx.type_checker.type_identity_named_by(name_expr) else {
        return;
    };
    let Some(TypeDefinition::Trait(def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(name)
    else {
        return;
    };
    let methods = def
        .methods
        .iter()
        .map(|(method_name, method_info)| MethodDecl {
            name: method_name.clone(),
            params: method_info.params.clone(),
            return_type: method_info.return_type.clone(),
            visibility: method_info.visibility.clone(),
            is_constructor: method_info.is_constructor,
        })
        .collect();
    let generics = collect_generics(def.generics.as_ref());
    ctx.declarations.push(Declaration::Trait(TraitDecl {
        name: name.to_string(),
        methods,
        generics,
        parent_traits: def.parent_traits.clone(),
        module: def.module.clone(),
    }));
}

fn lower_type_alias(ctx: &mut LoweringContext, decls: &[Expression]) {
    for decl in decls {
        let ExpressionKind::TypeDeclaration(name_expr, _, TypeDeclarationKind::Is, targets) =
            &decl.node
        else {
            continue;
        };
        let Some(name) = extract_identifier(name_expr) else {
            continue;
        };
        let [target] = targets.as_slice() else {
            continue;
        };
        let resolved_ty = resolve_type(ctx.type_checker, target);
        ctx.declarations.push(Declaration::TypeAlias(TypeAliasDecl {
            name: name.to_string(),
            target: resolved_ty,
        }));
    }
}

/// Build the `ImportKind` (all/wildcard vs named list) from an import-path kind.
fn build_import_kind(kind: &crate::ast::expression::ImportPathKind) -> ImportKind {
    match kind {
        crate::ast::expression::ImportPathKind::Simple
        | crate::ast::expression::ImportPathKind::Wildcard => ImportKind::All,
        crate::ast::expression::ImportPathKind::Multi(items) => {
            let import_items: Vec<ImportItem> = items
                .iter()
                .filter_map(|(name_expr, alias_expr)| {
                    let name = extract_identifier(name_expr)?.to_string();
                    let alias = alias_expr
                        .as_ref()
                        .and_then(|a| extract_identifier(a).map(|s| s.to_string()));
                    Some(ImportItem { name, alias })
                })
                .collect();
            ImportKind::Named(import_items)
        }
    }
}

fn lower_use_stmt(
    ctx: &mut LoweringContext,
    import_path_expr: &Expression,
    alias_opt: Option<&Expression>,
) {
    let ExpressionKind::ImportPath(segments, kind) = &import_path_expr.node else {
        return;
    };
    let path_strs: Vec<String> = segments
        .iter()
        .filter_map(|seg| extract_identifier(seg).map(|s| s.to_string()))
        .collect();

    if path_strs.is_empty() {
        return;
    }

    let (source, module_path) = match path_strs[0].as_str() {
        "system" => (ImportSource::System, path_strs[1..].to_vec()),
        "local" => (ImportSource::Local, path_strs[1..].to_vec()),
        package_name => (
            ImportSource::Package(package_name.to_string()),
            path_strs[1..].to_vec(),
        ),
    };

    let import_kind = build_import_kind(kind);
    let mut import = Import::new(source, module_path, import_kind);
    if let Some(alias_box) = alias_opt {
        if let Some(alias_name) = extract_identifier(alias_box) {
            import = import.with_alias(alias_name.to_string());
        }
    }
    ctx.imports.push(import);
}

/// Lower a function declared inside another function's body.
///
/// It lowers exactly like a lambda bound to its name: a closure whose body
/// reads enclosing locals — the enclosing `allocator` among them — through its
/// environment. The body is emitted under a symbol unique to this declaration,
/// so two functions may each declare a nested function of the same name, and a
/// nested function may shadow a top-level one. Inside its body the name calls
/// the function itself.
///
/// A function device code reaches is no closure: it captures nothing, so it
/// is lowered once as a function of its own, which every body calls directly
/// and a device helper cloned from any of them can call. In the body of a
/// function lowered that way, a declaration device code does not reach is one
/// that body never reads, and lowers to nothing.
// Note: Nested function declarations currently route through closure lowering.
// GPU functions cannot be nested here because GPU kernel bodies cannot accept
// environment pointers.
fn lower_nested_function_decl(
    ctx: &mut LoweringContext,
    decl: &crate::ast::statement::FunctionDeclarationData,
    stmt: &Statement,
) -> Result<(), LoweringError> {
    use super::expression::lambda_expr::{lower_closure, ClosureSource};

    if let Some(function) = ctx.type_checker.device_nested_function(stmt.id) {
        return lower_nested_function_itself(ctx, function, stmt);
    }
    if ctx.lowers_nested_function_itself {
        return Ok(());
    }
    let Some(body) = decl.body.as_deref() else {
        return Err(LoweringError::unsupported_statement(
            format!("nested function '{}' has no body", decl.name),
            stmt.span,
        ));
    };
    let written_ty = Type::new(
        TypeKind::Function(Box::new(crate::ast::types::FunctionTypeData {
            generics: None,
            params: decl.params.clone(),
            return_type: decl.return_type.clone(),
        })),
        stmt.span,
    );
    let ty = super::apply_generic_sub(&ctx.resolve_self_in(&written_ty), &ctx.generic_subs);
    let closure = ClosureSource {
        expr: None,
        symbol: ctx.closure_symbol(ClosureKind::NestedFunction(decl.name.clone()), stmt.id),
        self_name: Some(&decl.name),
        params: &decl.params,
        return_type: decl.return_type.as_deref(),
        body,
        properties: &decl.properties,
        ty: ty.clone(),
        lent: Default::default(),
        span: stmt.span,
    };

    // The name is bound only once the closure is stored, so the body cannot
    // capture the not-yet-initialized local it is about to be stored in.
    let local = ctx.alloc_local(decl.name.clone(), ty, stmt.span);
    lower_closure(ctx, &closure, Some(Place::new(local)))?;
    ctx.bind_local_name(decl.name.clone(), local);
    Ok(())
}

/// Lowers the function `function`, which `stmt` declares in the body being
/// lowered, as a function of its own, with no closure over it: device code
/// calls it, and the type checker admitted it only because it captures
/// nothing, so it takes exactly the parameters it declares, as a top-level
/// function does. The name binds no local, so every call names the function
/// directly.
fn lower_nested_function_itself(
    ctx: &mut LoweringContext,
    function: &DeclaredFunction,
    stmt: &Statement,
) -> Result<(), LoweringError> {
    let lowered = super::lower_nested_function(ctx, stmt)?;
    ctx.lambda_bodies.push(LambdaInfo {
        symbol: Symbol::declared(function),
        body: lowered.body,
        requests: lowered.requests,
        captures: Vec::new(),
    });
    ctx.lambda_bodies.extend(lowered.lambdas);
    Ok(())
}
