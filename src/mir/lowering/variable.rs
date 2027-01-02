// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::destructure::destructured_part;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::statement::{
    BindingResidency as AstResidency, Statement, VariableDeclaration, VariableDeclarationType,
};
use crate::ast::type_arguments::TypeArgument;
use crate::ast::type_arguments::{rewritten, TypeArgKind};
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::body::{BindingResidency as MirResidency, DeviceHandleId};
use crate::mir::option_layout::resolve_alias;
use crate::mir::types::MirType;
use crate::mir::{
    Constant, Operand, Place, Rvalue, StatementKind as MirStatementKind, StorageClass, Terminator,
    TerminatorKind,
};

use super::context::NameBinding;
use super::expression::lambda_expr::lower_lambda_itself;
use super::fresh_value_slots::BranchStore;
use super::helpers::{coerce_rvalue_in, release_coerced_source};
use super::kept_parameters::end_stored_payloads;
use super::stored_values::StoredValue;
use super::{lower_expression, LoweringContext};
use crate::error::lowering::LoweringError;

/// Fence outstanding device writes and copy the gpu binding `binding` back to
/// its host value, for a read the readback pass cannot see: one that hands the
/// binding to a runtime call as an argument, as `g.slice(range)` does.
pub(crate) fn emit_cross_residency_readback(
    ctx: &mut LoweringContext,
    binding: crate::mir::Local,
    span: Span,
) {
    ctx.current_block =
        crate::mir::residency::append_readback(&mut ctx.body, ctx.current_block, binding, span);
}

/// Opens a fresh activation of `handle`, so this execution of a `gpu`
/// binding's declaration starts with no device buffer — its first launch
/// uploads the host value — while an enclosing activation of the same binding
/// (a recursive caller) keeps its own buffer.
pub(crate) fn emit_gpu_activation(ctx: &mut LoweringContext, handle: DeviceHandleId, span: Span) {
    emit_void_runtime_call(
        ctx,
        &crate::mir::compiler_intrinsics::ACQUIRE,
        vec![handle_operand(handle, span)],
        span,
    );
}

/// Hands the live activation of handle `from`, and the device buffer it holds,
/// to handle `to`, and reopens `from` with no buffer. Each activation is
/// released after its own last use (`mir::residency::place_device_releases`).
fn emit_gpu_transfer(
    ctx: &mut LoweringContext,
    from: DeviceHandleId,
    to: DeviceHandleId,
    span: Span,
) {
    emit_void_runtime_call(
        ctx,
        &crate::mir::compiler_intrinsics::TRANSFER,
        vec![handle_operand(from, span), handle_operand(to, span)],
        span,
    );
}

/// Exchanges the live activations of two handles, and the device buffers they
/// hold: the device half of `swap(out a, out b)` over two `gpu var` bindings,
/// emitted after the call that exchanged their host arrays.
pub(super) fn emit_gpu_exchange(
    ctx: &mut LoweringContext,
    (first, second): (DeviceHandleId, DeviceHandleId),
    span: Span,
) {
    emit_void_runtime_call(
        ctx,
        &crate::mir::compiler_intrinsics::EXCHANGE,
        vec![handle_operand(first, span), handle_operand(second, span)],
        span,
    );
}

fn handle_operand(handle: DeviceHandleId, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: Literal::Integer(IntegerLiteral::I64(handle.0 as i64)),
    }))
}

/// Emits a borrowing call to a runtime entry, splitting the current block.
/// Borrowing because terminator-operand copies are not IncRef'd by RC insertion,
/// so any managed argument survives the call. The destination is a `void`
/// temp, so any status the entry returns is intentionally discarded —
/// failures surface through the runtime's own log, not the program.
fn emit_void_runtime_call(
    ctx: &mut LoweringContext,
    intrinsic: &crate::mir::compiler_intrinsics::Intrinsic,
    args: Vec<Operand>,
    span: Span,
) {
    let func = Operand::runtime(intrinsic.callee(), span);
    let dest_local = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let after_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func,
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(dest_local),
            target: Some(after_bb),
        },
        span,
    ));
    ctx.set_current_block(after_bb);
}

/// The type an alias name ultimately stands for.
///
/// A declared type reaches lowering spelled the way it was written, so
/// `type Meters is int` arrives as `Custom("Meters")`. Left that way, every
/// decision that follows reads an opaque name rather than the type behind it:
/// the coercion the initializer needs, the storage the value gets, and whether
/// it is reference counted. A generic alias stands for its template at the
/// arguments it is written with (`Opt<Node>` for `type Opt<T> is T?` is
/// `Node?`), and aliases may chain; [`resolve_alias`] reads both, the same way
/// the optional layout and the release path do. A cycle yields the type as
/// written.
fn resolve_alias_target(tc: &crate::type_checker::TypeChecker, ty: &Type) -> Type {
    resolve_alias(&ty.kind, tc.type_definitions()).unwrap_or_else(|| ty.clone())
}

