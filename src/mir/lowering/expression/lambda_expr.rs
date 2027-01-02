// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lambda/closure lowering to MIR.
//!
//! All lambdas — capturing or not — are lowered to **closure structs**, and so
//! is a function declared inside another function's body.
//! A closure struct is a heap allocation: [size][RC][fn_ptr][cap0][cap1]...
//! The lambda variable holds `payload_ptr` (past the 2-word header).
//!
//! Lambda body calling convention:
//!   Local 0      = return value
//!   Local 1      = env_ptr (TypeKind::RawPtr) — implicit first parameter
//!   Local 2..N+1 = user parameters
//!   Local N+2..  = captured values (loaded from env_ptr in codegen)
//!
//! Capture detection: outer-scope variables are added to the lambda context so the
//! body can reference them. After lowering, only those the body MIR references —
//! reads, stores through, indexes with, or passes to a call or kernel launch —
//! are kept as real captures. Unused ones are pruned.

use crate::ast::common::{FunctionProperties, Parameter};
use crate::ast::expression::{Expression, ExpressionKind, LambdaData};
use crate::ast::statement::Statement;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lambda::{CapturedVar, LambdaInfo};
use crate::mir::place::PlaceContext;
use crate::mir::rvalue::AggregateKind;
use crate::mir::symbol::{ClosureKind, Symbol};
use crate::mir::visitor::Visitor;
use crate::mir::{
    BasicBlock, Body, Local, LocalDecl, Operand, Place, Rvalue, StatementKind as MirStatementKind,
    Terminator, TerminatorKind,
};

use crate::mir::lowering::context::{LoweringContext, NameBinding};
use crate::mir::lowering::expression::function_reference::lower_function_closure;
use crate::mir::lowering::expression::identifier_expr::lower_self_reference_value;
use crate::mir::lowering::expression::unshare::ElementPath;
use crate::mir::lowering::helpers::lower_body_as_return;
use crate::mir::lowering::kept_parameters::{
    record_and_bind_value_parameters, value_convention_in, without_positions, KeptParameterBindings,
};
use crate::mir::lowering::requests::LoweringRequests;
use crate::mir::lowering::written_parameters::copy_written_parameters;
use crate::mir::lowering::{lower_nested_function, resolve_execution_model, FunctionSource};
use crate::type_checker::DeclaredFunction;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

/// The locals a closure body references: every local it reads, stores
/// through, indexes with, or hands to a call or a kernel launch.
///
/// Writing a local whole is not a reference: the body's copy of an enclosing
/// variable it only ever overwrites needs no value from the environment.
#[derive(Default)]
struct ReferencedLocals {
    locals: HashSet<Local>,
}

impl Visitor for ReferencedLocals {
    fn visit_place(&mut self, place: &Place, context: PlaceContext, location: BasicBlock) {
        if is_reference_to_base(place, context) {
            self.visit_local(place.local, context, location);
        }
        self.visit_projection(place, context, location);
    }

    fn visit_local(&mut self, local: Local, _context: PlaceContext, _location: BasicBlock) {
        self.locals.insert(local);
    }

    fn visit_statement(&mut self, block: BasicBlock, statement: &crate::mir::Statement) {
        match &statement.kind {
            MirStatementKind::DecRef(place) | MirStatementKind::Dealloc(place) => {
                self.visit_local(place.local, PlaceContext::MutatingUse, block);
                self.visit_projection(place, PlaceContext::MutatingUse, block);
            }
            MirStatementKind::Assign(place, rvalue) | MirStatementKind::Reassign(place, rvalue) => {
                self.visit_assign(block, place, rvalue);
            }
            MirStatementKind::IncRef(place) => {
                self.visit_place(place, PlaceContext::NonMutatingUse, block);
            }
            MirStatementKind::StorageLive(_)
            | MirStatementKind::StorageDead(_, _)
            | MirStatementKind::Nop
            | MirStatementKind::ReadHeader(_) => {}
        }
    }
}

/// Whether `context` on `place` needs the value its base local already holds.
/// A projected place always does — a store into `b.v` or `xs[i]` goes through
/// the object `b` or `xs` holds — and so does any use that is not a write.
fn is_reference_to_base(place: &Place, context: PlaceContext) -> bool {
    match context {
        PlaceContext::NonMutatingUse => true,
        PlaceContext::MutatingUse => !place.projection.is_empty(),
        PlaceContext::StorageLive | PlaceContext::StorageDead => false,
    }
}

/// Collect every local `body` references (see [`ReferencedLocals`]).
fn collect_referenced_locals(body: &Body) -> HashSet<Local> {
    let mut referenced = ReferencedLocals::default();
    referenced.visit_body(body);
    referenced.locals
}

pub(crate) fn lower_lambda_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Lambda(lambda) = &expr.node else {
        unreachable!()
    };
    if let Some(function) = ctx.type_checker.device_nested_function(expr.id) {
        lower_lambda_itself(ctx, function, (expr, lambda))?;
        let ty = ctx.resolved_type(expr);
        return lower_function_closure(ctx, expr, function, &ty, dest);
    }
    let closure = ClosureSource {
        expr: Some(expr),
        symbol: ctx.closure_symbol(ClosureKind::Lambda, expr.id),
        self_name: None,
        params: &lambda.params,
        return_type: lambda.return_type.as_deref(),
        body: &lambda.body,
        properties: &lambda.properties,
        ty: ctx.resolved_type(expr),
        lent: lent_positions(ctx, expr.id),
        span: expr.span,
    };
    lower_closure(ctx, &closure, dest)
}

/// Lowers the lambda `literal`, which a `let` binds and device code calls
/// through that binding, as `function`, a function of its own, as a function a
/// body declares and device code calls is lowered
/// ([`lower_nested_function`]). The type checker admitted it only because it
/// captures nothing.
pub(crate) fn lower_lambda_itself(
    ctx: &mut LoweringContext,
    function: &DeclaredFunction,
    (literal, lambda): (&Expression, &LambdaData),
) -> Result<(), LoweringError> {
    let source = FunctionSource {
        declaration: literal.id,
        name: &function.name,
        params: &lambda.params,
        body: Some(&lambda.body),
        properties: &lambda.properties,
        span: literal.span,
    };
    let ty = ctx.resolved_type(literal);
    let return_type = closure_return_type(ctx, lambda.return_type.as_deref(), &ty, literal.span);
    lower_nested_function(ctx, function, source, return_type)
}

/// The argument positions every call reaching the lambda literal `literal`
/// lends: those of the lending parameter it is written at, or those every
/// read of the local holding it is passed to
/// ([`crate::type_checker::TypeChecker::lent_lambda`]).
fn lent_positions(ctx: &mut LoweringContext, literal: usize) -> BTreeSet<usize> {
    match ctx.lent_values.remove(&literal) {
        Some(lent) => lent,
        None => (ctx.type_checker.lent_lambda(literal).cloned()).unwrap_or_default(),
    }
}

/// Everything a closure is built from: a lambda expression, or a function
/// declared inside another function's body.
pub(crate) struct ClosureSource<'a> {
    /// The lambda expression the closure is created by; `None` for a named
    /// nested function.
    pub expr: Option<&'a Expression>,
    /// The symbol the closure's body is emitted under; unique per compilation.
    pub symbol: Symbol,
    /// The name the body calls itself by, for a named nested function.
    pub self_name: Option<&'a str>,
    pub params: &'a [Parameter],
    pub return_type: Option<&'a Expression>,
    pub body: &'a Statement,
    pub properties: &'a FunctionProperties,
    /// The function type of the value the closure is stored in.
    pub ty: Type,
    /// The argument positions every call reaching the closure lends: a
    /// lambda handed to a lending function-typed parameter is lent them,
    /// and its body owns none of them. Empty for any other closure.
    pub lent: BTreeSet<usize>,
    pub span: Span,
}