/// A declared type in the form every later pass expects.
///
/// A type reaches lowering spelled the way it was written, while the rest of
/// the pipeline reads the canonical form that inference produces. Two spellings
/// diverge: an alias stands in for the type behind it, and an optional written
/// as a generic argument keeps its payload inside a type-argument expression
/// where nothing looks for it. Both leave a later pass reading a name instead of
/// a type — which storage to give the value, which coercion its initializer
/// needs, and whether the value is reference counted all then answer wrongly.
pub(crate) fn canonical_declared_type(tc: &crate::type_checker::TypeChecker, ty: &Type) -> Type {
    let resolved = resolve_alias_target(tc, ty);
    // A tuple's elements carry their nullable flag the way a generic
    // argument does, so each is folded the same way: left as a flag, the
    // drop path reads `(int?, String)` as holding a bare `int` and never
    // releases the optional's box.
    if let TypeKind::Tuple(elements) = &resolved.kind {
        let canonical_elements = elements
            .iter()
            .map(|element| canonical_type_argument(tc, element))
            .collect();
        return Type::new(TypeKind::Tuple(canonical_elements), resolved.span);
    }
    let TypeKind::Custom(name, Some(args)) = &resolved.kind else {
        return resolved;
    };
    let canonical_args = args
        .iter()
        .map(|arg| canonical_type_argument(tc, arg))
        .collect();
    Type::new(
        TypeKind::Custom(name.clone(), Some(canonical_args)),
        resolved.span,
    )
}

/// One type argument of a declared generic type, in canonical form.
///
/// The nullable half of `int?` rides on the type argument rather than on the
/// type inside it. Readers
/// that take the inner type alone — the element-drop path among them — then see
/// a bare `int` and treat the element as a value with nothing to release.
/// Folding the flag into the type is what makes `[int?]` and `[Option<int>]`
/// the single type they are meant to be. Arguments that are not types, such as
/// the size in `[T; N]`, are carried through untouched.
fn canonical_type_argument(
    tc: &crate::type_checker::TypeChecker,
    arg: &TypeArgument,
) -> TypeArgument {
    let TypeArgKind::Type(ty, is_nullable) = &arg.node else {
        return arg.clone();
    };
    let inner = canonical_declared_type(tc, ty);
    let canonical = if *is_nullable {
        Type::new(TypeKind::Option(Box::new(inner)), ty.span)
    } else {
        inner
    };
    rewritten(arg, TypeArgKind::Type(Box::new(canonical), false))
}

/// Resolves a declaration's type and initializer operand. Returns the
/// variable type, the initializer expression (borrowed from `decl`), and an
/// already-lowered operand when type inference forced an early lowering.
fn resolve_decl_init<'d>(
    ctx: &mut LoweringContext,
    decl: &'d VariableDeclaration,
    span: &Span,
) -> Result<(Type, Option<&'d Expression>, Option<Operand>), LoweringError> {
    if let Some(type_expr) = &decl.typ {
        // A written type is the one spelling of a local's type that the type
        // checker never rewrites: `var x Tagged<T>` still names the enclosing
        // body's parameter. The instantiation's substitution has to be applied
        // here, or the local is released as `Tagged<T>` — whose field is a bare
        // parameter, so the shared drop sees nothing managed to release.
        return Ok((
            ctx.declared_type(type_expr),
            decl.initializer.as_deref(),
            None,
        ));
    }
    let Some(init_expr) = decl.initializer.as_deref() else {
        return Err(LoweringError::unsupported_expression(
            format!("Cannot determine type for variable '{}'", decl.name),
            *span,
        ));
    };
    if let Some(ty) = ctx.recorded_type(init_expr.id) {
        return Ok((ty, Some(init_expr), None));
    }
    // No recorded type: lower now to infer it.
    let op = lower_expression(ctx, init_expr, None)?;
    let ty = op.ty(&ctx.body).clone();
    Ok((ty, Some(init_expr), Some(op)))
}

pub fn lower_variable(
    ctx: &mut LoweringContext,
    decls: &[VariableDeclaration],
    span: &Span,
) -> Result<(), LoweringError> {
    for decl in decls {
        lower_single_variable(ctx, decl, span)?;
    }
    Ok(())
}