/// Lower `closure`'s body as a separate function and store a closure over it in
/// `dest` (a fresh temporary when `None`).
///
/// The body sees every enclosing local; only those it references become
/// captures. That includes the enclosing `allocator`, so a call the body makes
/// to a Miri function forwards the enclosing function's allocator.
pub(crate) fn lower_closure(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let held_slots = hold_named_element_slots(ctx, closure);
    let lowered = lower_closure_value(ctx, closure, dest);
    for (name, slot) in held_slots {
        ctx.restore_name(name, slot);
    }
    lowered
}

/// Lowers `closure`'s body and stores the closure over it in `dest`, every
/// element slot it names already held in a local ([`lower_closure`]).
fn lower_closure_value(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let (mut body, requests, captures) = lower_closure_body(ctx, closure)?;
    body.captures.closure = Some(closure.symbol.clone());
    record_lent_captures(ctx, closure, &mut body, &captures);
    ctx.lambda_bodies.push(LambdaInfo {
        symbol: closure.symbol.clone(),
        body,
        requests,
        captures: captures.clone(),
    });
    emit_closure_aggregate(ctx, closure, &captures, dest)
}

/// Reads each element slot `closure`'s body names through the binding of a
/// loop the enclosing body writes through into a temp of its own, and makes
/// the binding's name resolve to that temp until the closure is built, so
/// the closure captures the element's value as it stands, as it captures
/// any binding's. The enclosing scope releases each temp. Returns each name
/// so bound, sorted, with the slot it named, for the caller to restore.
fn hold_named_element_slots(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
) -> Vec<(Rc<str>, Option<NameBinding>)> {
    let binds_a_slot = (ctx.named_bindings()).any(|(_, binding)| match binding {
        NameBinding::ElementSlot(_) => true,
        NameBinding::Local(_) => false,
    });
    if !binds_a_slot {
        return Vec::new();
    }
    let own_names = (closure.params.iter().map(|param| param.name.clone()))
        .chain(closure.self_name.map(str::to_string))
        .collect();
    let named = crate::ast::captures::collect_free_identifiers_excluding(closure.body, &own_names);
    let mut slots: Vec<(&str, ElementPath)> = (named.iter())
        .filter_map(|name| match ctx.resolve_name(name)? {
            NameBinding::ElementSlot(slot) => Some((name.as_str(), slot.clone())),
            NameBinding::Local(_) => None,
        })
        .collect();
    slots.sort_by_key(|(name, _)| *name);
    let mut held = Vec::with_capacity(slots.len());
    for (name, slot) in slots {
        let holder = slot.hold_value(ctx, closure.span);
        let name: Rc<str> = Rc::from(name);
        let previous = ctx.shadow_name(name.clone(), NameBinding::Local(holder));
        held.push((name, previous));
    }
    held
}

/// The return type the function type `ty` states, read at the enclosing
/// body's substitution; `None` when `ty` is not a function type or states
/// none.
fn inferred_return_type(ty: &Type, ctx: &LoweringContext) -> Option<Type> {
    let TypeKind::Function(data) = &ty.kind else {
        return None;
    };
    data.return_type
        .as_deref()
        .map(|return_type| ctx.declared_type(return_type))
}

/// The type a closure of type `ty`, whose declaration at `span` writes the
/// return type `written`, returns. An unannotated lambda returns what the
/// checker inferred from its body, which is the return type of the function
/// type its value is recorded at: lowered as `void` instead, it would disagree
/// with every call of it.
fn closure_return_type(
    ctx: &LoweringContext,
    written: Option<&Expression>,
    ty: &Type,
    span: Span,
) -> Type {
    match written {
        Some(written) => ctx.declared_type(written),
        None => inferred_return_type(ty, ctx).unwrap_or_else(|| Type::new(TypeKind::Void, span)),
    }
}