/// Lower one variable declaration: resolve its type, allocate the local, apply
/// residency metadata, and lower the initializer.
fn lower_single_variable(
    ctx: &mut LoweringContext,
    decl: &VariableDeclaration,
    span: &Span,
) -> Result<(), LoweringError> {
    if bind_slot_part(ctx, decl)?
        || bind_lending_parameter_alias(ctx, decl)
        || lower_lambda_device_code_binds(ctx, decl)?
    {
        return Ok(());
    }
    let (var_ty, init_expr_opt, pre_lowered_op) = resolve_decl_init(ctx, decl, span)?;
    if let (Some(init), None) = (init_expr_opt, &pre_lowered_op) {
        if super::field_groups::lower_grouped_declaration(ctx, decl, (&var_ty, init), *span)? {
            return Ok(());
        }
    }
    let var_ty_kind = var_ty.kind.clone();
    // Allocate the local but defer binding its name: a shadowing initializer
    // (`let x = x + 1`) must resolve `x` to the outer binding, not the local we
    // are declaring. The name becomes resolvable only after the initializer is
    // lowered.
    let local = ctx.alloc_local(decl.name.clone(), var_ty, *span);
    ctx.body.local_decls[local.0].name_span = decl.name_span;

    apply_variable_residency(ctx, local, decl, span);
    super::held_by_path::declare_owner_slot(ctx, local, decl, *span);

    if let Some(init_expr) = init_expr_opt {
        let target = super::held_by_path::store_target(ctx, local, init_expr);
        assign_variable_initializer(ctx, target, init_expr, pre_lowered_op, &var_ty_kind, span)?;
        super::held_by_path::complete_definition(ctx, (local, target), true, *span);
        release_consumed_binding(ctx, init_expr, *span)?;
    } else {
        start_optional_absent(ctx, local, *span);
    }
    ctx.bind_local_name(decl.name.clone(), local);
    Ok(())
}

/// Binds `decl`, a part of a destructured loop variable, to the part of the
/// element slot it takes apart when that variable names the slot its loop
/// is at, as the type checker decides ([`LoopPlaces::is_part`],
/// [`LoopFacts::binds_slot`]): it has no local of its own, so a write
/// through it writes the element. Answers whether it did; false, with
/// nothing emitted, for any other declaration.
///
/// [`LoopPlaces::is_part`]: crate::type_checker::loop_places::LoopPlaces::is_part
/// [`LoopFacts::binds_slot`]: crate::type_checker::loop_facts::LoopFacts::binds_slot
fn bind_slot_part(
    ctx: &mut LoweringContext,
    decl: &VariableDeclaration,
) -> Result<bool, LoweringError> {
    let (Some((whole, index)), Some(part)) = (destructured_part(decl), decl.initializer.as_deref())
    else {
        return Ok(false);
    };
    if !ctx.type_checker.loops.places.is_part(part.id) {
        return Ok(false);
    }
    let Some(NameBinding::ElementSlot(slot)) = ctx.resolve_name(whole) else {
        return Ok(false);
    };
    let slot = slot.clone();
    let ty = (ctx.recorded_type(part.id))
        .ok_or_else(|| LoweringError::type_not_found(part.id, part.span))?;
    ctx.bind_slot_name(&decl.name, slot.part(index, ty));
    Ok(true)
}

/// Lowers `decl`, a `let` bound to a lambda literal in device code, which
/// holds no function values, as a function device code declares is lowered: as
/// a function of its own when device code calls it, and to nothing when none
/// does. The name binds no local, so every call names the function directly.
/// Answers whether it did; false, with nothing emitted, for any other
/// declaration and in host code.
fn lower_lambda_device_code_binds(
    ctx: &mut LoweringContext,
    decl: &VariableDeclaration,
) -> Result<bool, LoweringError> {
    let Some((literal, lambda)) = decl.let_bound_lambda().filter(|_| ctx.lowers_device_code) else {
        return Ok(false);
    };
    if let Some(function) = ctx.type_checker.device_nested_function(literal.id) {
        lower_lambda_itself(ctx, function, (literal, lambda))?;
    }
    Ok(true)
}