/// Lower the closure's body, returning it with the requests it makes and the
/// captures it keeps.
fn lower_closure_body(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
) -> Result<(Body, LoweringRequests, Vec<CapturedVar>), LoweringError> {
    let span = closure.span;
    let ret_ty = closure_return_type(ctx, closure.return_type, &closure.ty, span);
    let mut lambda_ctx = closure_context(ctx, closure, &ret_ty);

    let tentative_captures = declare_tentative_captures(ctx, &mut lambda_ctx, closure);
    let owned = bind_closure_owned_parameters(&mut lambda_ctx, closure)?;
    let copies = copy_written_parameters(&mut lambda_ctx, closure.params);

    lower_body_as_return(&mut lambda_ctx, closure.body, &ret_ty)?;
    copies.close(&mut lambda_ctx, span);
    owned.close(&mut lambda_ctx, span);

    // Falling off the end must end the root scope's storage exactly as an
    // explicit `return` does: a capture the body assigns owns the value it last
    // stored, and only its `StorageDead` releases it.
    let last_block_idx = lambda_ctx.current_block.0;
    if lambda_ctx.body.basic_blocks[last_block_idx]
        .terminator
        .is_none()
    {
        lambda_ctx.pop_scope(span);
        lambda_ctx.set_terminator(Terminator::new(TerminatorKind::Return, span));
    }

    let captures = keep_referenced_captures(&mut lambda_ctx.body, &tentative_captures);

    // A body lowered inside this one — a nested lambda, or the thunk a function
    // reference needs — was registered against the inner context and would be
    // discarded with it, leaving codegen a call to a symbol nothing defines.
    ctx.lambda_bodies.append(&mut lambda_ctx.lambda_bodies);

    Ok((lambda_ctx.body, lambda_ctx.requests, captures))
}

/// Records the parameters the closure's body owns — every one its function
/// type hands a reference on at, the convention each call through its value
/// follows, but for those every call reaching it lends — and binds each to
/// a local of its own at the body's entry. A GPU closure owns none: device
/// code holds no counts.
fn bind_closure_owned_parameters(
    lambda_ctx: &mut LoweringContext,
    closure: &ClosureSource,
) -> Result<KeptParameterBindings, LoweringError> {
    let convention = if let TypeKind::Function(function) = &closure.ty.kind {
        without_positions(value_convention_in(lambda_ctx, function), &closure.lent)
    } else {
        vec![false; closure.params.len()]
    };
    let params = (closure.params.iter()).map(|param| (param.name.as_str(), param.typ.span));
    let (owned, _) =
        record_and_bind_value_parameters(lambda_ctx, &convention, params, closure.span)?;
    Ok(owned)
}

/// Which parameters of a body reached through a function value are `out`,
/// `params` behind its environment pointer, which never is. An `out`
/// parameter is the caller's place, handed over as a slot the body writes
/// back on return: every call through the value passes the slot's address,
/// so a body that does not say so would read the address as the value.
pub(crate) fn closure_out_params(params: &[Parameter]) -> Vec<bool> {
    std::iter::once(false)
        .chain(params.iter().map(|param| param.is_out))
        .collect()
}

/// A fresh context for the closure's body, holding its return slot, its
/// environment pointer and its parameters, with nothing lowered yet.
fn closure_context<'a>(
    ctx: &LoweringContext<'a>,
    closure: &ClosureSource,
    ret_ty: &Type,
) -> LoweringContext<'a> {
    let span = closure.span;
    let execution_model = resolve_execution_model(closure.properties);

    // arg_count = 1 (env_ptr) + user params. Captures are loaded from the
    // environment, not passed, so they do not count.
    let mut lambda_body = Body::new(1 + closure.params.len(), span, execution_model);
    lambda_body.signature.out_params = closure_out_params(closure.params);

    // Local 0: return value — allocated directly in body before context creation.
    lambda_body.new_local(LocalDecl::new(ret_ty.clone(), span));

    // NOTE: all param locals (1, 2, ...) are allocated via push_param, NOT new_local,
    // so the LoweringContext sees them as proper parameters.
    let mut lambda_ctx = LoweringContext::new(lambda_body, ctx.type_checker, ctx.is_release);
    lambda_ctx.read_source_like(ctx);
    // Inherit the compilation-wide kernel-name allocator so a kernel lowered
    // inside the lambda body stays deterministic and collision-free.
    lambda_ctx.use_compilation_ids(ctx.compilation_ids.clone());
    // A closure inside an instantiated generic body is part of that
    // instantiation: its types, and the symbols of closures nested in it, are
    // read at the enclosing body's type arguments.
    lambda_ctx.inherit_instantiation(ctx);

    // Local 1: env_ptr (implicit first parameter — pointer to the closure struct payload).
    // We use push_param so it does NOT emit StorageLive.
    let env_ptr = lambda_ctx.push_param(
        "__env_ptr".to_string(),
        Type::new(TypeKind::RawPtr, span),
        span,
    );

    // The environment pointer is the closure itself, so a call through it is a
    // call to this body. A parameter of the same name, bound next, shadows it.
    if let Some(self_name) = closure.self_name {
        lambda_ctx.bind_local_name(self_name.to_string(), env_ptr);
        lambda_ctx
            .self_references
            .insert(env_ptr, closure.ty.clone());
    }

    // Locals 2..N+1: user parameters.
    for param in closure.params {
        let param_ty = ctx.declared_type(&param.typ);
        lambda_ctx.push_param(param.name.clone(), param_ty, param.typ.span);
    }
    lambda_ctx
}