/// Binds `decl`, a `let` naming a function-typed parameter every call
/// through which lends some of its arguments
/// ([`crate::mir::Signature::lent_value_params`]), to the parameter's own
/// local: the binding is the parameter, so a call through it lends what a
/// call through the parameter does, and the body still reads the parameter
/// only as a callee. The type checker records the parameter as lending at
/// run time only where every read of such a `let` is a callee. Answers
/// whether it did; false, with nothing emitted, for any other declaration.
fn bind_lending_parameter_alias(ctx: &mut LoweringContext, decl: &VariableDeclaration) -> bool {
    if decl.declaration_type != VariableDeclarationType::Immutable || decl.destructures() {
        return false;
    }
    let Some(ExpressionKind::Identifier(name, _)) = decl.initializer.as_deref().map(|e| &e.node)
    else {
        return false;
    };
    let Some(&NameBinding::Local(parameter)) = ctx.resolve_name(name) else {
        return false;
    };
    let lending = &ctx.body.signature.lent_value_params;
    if !lending.contains_key(&parameter) {
        return false;
    }
    ctx.bind_local_name(decl.name.clone(), parameter);
    true
}

/// Write the absent value into `local` when it is an optional declared with
/// no initializer: such a variable reads `None` until it is assigned, on
/// every path, and an optional held as its bytes has no other way to say so.
fn start_optional_absent(ctx: &mut LoweringContext, local: crate::mir::Local, span: Span) {
    let ty = ctx.body.local_decls[local.0].ty.clone();
    if !matches!(ty.kind, TypeKind::Option(_)) {
        return;
    }
    let absent = Operand::Constant(Box::new(crate::mir::Constant {
        span,
        ty,
        literal: Literal::None,
    }));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(local), Rvalue::Use(absent)),
        span,
    });
}

/// End the storage of the binding `expr` was read from when the type checker
/// records that consuming it there hands its reference on
/// (`type_checker::use_after_move::ConsumedArguments`); its release lands
/// where its storage ends.
///
/// `var b = a` moves a value with a drop hook: the type checker consumes `a`,
/// so nothing reads it again. The copy into `b` shares the reference, and were
/// `a` to keep its own, `b.drop()` would not release the last one and the hook
/// would run only when `a`'s scope ends. Ending `a` here releases its reference
/// right after the copy; drop elaboration (`mir::drop_elaboration`) then
/// removes, or guards by a drop flag, the end of `a` its scope exit would
/// otherwise reach a second time. A call that keeps `a` but lends it consumes
/// it the same way, its callee holding a reference of its own; a callee that
/// owns the parameter takes `a`'s own reference by `move` instead
/// (`lowering::kept_parameters`).
pub(crate) fn release_consumed_binding(
    ctx: &mut LoweringContext,
    expr: &Expression,
    span: Span,
) -> Result<(), LoweringError> {
    // A branch value of a conditional or a match ends the binding it reads
    // on its own path ([`store_branch_value`]), so the whole value consumes
    // nothing here.
    if let Some(source) = consumed_read(ctx, expr)? {
        end_consumed_binding(ctx, source, span);
    }
    Ok(())
}

/// What became of a read the type checker records as consumed, by the id of
/// the expression consuming it ([`LoweringContext::consumed_reads`]).
pub(crate) enum ConsumedRead {
    /// The binding read, which the site consuming it has yet to end.
    Pending(crate::mir::Local),
    /// The site consuming it ended the binding where it handed it over
    /// (`lowering::kept_parameters`, `lowering::wrapped_bindings`), so no
    /// later site ends it again.
    Ended,
}

/// The bindings a call's arguments consume, the receiver of a method call
/// among them, each once, with the id of the first argument naming it. Each
/// read is taken: the caller ends every binding returned.
pub(crate) fn consumed_argument_locals(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
) -> Result<Vec<(usize, crate::mir::Local)>, LoweringError> {
    consumed_operand_locals(ctx, member_receiver(func), args)
}

/// The receiver a call through `func` passes, when `func` names a member of
/// it.
pub(crate) fn member_receiver(func: &Expression) -> Option<&Expression> {
    if let ExpressionKind::Member(receiver, _) = &func.node {
        Some(receiver)
    } else {
        None
    }
}

/// The bindings a call's operands consume — its `receiver`, when it passes
/// one, and its arguments — each once, with the id of the first operand
/// naming it. Each read is taken: the caller ends every binding returned.
pub(crate) fn consumed_operand_locals(
    ctx: &mut LoweringContext,
    receiver: Option<&Expression>,
    args: &[Expression],
) -> Result<Vec<(usize, crate::mir::Local)>, LoweringError> {
    let mut consumed: Vec<(usize, crate::mir::Local)> = Vec::new();
    for argument in receiver.into_iter().chain(args.iter().map(argument_value)) {
        let Some(local) = consumed_read(ctx, argument)? else {
            continue;
        };
        if !consumed.iter().any(|&(_, found)| found == local) {
            consumed.push((argument.id, local));
        }
    }
    Ok(consumed)
}

/// The ids of a call's operands — its `receiver`, when it passes one, and
/// its arguments — whose consumed read an earlier step of the call already
/// ended ([`ConsumedRead::Ended`]), which the site consuming them still takes.
pub(crate) fn ended_operand_reads(
    ctx: &LoweringContext,
    receiver: Option<&Expression>,
    args: &[Expression],
) -> Vec<usize> {
    (receiver.into_iter())
        .chain(args.iter().map(argument_value))
        .map(|operand| operand.id)
        .filter(|id| matches!(ctx.consumed_reads.get(id), Some(ConsumedRead::Ended)))
        .collect()
}

/// The value an argument passes: a named argument's value, or the argument.
pub(crate) fn argument_value(arg: &Expression) -> &Expression {
    if let ExpressionKind::NamedArgument(_, value) = &arg.node {
        value
    } else {
        arg
    }
}

/// Whether the site `expr` consumes the binding it names in the body being
/// lowered, read at the type this copy of the body gives it
/// ([`crate::type_checker::TypeChecker::consumes_in_copy`]).
pub(crate) fn is_consumed_here(ctx: &LoweringContext, expr: &Expression) -> bool {
    let at_copy = |ty: &Type| ctx.instantiated_type(ty);
    (ctx.type_checker).consumes_in_copy(expr, at_copy, ctx.self_type.as_ref())
}

/// Whether `local` is a binding of the body's own rather than a parameter,
/// whose reference belongs to the caller.
pub(crate) fn is_own_binding(ctx: &LoweringContext, local: crate::mir::Local) -> bool {
    local.0 > ctx.body.arg_count
}

/// Whether `value`'s read of `binding`, a binding of the body's own, is a
/// consumed read no site has ended yet: the site `value` is handed to
/// consumes the binding and has still to end it.
pub(crate) fn is_pending_own_read(
    ctx: &LoweringContext,
    value: &Expression,
    binding: crate::mir::Local,
) -> bool {
    let is_pending = matches!(
        ctx.consumed_reads.get(&argument_value(value).id),
        Some(ConsumedRead::Pending(read)) if *read == binding
    );
    is_pending && is_own_binding(ctx, binding)
}

/// The binding the lowering of `expr` read, when the type checker records
/// that consuming `expr` hands its reference on; `None` for any other
/// expression, and for one whose call already ended the binding. Refused
/// when the lowering of a consumed expression read no binding, which would
/// leave the binding released only where its scope ends.
pub(crate) fn consumed_read(
    ctx: &mut LoweringContext,
    expr: &Expression,
) -> Result<Option<crate::mir::Local>, LoweringError> {
    if !is_consumed_here(ctx, expr) {
        return Ok(None);
    }
    match ctx.consumed_reads.remove(&expr.id) {
        Some(ConsumedRead::Pending(local)) => Ok(Some(local)),
        Some(ConsumedRead::Ended) => Ok(None),
        None => Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::MirValidationFailed,
            "a consumed argument was lowered without reading the binding it names",
            expr.span,
        )),
    }
}

/// End `local`'s storage where a consuming site gave its value up, and
/// whether it did. A parameter's reference belongs to the caller, so
/// consuming a parameter ends nothing here.
pub(crate) fn end_consumed_binding(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    span: Span,
) -> bool {
    if !is_own_binding(ctx, local) {
        return false;
    }
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::StorageDead(Place::new(local), crate::mir::EndCause::Consumed),
        span,
    });
    true
}

/// The optional `target_ty` a variable is declared as, holding `op`, a read
/// out of a place, when the optional is laid out as its payload's own
/// pointer: the read re-spelled at the optional's type, a borrow like the
/// read itself (`var y Handle? = l[0]` borrows the element as
/// `let y = l[0]` does), rather than a `Some(..)` built around a copy of it,
/// which reference counting funds and which would hold the value beside its
/// place.
pub(crate) fn optional_view_of_read(
    ctx: &LoweringContext,
    op: &Operand,
    target_ty: &Type,
) -> Option<Rvalue> {
    let Operand::Copy(place) = op else {
        return None;
    };
    if place.projection.is_empty() {
        return None;
    }
    pointer_optional_view(ctx, op, target_ty)
}