/// Make every enclosing local that is not shadowed by a parameter or by the
/// closure's own name resolvable in the closure body, returning
/// `(name, outer_local, lambda_local)` for each.
///
/// All of them are potential captures; [`keep_referenced_captures`] prunes the ones
/// the body never references.
fn declare_tentative_captures(
    ctx: &LoweringContext,
    lambda_ctx: &mut LoweringContext,
    closure: &ClosureSource,
) -> Vec<(Rc<str>, Local, Local)> {
    let param_names: HashSet<&str> = closure.params.iter().map(|p| p.name.as_str()).collect();

    // Stable ordering: sort by outer_local index so env slot is deterministic.
    let mut outer_vars: Vec<(Rc<str>, Local)> = ctx
        .named_bindings()
        .filter(|(name, _)| {
            !param_names.contains(name.as_ref()) && closure.self_name != Some(name.as_ref())
        })
        .filter_map(|(name, binding)| match binding {
            NameBinding::Local(local) => Some((name.clone(), *local)),
            // Every slot the body names is held in a local before the body
            // is lowered (`hold_named_element_slots`); one it never names is
            // no capture.
            NameBinding::ElementSlot(_) => None,
        })
        .collect();
    outer_vars.sort_by_key(|(_, local)| local.0);

    outer_vars
        .into_iter()
        .map(|(name, outer_local)| {
            let cap_ty = capture_type(ctx, outer_local);
            let lambda_local = lambda_ctx.push_param(name.to_string(), cap_ty, closure.span);
            (name, outer_local, lambda_local)
        })
        .collect()
}

/// The type a capture of `outer_local` holds. A nested function's pointer to
/// its own closure is captured as the closure value it is, not as a raw pointer.
fn capture_type(ctx: &LoweringContext, outer_local: Local) -> Type {
    match ctx.self_references.get(&outer_local) {
        Some(function_ty) => function_ty.clone(),
        None => ctx.body.local_decls[outer_local.0].ty.clone(),
    }
}

/// Keep only the tentative captures whose closure-body local the body
/// references, recording each kept one in `body.captures.env_capture_locals`.
///
/// An unreferenced capture's local stays allocated but is left out of
/// `env_capture_locals` and of the closure aggregate's operands. When the body
/// never writes it either, its storage markers are removed too: the local is
/// never initialized, and a `StorageDead` would have RC insertion release whatever
/// the uninitialized slot holds.
fn keep_referenced_captures(
    body: &mut Body,
    tentative: &[(Rc<str>, Local, Local)],
) -> Vec<CapturedVar> {
    let referenced_locals = collect_referenced_locals(body);
    let written_locals = body.written_locals();
    let mut captures = Vec::new();
    let mut untouched = HashSet::new();
    for (name, outer_local, lambda_local) in tentative {
        if referenced_locals.contains(lambda_local) {
            body.captures.env_capture_locals.push(*lambda_local);
            captures.push(CapturedVar {
                name: name.clone(),
                lambda_local: *lambda_local,
                outer_local: *outer_local,
            });
        } else if !written_locals.contains(lambda_local) {
            untouched.insert(*lambda_local);
        }
    }
    remove_storage_markers(body, &untouched);
    captures
}