/// The optional `target_ty` a call or constructor is handed `op` at, a bare
/// value of type `op_ty` read whole or out of a place, when the optional is
/// laid out as its payload's own pointer: the read re-spelled at the
/// optional's type. A callee that only lends the argument then borrows the
/// binding (`peek(a, None)` with `n Node?`) as it would the bare value,
/// rather than a `Some(..)` built around a copy of it, which reference
/// counting funds as a second holder beside the binding's own for the call.
/// Where the site keeps the value, reference counting funds the view's hand-
/// off as it funds any borrow's.
///
/// TODO: a view of a resource parameter (`peek(a, None)` inside
/// `fn outer(a Node)`) lent to a callee not stamped quiet is refused as a
/// borrow, since other code may reach a parameter, and is a counted copy:
/// two holders for the call.
pub(crate) fn optional_view_of_argument(
    ctx: &LoweringContext,
    op: &Operand,
    op_ty: &Type,
    target_ty: &Type,
) -> Option<Rvalue> {
    let is_bare_value =
        matches!(op, Operand::Copy(_)) && !matches!(op_ty.kind, TypeKind::Option(_));
    is_bare_value
        .then(|| pointer_optional_view(ctx, op, target_ty))
        .flatten()
}

/// `op` re-spelled at `target_ty`, when that optional is laid out as its
/// payload's own pointer, which is the very pointer `op` reads.
fn pointer_optional_view(ctx: &LoweringContext, op: &Operand, target_ty: &Type) -> Option<Rvalue> {
    let views = crate::mir::option_layout::is_nullable_pointer_optional(
        &target_ty.kind,
        ctx.body.layout_scope(),
    );
    views.then(|| Rvalue::Cast(Box::new(op.clone()), target_ty.clone()))
}

/// Stores `value`, one branch value of a conditional, a match or a block,
/// into `local`, the place its whole value is written to, as a store of
/// `value` alone would: a payload binding whose store ends the optional it
/// was matched out of takes the optional's own reference
/// ([`store_handed_payload`]), and a binding the type checker consumes there
/// ends right after the copy, on this branch's path only
/// ([`release_consumed_binding`]). A fresh temp the branch built is released
/// once `local` holds its own reference.
///
/// The value is converted to the type `local` holds, as one bound to a
/// variable of that type is: a bare value is wrapped for an optional, and a
/// narrower number widened.
///
/// Beside a binding another branch lends, a value the branch builds is
/// stored into the slot `local` borrows it from, and a branch that branches
/// again stores each of its own into `local` ([`super::fresh_value_slots`]).
///
/// A branch of no value stores nothing: where a value is read, the type
/// checker accepts a `void` branch only when it never finishes (a call to a
/// `@diverges` function), whose continuation nothing reaches, as a body's
/// tail of no value returns nothing ([`super::helpers::lower_as_return`]).
pub(crate) fn store_branch_value(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    value: &Expression,
    span: Span,
) -> Result<(), LoweringError> {
    if let ExpressionKind::Block(statements, last) = &value.node {
        return store_block_branch_value(ctx, local, (statements, last), span);
    }
    match super::fresh_value_slots::branch_store(ctx, local, value) {
        BranchStore::Direct => store_own_branch_value(ctx, local, value, span),
        BranchStore::Nested => store_nested_branch_value(ctx, local, value),
        BranchStore::Slot(slot) => {
            store_own_branch_value(ctx, slot, value, span)?;
            let read = Rvalue::Use(Operand::Copy(Place::new(slot)));
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(local), read),
                span,
            });
            Ok(())
        }
    }
}

/// Stores a branch written as a block into `local`: its statements run in a
/// scope of their own, and its last value is the branch's value, stored as
/// that value alone would be ([`store_branch_value`]) before the scope ends.
/// A binding the block declares is the block's own, never a temp of the
/// value its last line reads: it ends where the block does, unless that
/// last value consumed it, and a name it shadows is the outer binding again
/// after the block.
fn store_block_branch_value(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    (statements, last): (&[Statement], &Expression),
    span: Span,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    for statement in statements {
        super::statement::lower_statement(ctx, statement)?;
    }
    store_branch_value(ctx, local, last, span)?;
    ctx.pop_scope(span);
    Ok(())
}

/// Stores each branch value of `value`, a conditional or a match that is
/// itself one branch's value, into `local` ([`store_branch_value`]).
fn store_nested_branch_value(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    value: &Expression,
) -> Result<(), LoweringError> {
    lower_expression(ctx, value, Some(Place::new(local))).map(|_| ())
}

/// Stores `value`, one branch value, into `local` itself
/// ([`store_branch_value`]).
fn store_own_branch_value(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    value: &Expression,
    span: Span,
) -> Result<(), LoweringError> {
    if store_hands_over_payload(ctx, value) {
        store_handed_payload(ctx, local, value, span)?;
        return release_consumed_binding(ctx, value, span);
    }
    let watermark = ctx.body.local_decls.len();
    let op = lower_expression(ctx, value, None)?;
    let op_ty = super::helpers::operand_value_type(ctx, &op);
    if matches!(op_ty.kind, TypeKind::Void) {
        return release_consumed_binding(ctx, value, span);
    }
    // TODO: a local with an arm that lends (`l[0]`) beside one whose value is
    // its own (`let h = Token(5) if c else l[0]`), and a variable that held a
    // value of its own assigned from such a branch (`h = l[0] if c else l[1]`),
    // both own what they hold, so the lent resource gains a second holder.
    // A call's argument keeps the two apart in an owner slot
    // (`fresh_value_slots`); a binding has none.
    if is_lent_resource(ctx, &op, &op_ty) {
        ctx.lent_branch_values.insert(local);
        ctx.lend_to_value(local, watermark);
    }
    let held_ty = ctx.body.local_decls[local.0].ty.clone();
    if let Some(converted) = converted_branch_value(ctx, &op, (&op_ty, &held_ty), span) {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(Place::new(local), converted),
            span,
        });
        release_coerced_source(ctx, &op, &op_ty, &held_ty, watermark, span);
        return release_consumed_binding(ctx, value, span);
    }
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(local), Rvalue::Use(op.clone())),
        span,
    });
    if let Operand::Copy(p) | Operand::Move(p) = &op {
        if p.local != local {
            ctx.emit_temp_drop(p.local, watermark, span);
        }
    }
    release_consumed_binding(ctx, value, span)
}

/// Whether `op`, a value of type `ty`, is a resource read out of a place that
/// keeps holding it, directly or by a branch of the value `op` names.
fn is_lent_resource(ctx: &LoweringContext, op: &Operand, ty: &Type) -> bool {
    let is_place_read = (op.place()).is_some_and(|place| {
        !place.projection.is_empty()
            || ctx.borrowed_temps.contains(&place.local)
            || ctx.lent_branch_values.contains(&place.local)
    });
    is_place_read && ctx.type_checker.resource_types().holds(&ty.kind)
}

/// `op`, a branch's value of type `op_ty`, converted to `held_ty`, the type
/// the whole value is held at, or `None` when the branch stores `op` as it is:
/// a value of that type already, the absent value, which is written at the
/// type it is stored as, and a bare value held by an optional laid out as the
/// value's own pointer, which is that very pointer.
fn converted_branch_value(
    ctx: &mut LoweringContext,
    op: &Operand,
    (op_ty, held_ty): (&Type, &Type),
    span: Span,
) -> Option<Rvalue> {
    let is_its_own_optional = !matches!(op_ty.kind, TypeKind::Option(_))
        && crate::mir::option_layout::is_nullable_pointer_optional(
            &held_ty.kind,
            ctx.body.layout_scope(),
        );
    let is_absent = matches!(op, Operand::Constant(constant) if constant.literal == Literal::None);
    if is_absent || is_its_own_optional || op_ty.kind == held_ty.kind {
        return None;
    }
    Some(coerce_rvalue_in(ctx, op.clone(), op_ty, held_ty, span))
}

/// Whether storing `value` hands on the payload binding it names, ending the
/// optional it was matched out of ([`TypeChecker::ended_scrutinee`]).
///
/// [`TypeChecker::ended_scrutinee`]: crate::type_checker::TypeChecker::ended_scrutinee
pub(crate) fn store_hands_over_payload(ctx: &LoweringContext, value: &Expression) -> bool {
    (ctx.type_checker)
        .ended_scrutinee(argument_value(value))
        .is_some()
}

/// Initializes `local` with the payload binding `init_expr` names, when the
/// store ends the optional the binding was matched out of
/// ([`store_hands_over_payload`]): `local` takes the optional's own
/// reference rather than a retained copy beside it, converted to its type
/// only once it is taken over (`StoredValue::hand_over`).
pub(crate) fn store_handed_payload(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    init_expr: &Expression,
    span: Span,
) -> Result<(), LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let op = lower_expression(ctx, init_expr, None)?;
    let ty = super::helpers::resolve_arg_type(ctx, init_expr, &op);
    let declared = ctx.body.local_decls[local.0].ty.clone();
    let stored = StoredValue::owing(op, ty, declared, watermark).hand_over(ctx, init_expr, span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(local), Rvalue::Use(stored.op.clone())),
        span,
    });
    end_stored_payloads(ctx, [stored.handed], span);
    stored.release_source(ctx, span);
    Ok(())
}