fn remove_storage_markers(body: &mut Body, locals: &HashSet<Local>) {
    if locals.is_empty() {
        return;
    }
    for block in &mut body.basic_blocks {
        block.statements.retain(|stmt| {
            if let MirStatementKind::StorageLive(place) | MirStatementKind::StorageDead(place, _) =
                &stmt.kind
            {
                !locals.contains(&place.local)
            } else {
                true
            }
        });
    }
}

/// Records on `body`, the closure's body, the resources it only borrows of
/// `captures`: every resource it captures, when the type checker records the
/// closure lent to a call that does not keep it, nothing else naming them
/// there ([`crate::type_checker::TypeChecker::lends_captures`]).
fn record_lent_captures(
    ctx: &LoweringContext,
    closure: &ClosureSource,
    body: &mut Body,
    captures: &[CapturedVar],
) {
    if !closure
        .expr
        .is_some_and(|expr| ctx.type_checker.lends_captures(expr))
    {
        return;
    }
    for capture in captures {
        let ty = &body.local_decls[capture.lambda_local.0].ty;
        if body.resource_types.holds(&ty.kind) {
            body.captures.lent.insert(capture.lambda_local);
        }
    }
}

/// Allocate the closure struct over `captures` at the creation site and store
/// it in `dest` (a fresh temporary when `None`).
fn emit_closure_aggregate(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
    captures: &[CapturedVar],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // Build capture operands from the outer scope's locals. A self-reference
    // becomes a counted closure value first, released once the aggregate has
    // taken its own reference.
    let watermark = ctx.body.local_decls.len();
    let mut capture_operands: Vec<Operand> = Vec::with_capacity(captures.len());
    for cap in captures {
        let operand = if ctx.self_references.contains_key(&cap.outer_local) {
            lower_self_reference_value(ctx, cap.outer_local, closure.span, None)
        } else {
            captured_value(cap.outer_local)
        };
        capture_operands.push(operand);
    }

    let operand_locals: Vec<Local> = capture_operands
        .iter()
        .filter_map(|op| match op {
            Operand::Copy(place) => Some(place.local),
            Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => None,
        })
        .collect();

    let target =
        dest.unwrap_or_else(|| Place::new(ctx.push_temp(closure.ty.clone(), closure.span)));

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::Aggregate(
                AggregateKind::Closure(closure.symbol.clone(), closure.ty.clone()),
                capture_operands,
            ),
        ),
        span: closure.span,
    });

    for local in operand_locals {
        ctx.emit_temp_drop(local, watermark, closure.span);
    }
    end_taken_captures(ctx, closure, captures);

    Ok(Operand::Copy(target))
}

/// End each binding a kept closure takes over, where the closure is created:
/// the closure now holds its only reference, so its hook runs when the
/// closure is released.
fn end_taken_captures(
    ctx: &mut LoweringContext,
    closure: &ClosureSource,
    captures: &[CapturedVar],
) {
    let Some(expr) = closure.expr else {
        return;
    };
    let taken = ctx.type_checker.captures_taken_in_copy(
        expr,
        |site| ctx.recorded_type(site),
        ctx.self_type.as_ref(),
    );
    for cap in captures {
        if taken.iter().any(|name| **name == *cap.name) {
            super::super::variable::end_consumed_binding(ctx, cap.outer_local, closure.span);
        }
    }
}

/// The value a closure captures from `outer_local`.
///
/// A closure captures by value. A value held as its bytes is copied into the
/// closure's environment as those bytes, so a later write to the binding is
/// never seen by the closure. Every other value is retained by the closure,
/// and a write to one made after the capture copies it first (`unshare`).
fn captured_value(outer_local: Local) -> Operand {
    Operand::Copy(Place::new(outer_local))
}