/// Apply shared-storage and host/gpu residency metadata to a freshly-declared
/// local, allocating a device handle (and opening its activation) for gpu vars.
fn apply_variable_residency(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    decl: &VariableDeclaration,
    span: &Span,
) {
    if decl.is_shared {
        ctx.body.local_decls[local.0].storage_class = StorageClass::GpuShared;
    }
    ctx.body.local_decls[local.0].residency = match decl.residency {
        AstResidency::Host => MirResidency::Host,
        AstResidency::Gpu => MirResidency::Gpu,
    };
    if ctx.body.local_decls[local.0].residency != MirResidency::Gpu {
        return;
    }
    match gpu_move_source_handle(ctx, decl, MirResidency::Gpu) {
        // A move out of a borrowed parameter shares the caller's handle and
        // stays borrowed: the caller still owns the buffer, and a parameter is
        // never assigned a new value that could land in it.
        Some((handle, true)) => {
            ctx.body.local_decls[local.0].device_handle = Some(handle);
            ctx.body.local_decls[local.0].device_handle_borrowed = true;
        }
        // `gpu let/var b = a` where `a` is a gpu-resident binding is a move (the
        // type checker has consumed `a`): `b` takes over `a`'s live activation
        // and the device buffer it holds, so `b`'s first launch reuses the
        // already-uploaded buffer. `b` gets a handle of its own rather than
        // sharing `a`'s, because `a` may be assigned a new value afterwards and
        // that value is uploaded into `a`'s handle — which the transfer leaves
        // with a fresh activation and no buffer, not the one `b` now holds.
        Some((source, false)) => {
            let handle = ctx.fresh_device_handle();
            ctx.body.local_decls[local.0].device_handle = Some(handle);
            emit_gpu_transfer(ctx, source, handle, *span);
        }
        None => {
            let handle = ctx.fresh_device_handle();
            ctx.body.local_decls[local.0].device_handle = Some(handle);
            emit_gpu_activation(ctx, handle, *span);
        }
    }
}

/// Device handle of a same-device move source — a bare identifier initializer
/// bound to a local with a live device handle on the device the target is
/// declared on (`target`) — and whether the source only borrows it. Assigning
/// a device binding to a binding on the same device moves its buffer rather
/// than copying it; a binding on another device is a copy.
fn gpu_move_source_handle(
    ctx: &LoweringContext,
    decl: &VariableDeclaration,
    target: MirResidency,
) -> Option<(DeviceHandleId, bool)> {
    let Expression {
        node: ExpressionKind::Identifier(name, _),
        ..
    } = decl.initializer.as_deref()?
    else {
        return None;
    };
    let src_local = match ctx.resolve_name(name)? {
        NameBinding::Local(local) => *local,
        NameBinding::ElementSlot(_) => return None,
    };
    let src_decl = &ctx.body.local_decls[src_local.0];
    if src_decl.residency != target {
        return None;
    }
    src_decl
        .device_handle
        .map(|handle| (handle, src_decl.device_handle_borrowed))
}

/// Lower a variable's initializer into `local`: assign a pre-lowered operand,
/// use DPS when the types match, or fall back to a temp + cast/assign.
fn assign_variable_initializer(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    init_expr: &Expression,
    pre_lowered_op: Option<Operand>,
    var_ty_kind: &TypeKind,
    span: &Span,
) -> Result<(), LoweringError> {
    let dest = Place::new(local);
    if let Some(op) = pre_lowered_op {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(dest, Rvalue::Use(op)),
            span: *span,
        });
        return Ok(());
    }

    if store_hands_over_payload(ctx, init_expr) {
        return store_handed_payload(ctx, local, init_expr, *span);
    }

    let init_ty = ctx.recorded_type(init_expr.id);
    let types_match = init_ty.as_ref().is_some_and(|ity| {
        MirType::from_type_kind(&ity.kind) == MirType::from_type_kind(var_ty_kind)
    });
    if types_match {
        lower_expression(ctx, init_expr, Some(dest))?;
        return Ok(());
    }

    let watermark = ctx.body.local_decls.len();
    let op = lower_expression(ctx, init_expr, None)?;
    let op_ty = super::helpers::operand_value_type(ctx, &op);
    let target_ty = ctx.body.local_decls[local.0].ty.clone();
    let rvalue = if op_ty.kind != *var_ty_kind {
        optional_view_of_read(ctx, &op, &target_ty)
            .unwrap_or_else(|| coerce_rvalue_in(ctx, op.clone(), &op_ty, &target_ty, *span))
    } else {
        Rvalue::Use(op.clone())
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(dest, rvalue),
        span: *span,
    });
    release_coerced_source(ctx, &op, &op_ty, &target_ty, watermark, *span);
    Ok(())
}
