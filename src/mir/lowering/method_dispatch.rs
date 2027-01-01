// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Method dispatch lowering — inheritance resolution, virtual/static dispatch.

use crate::ast::expression::Expression;
use crate::ast::types::TUPLE_TYPE_NAME;
use crate::ast::{ExpressionKind, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics::{copy_on_write_of, Intrinsic};
use crate::mir::representation::{written_type_arguments, Representation};
use crate::mir::symbol::Symbol;
use crate::mir::{
    ArgMode, Local, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use crate::type_checker::context::{
    class_ancestry, inherited_trait_requirement, resolve_method_source, trait_lineage,
    GenericDefinition, MethodInfo, MethodSource, TypeDefinition,
};
use crate::type_checker::hand_off_keeps::declaring_class_bindings;
use crate::type_checker::lent_functions::RunTimeLending;
use crate::type_checker::runtime_settled::hands_a_parameter_derived_value;
use crate::type_checker::utils::tuple_class_arguments;
use crate::type_checker::value_class::LayoutScope;
use crate::type_checker::TypeChecker;

use super::class_instantiations::is_registered_instantiation;
use super::context::NameBinding;
use super::dispatch_symbols::{instantiation_substitution, vtable_slot_index};
use super::expression::class_equality;
use super::expression::function_reference::{adapt_lent_closure, try_lower_held_function};
use super::expression::unshare::{lent_parameter_write, TemporaryRoot};
use super::generic_method_calls::{bound_by_position, GenericMethodSite};
use super::kept_parameters::{
    hand_over_kept_arguments, release_after_kept_call, slot_call_convention, KeptCall,
};
use super::out_places::{Restores, TakenArguments};
use super::wrapped_bindings::OwedWraps;
use super::written_receiver::{lower_pending_receiver, Receiver};
use super::{apply_generic_sub, LoweringContext};
use crate::ast::BuiltinCollectionKind;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Positional arguments that are gpu-resident bindings carrying a device handle.
/// Only bare identifier arguments bound to a `Gpu`-residency local qualify — the
/// buffer must reach the callee as the persistent device buffer, not a temp.
fn gpu_resident_call_args(
    ctx: &LoweringContext,
    args: &[Expression],
) -> Vec<(usize, crate::mir::body::DeviceHandleId)> {
    let mut out = Vec::new();
    for (idx, arg) in args.iter().enumerate() {
        let ExpressionKind::Identifier(name, _) = &arg.node else {
            continue;
        };
        let local = match ctx.resolve_name(name) {
            Some(NameBinding::Local(local)) => local,
            // An element slot is an element of a host collection.
            Some(NameBinding::ElementSlot(_)) | None => continue,
        };
        let decl = &ctx.body.local_decls[local.0];
        if matches!(decl.residency, crate::mir::body::BindingResidency::Gpu) {
            if let Some(handle) = decl.device_handle {
                out.push((idx, handle));
            }
        }
    }
    out
}

/// If a direct call passes gpu-resident buffers into a `GpuLaunchSafe` callee,
/// retarget `func_op` to the residency-specialized body, record the
/// specialization on the body for the pipeline to lower, and return the per-arg
/// device handles (positional, sized to `arg_ops`). Otherwise leaves `func_op`
/// untouched and returns an empty vector (an ordinary host call).
///
/// Only a `GpuLaunchSafe` callee is specialized: its buffer touches occur solely
/// inside `forall` (device) context, so the passed buffer is never read on the
/// host — the very property the type checker's residency gate enforces.
///
/// A generic callee is specialized at the instantiation the call `call_expr_id`
/// reaches: the specialization is named by its type arguments and lowered with
/// them, so each instantiation's kernels are compiled at its own types.
pub(crate) fn residency_specialize_call(
    ctx: &mut LoweringContext,
    call_expr_id: usize,
    func: &Expression,
    args: &[Expression],
    func_op: &mut Operand,
    arg_ops: &[Operand],
) -> Result<Vec<Option<crate::mir::body::DeviceHandleId>>, LoweringError> {
    let ExpressionKind::Identifier(func_name, _) = &func.node else {
        return Ok(Vec::new());
    };
    if !matches!(
        ctx.type_checker.callee_residency(func),
        Some(crate::type_checker::FnResidency::GpuLaunchSafe)
    ) {
        return Ok(Vec::new());
    }
    let gpu_args = gpu_resident_call_args(ctx, args);
    if gpu_args.is_empty() {
        return Ok(Vec::new());
    }

    let mut handles = vec![None; arg_ops.len()];
    for &(idx, handle) in &gpu_args {
        if idx < handles.len() {
            handles[idx] = Some(handle);
        }
    }

    if !matches!(func_op, Operand::Function(_)) {
        return Ok(handles);
    }
    let function = ctx.declared_callee(func, func_name)?.clone();
    let type_args = ctx
        .instantiated_call_mapping(call_expr_id)
        .unwrap_or_default();
    let symbol = Symbol::function(
        &function.module,
        &function.name,
        type_args.iter().map(|(_, ty)| ty),
    )
    .with_residency(&gpu_args);
    *func_op = Operand::function(symbol.clone(), func.span);
    ctx.requests.residency_function_calls.push(
        crate::mir::lowering::requests::ResidencyFunctionCall {
            symbol,
            function,
            type_args,
            arg_handles: handles.clone(),
        },
    );
    Ok(handles)
}

/// The class or trait whose body a call to `method_name` on a `class_name`
/// receiver names, in the order [`resolve_method_source`] states, with a clone
/// of its [`MethodInfo`] so the caller can mangle the symbol correctly.
///
/// This is the core of inherited method resolution: if `Dog extends Animal` and
/// only `Animal` defines `speak`, the returned defining class is `"Animal"` and
/// the call is mangled to `Animal_speak`.
///
/// **Concrete caller / abstract definer rule**: when the original `class_name` is a
/// *concrete* class and the method is found in an *abstract* ancestor, the caller's
/// name is returned instead of the ancestor's name.  This ensures static dispatch
/// goes to the per-concrete-class compiled version (e.g. `Array_is_empty`) rather
/// than the abstract-class version (`Collection_is_empty`), which would use virtual
/// dispatch internally and crash for objects that have no vtable pointer (Array, List).
///
/// Also handles:
/// - Trait-typed receivers: walks the trait hierarchy to find the method.
/// - Default trait methods: when no class in the chain gives the method a body,
///   the default a trait the chain implements supplies.
/// - Trait requirements on an abstract receiver: a trait method no class in
///   the chain declares and no trait supplies a default for resolves to the
///   trait's declaration, reached through the receiver's vtable.
pub(crate) fn resolve_inherited_method(
    type_defs: &std::collections::HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> Option<(String, MethodInfo)> {
    if matches!(type_defs.get(class_name), Some(TypeDefinition::Trait(_))) {
        return resolve_in_trait_hierarchy(type_defs, class_name, method_name);
    }

    if let Some(TypeDefinition::Enum(enum_def)) = type_defs.get(class_name) {
        if let Some(method_info) = enum_def.methods.get(method_name) {
            return Some((class_name.to_string(), method_info.clone()));
        }
        return None;
    }

    let caller_is_abstract = is_abstract_class(type_defs, class_name);
    resolve_via_class_chain(type_defs, class_name, method_name, caller_is_abstract).or_else(|| {
        caller_is_abstract
            .then(|| inherited_trait_requirement(type_defs, class_name, method_name))
            .flatten()
            .map(|required| (required.trait_name.to_string(), required.info.clone()))
    })
}

/// The owner a static call names for the body [`resolve_method_source`]
/// resolves `method_name` to on a `class_name` receiver.
///
/// A concrete caller reaching a method an abstract class declares names its
/// own copy; so does one inheriting a trait default. An abstract caller names
/// the declaring class, or the trait that supplies the default, but for a
/// default generated over the fields of the class running it: that is the
/// class's own body ([`TraitDefault::owner`]), and the trait's has no fields
/// to compare or fold.
///
/// [`TraitDefault::owner`]: crate::type_checker::context::TraitDefault::owner
fn resolve_via_class_chain(
    type_defs: &std::collections::HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
    caller_is_abstract: bool,
) -> Option<(String, MethodInfo)> {
    let source = resolve_method_source(type_defs, class_name, method_name)?;
    let owner = match source {
        MethodSource::Declared { class, .. } | MethodSource::AbstractOnly { class, .. } => {
            if is_abstract_class(type_defs, class) && !caller_is_abstract {
                class_name
            } else {
                class
            }
        }
        MethodSource::Default(default) if caller_is_abstract && !default.is_generated => {
            default.trait_name
        }
        MethodSource::Default(_) => class_name,
    };
    Some((owner.to_string(), source.info().clone()))
}

/// Whether `name` registers an abstract class.
fn is_abstract_class(
    type_defs: &std::collections::HashMap<String, TypeDefinition>,
    name: &str,
) -> bool {
    matches!(type_defs.get(name), Some(TypeDefinition::Class(class)) if class.is_abstract)
}

/// The nearest trait in `trait_name`'s hierarchy, in [`trait_lineage`] order,
/// that declares `method_name` — abstract or with a default — with a clone of
/// its signature.
fn resolve_in_trait_hierarchy(
    type_defs: &std::collections::HashMap<String, TypeDefinition>,
    trait_name: &str,
    method_name: &str,
) -> Option<(String, MethodInfo)> {
    trait_lineage(type_defs, trait_name).find_map(|(name, trait_def)| {
        trait_def
            .methods
            .get(method_name)
            .map(|method| (name.to_string(), method.clone()))
    })
}

/// A method call's operands, lowered: the receiver, the arguments and the
/// allocator, and how many arguments were written.
pub(super) struct LoweredMethodCall {
    pub args: Vec<Operand>,
    pub written_count: usize,
    /// What the call leaves to store back into the fields and elements it
    /// takes `out` once it returns.
    pub restores: Restores,
}

/// A method call dispatched through a vtable slot: the slot, its operands
/// lowered, the positions its slot owns, and the local its receiver operand
/// reads.
pub(super) struct VirtualMethodCall<'a> {
    pub slot: usize,
    pub call: LoweredMethodCall,
    /// The positions the slot owns, the receiver at 0, read at the types the
    /// call passes ([`slot_call_convention`]); none for a slot owning none.
    pub handover: KeptCall<'a>,
    pub method_info: &'a MethodInfo,
    /// The type each parameter is passed at.
    pub arg_types: &'a [Type],
    /// The local the receiver operand reads, when it reads one.
    pub receiver_temp: Option<Local>,
}

/// Emit a call through a vtable slot.
///
/// The operands at the positions the slot owns are handed over as a direct
/// call to a function owning them hands them ([`hand_over_kept_arguments`]),
/// whichever body answers: the slot hands at least as much as any body
/// filling it keeps, and a body keeping less is reached through an adapter
/// that releases the rest. Every temporary the call did not take over is
/// released after it.
pub(super) fn emit_virtual_method_call(
    ctx: &mut LoweringContext,
    call: VirtualMethodCall<'_>,
    destination: &Place,
    span: Span,
) -> Result<(), LoweringError> {
    let VirtualMethodCall {
        slot,
        call,
        handover,
        method_info,
        arg_types,
        receiver_temp,
    } = call;
    let LoweredMethodCall {
        args: mut call_args,
        written_count,
        restores,
    } = call;
    let mut arg_modes =
        super::dispatch::build_method_arg_modes(method_info, written_count, call_args.len());
    let handed = hand_over_kept_arguments(ctx, &handover, &mut call_args, &mut arg_modes)?;
    let arg_locals = super::dispatch::operand_locals(call_args.get(1..).unwrap_or_default());
    let slot_call = SlotCall {
        slot,
        args: call_args,
        arg_modes,
        arg_types,
    };
    emit_slot_call_terminator(ctx, slot_call, destination, span);
    restores.store_back(ctx)?;
    if let Some(local) = receiver_temp.filter(|local| !handed.moved.contains(local)) {
        ctx.emit_temp_drop(local, handover.arg_watermark, span);
    }
    release_after_kept_call(ctx, &handover, &arg_locals, &handed, span);
    Ok(())
}

/// A call through a vtable slot, ready to emit: the slot, the operands it
/// passes, the receiver first, how it passes each, and the type each
/// parameter is passed at.
pub(super) struct SlotCall<'a> {
    pub slot: usize,
    pub args: Vec<Operand>,
    pub arg_modes: Vec<ArgMode>,
    pub arg_types: &'a [Type],
}

/// Ends the current block in `call` into `destination` and continues in the
/// block it returns to.
pub(super) fn emit_slot_call_terminator(
    ctx: &mut LoweringContext,
    call: SlotCall<'_>,
    destination: &Place,
    span: Span,
) {
    let param_types = (call.arg_types.iter())
        .map(|ty| names_a_settled_type(ctx, ty).then(|| ty.clone()))
        .collect();
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::VirtualCall {
            vtable_slot: call.slot,
            args: call.args,
            arg_modes: call.arg_modes,
            param_types,
            destination: destination.clone(),
            target: Some(target_bb),
        },
        span,
    ));
    ctx.set_current_block(target_bb);
}

/// The operands a method call passes: its receiver, its arguments and the
/// allocator. The arguments are lowered first and the receiver made the
/// call's own after them, so no argument runs between the receiver's check
/// and the call.
///
/// A field or an element an `out` parameter takes is made the call's own
/// last, after the receiver, right before the call.
fn method_call_args(
    ctx: &mut LoweringContext,
    receiver: Receiver<'_>,
    (user_args, span): (MethodArguments<'_>, Span),
    (method_info, lending): (&MethodInfo, &RunTimeLending),
    arg_types: &[Type],
) -> Result<(Vec<Operand>, Restores), LoweringError> {
    let callee = (method_info, lending);
    let (mut slots, taken) = lower_method_args(ctx, user_args, callee, arg_types)?;
    let receiver = receiver.make_own(ctx)?;
    let restores = taken.make_own(ctx, &mut slots)?;
    let mut call_args = vec![receiver];
    call_args.extend(super::dispatch::operands_in_parameter_order(slots, span)?);
    if let Some(alloc_local) = ctx.allocator_local() {
        call_args.push(Operand::Copy(Place::new(alloc_local)));
    }
    Ok((call_args, restores))
}

/// A statically dispatched method call: the body it names, its operands
/// lowered, the parameters its callee owns, and the local its receiver
/// operand reads.
pub(super) struct StaticMethodCall<'a> {
    pub symbol: Symbol,
    pub call: LoweredMethodCall,
    /// The call's owned positions, the receiver at 0, with the first local
    /// lowering its receiver made; none for a callee owning no parameter.
    pub handover: KeptCall<'a>,
    pub method_info: &'a MethodInfo,
    /// The local the receiver operand reads, when it reads one.
    pub receiver_temp: Option<Local>,
    /// The receiver's type when the callee takes the receiver's place and
    /// restores it ([`TypeChecker::restores_receiver`]).
    pub restored_receiver: Option<Type>,
    /// The type of the result, when the callee returns a borrow of its
    /// receiver ([`lends_result`]).
    pub lent_result: Option<Type>,
}

/// Whether a direct call of `method_name` on a `receiver_ty` receiver hands
/// back a borrow of the receiver ([`TypeChecker::lends_result`]).
pub(crate) fn lends_result(ctx: &LoweringContext, receiver_ty: &Type, method_name: &str) -> bool {
    ctx.type_checker.lends_result(receiver_ty, method_name)
}

/// Emit a statically dispatched method call (a direct function call).
///
/// The operands at the positions the callee owns are handed over as a
/// direct call to a function owning them hands them
/// ([`hand_over_kept_arguments`]): a binding the call consumes, or a
/// temporary only the call releases — a receiver built for the call,
/// `Handle(1).keep()`, included — is moved and ended without a release;
/// anything else, a field or a lent parameter, is copied, and reference
/// counting funds the method's reference with a retain. A callee owning no
/// parameter is lent every operand. Every temporary the call did not take
/// over is released after it.
pub(super) fn emit_static_method_call(
    ctx: &mut LoweringContext,
    call: StaticMethodCall<'_>,
    destination: &Place,
    span: Span,
) -> Result<(), LoweringError> {
    let StaticMethodCall {
        symbol,
        call,
        handover,
        method_info,
        receiver_temp,
        restored_receiver,
        lent_result,
    } = call;
    let LoweredMethodCall {
        args: mut call_args,
        written_count,
        restores,
    } = call;
    let lends_result = lent_result.is_some();
    let lent = lent_result.map(|ty| lent_result_destination(ctx, destination, ty, span));
    let mut arg_modes =
        super::dispatch::build_method_arg_modes(method_info, written_count, call_args.len());
    let handed = hand_over_kept_arguments(ctx, &handover, &mut call_args, &mut arg_modes)?;
    let lent_receiver = match &restored_receiver {
        Some(ty) => Some(lend_restored_receiver(
            ctx,
            ty,
            &mut call_args,
            &mut arg_modes,
            span,
        )?),
        None => None,
    };
    let arg_locals = super::dispatch::operand_locals(call_args.get(1..).unwrap_or_default());
    let func = Operand::function(symbol, span);
    let place = lent
        .as_ref()
        .map_or_else(|| destination.clone(), |lent| lent.landing.clone());
    let flags = crate::mir::CallFlags {
        lends_result,
        ..Default::default()
    };
    let call = (func, call_args, arg_modes, Vec::new());
    super::dispatch::emit_flagged_call_terminator(ctx, call, flags, place, span);
    restores.store_back(ctx)?;
    if let Some(lent) = lent {
        lent.finish(ctx, destination, span);
    }
    if let Some(local) = receiver_temp.filter(|local| !handed.moved.contains(local)) {
        if lends_result {
            // The result borrows the receiver, so a receiver built for the
            // call lives as long as the scope reading the result.
            if ctx.is_released_by_expression(local, handover.arg_watermark) {
                ctx.register_scope_temp(local);
            }
        } else {
            ctx.emit_temp_drop(local, handover.arg_watermark, span);
        }
    }
    if let Some(lent) = lent_receiver {
        lent.finish(ctx, handover.arg_watermark, span);
    }
    release_after_kept_call(ctx, &handover, &arg_locals, &handed, span);
    Ok(())
}

/// Where a call whose callee returns a borrow of its receiver lands its
/// result: a borrowed temporary, which nothing releases.
struct LentResult {
    landing: Place,
}

impl LentResult {
    /// Hands the borrowed result on to `destination`, the place the call was
    /// asked for, as a copy holding a reference of its own; nothing when the
    /// result landed there.
    fn finish(self, ctx: &mut LoweringContext, destination: &Place, span: Span) {
        if self.landing == *destination {
            return;
        }
        let copied = Rvalue::Use(Operand::Copy(self.landing));
        ctx.push_statement(Statement {
            kind: StatementKind::Assign(destination.clone(), copied),
            span,
        });
    }
}

/// The type of `destination`, the whole local a call returning a borrow
/// of its receiver is asked to land in.
fn whole_destination_type(
    ctx: &LoweringContext,
    destination: &Place,
    span: Span,
) -> Result<Type, LoweringError> {
    if !destination.projection.is_empty() {
        return Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::MirValidationFailed,
            "a call returning a borrow of its receiver was asked to land in a projected place",
            span,
        ));
    }
    Ok(ctx.body.local_decls[destination.local.0].ty.clone())
}

/// Where a call returning a borrow of its receiver, a `ty`, lands, for a
/// call asked to land in `destination`: there when it is already a borrowed
/// temporary, else a borrowed temporary of its own, copied into
/// `destination` after.
fn lent_result_destination(
    ctx: &mut LoweringContext,
    destination: &Place,
    ty: Type,
    span: Span,
) -> LentResult {
    if destination.projection.is_empty() && ctx.borrowed_temps.contains(&destination.local) {
        return LentResult {
            landing: destination.clone(),
        };
    }
    let temp = ctx.push_temp(ty, span);
    ctx.mark_borrowed_temp(temp);
    LentResult {
        landing: Place::new(temp),
    }
}

/// A receiver passed as an `out` argument, with what the call leaves to do
/// once it returns ([`lend_restored_receiver`]).
#[must_use]
pub(crate) struct LentReceiver {
    /// The temporary the call was handed instead of the receiver's own place.
    held: Option<Local>,
    /// The place `held` was taken from, restored with what the call left,
    /// and whether it is a field holding a counted value.
    taken_from: Option<(Place, bool)>,
}

impl LentReceiver {
    /// Restores the place the receiver was taken from with the value the call
    /// left in the temporary, or releases a temporary that stood for no place.
    pub(crate) fn finish(self, ctx: &mut LoweringContext, watermark: usize, span: Span) {
        match (self.held, self.taken_from) {
            (Some(held), Some((place, is_counted_field))) => {
                // Device code holds no counts to hand on, and stores every
                // value a call left in a temporary back as a copy of it.
                let left = if ctx.body.is_gpu() {
                    Operand::Copy(Place::new(held))
                } else {
                    Operand::Move(Place::new(held))
                };
                let restored = Rvalue::Use(left);
                let kind = if is_counted_field {
                    StatementKind::Reassign(place, restored)
                } else {
                    StatementKind::Assign(place, restored)
                };
                ctx.push_statement(Statement { kind, span });
            }
            (Some(held), None) => ctx.emit_temp_drop(held, watermark, span),
            (None, Some(_)) | (None, None) => {}
        }
    }
}

/// Whether `place`, holding a `ty`, ends at a field holding a counted value,
/// which a store replaces by releasing the value it held, as an assignment
/// to the field does; an element store releases the element it replaces
/// itself.
fn is_counted_field(ctx: &LoweringContext, place: &Place, ty: &Type) -> bool {
    matches!(
        place.projection.last(),
        Some(PlaceElem::Field(_) | PlaceElem::VariantField { .. })
    ) && ctx.is_counted(&ty.kind)
}

/// Passes a call's receiver, `args[0]`, as an `out` argument: the callee
/// takes the receiver's place for the call and restores it with what it
/// leaves there ([`TypeChecker::restores_receiver`]). Every call of a body restoring its
/// receiver passes it so, whoever emits the call.
///
/// A bare local of the body's own is passed as it is. A field, an element or
/// a tuple position is taken into a temporary holding a reference of its
/// own, handed to the call, and stored back once it returns. A parameter
/// the body only lends, its own receiver included, holds a reference its
/// caller owns, so the call is handed a copy, and so is a receiver naming no
/// place; that copy is released once the call returns.
///
/// Device code takes a bare local into a temporary too, as it does every
/// `out` argument (`out_places.rs`): a device pointer parameter reaches only
/// a whole function variable, and a local that is itself an `out` parameter
/// is a pointer already.
pub(crate) fn lend_restored_receiver(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    args: &mut [Operand],
    arg_modes: &mut Vec<ArgMode>,
    span: Span,
) -> Result<LentReceiver, LoweringError> {
    let invariant =
        |message| LoweringError::internal(DiagnosticCode::MirValidationFailed, message, span);
    if arg_modes.is_empty() {
        arg_modes.resize(args.len(), ArgMode::Borrowed);
    }
    let (Some(receiver), Some(mode)) = (args.first_mut(), arg_modes.first_mut()) else {
        return Err(invariant(
            "a method call restoring its receiver passes no receiver",
        ));
    };
    if mode.hands_over_reference() {
        return Err(invariant(
            "a method call both restores and keeps its receiver",
        ));
    }
    let lent = match receiver {
        Operand::Copy(place) | Operand::Move(place)
            if place.projection.is_empty()
                && !ctx.body.is_gpu()
                && !holds_a_lent_reference(ctx, place.local) =>
        {
            LentReceiver {
                held: None,
                taken_from: None,
            }
        }
        Operand::Copy(place) | Operand::Move(place)
            if !place.projection.is_empty() || !holds_a_lent_reference(ctx, place.local) =>
        {
            let is_counted_field = is_counted_field(ctx, place, receiver_ty);
            LentReceiver {
                taken_from: Some((place.clone(), is_counted_field)),
                held: Some(hold_in_temporary(ctx, receiver, receiver_ty, span)),
            }
        }
        Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => {
            LentReceiver {
                held: Some(hold_in_temporary(ctx, receiver, receiver_ty, span)),
                taken_from: None,
            }
        }
    };
    if let Some(held) = lent.held {
        *receiver = Operand::Copy(Place::new(held));
    }
    *mode = ArgMode::Out;
    Ok(lent)
}

/// Whether `local` is a parameter of the body being lowered holding a
/// reference its caller owns: a lent parameter, or the receiver of a body
/// that does not restore it.
fn holds_a_lent_reference(ctx: &LoweringContext, local: Local) -> bool {
    let signature = &ctx.body.signature;
    let is_lent_receiver =
        signature.receiver == Some(local) && signature.out_params.first() != Some(&true);
    is_lent_receiver || ctx.body.is_lent_param(local)
}

/// A temporary of the call's own holding a copy of `operand`, a `ty`, with a
/// reference of its own when the value is counted.
fn hold_in_temporary(ctx: &mut LoweringContext, operand: &Operand, ty: &Type, span: Span) -> Local {
    let held = ctx.push_temp(ty.clone(), span);
    let copy = match operand {
        Operand::Move(place) => Operand::Copy(place.clone()),
        Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => operand.clone(),
    };
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(Place::new(held), Rvalue::Use(copy)),
        span,
    });
    held
}

/// A call the compiler makes on a value already held in an operand, rather
/// than one written in the source: the receiver's type, the method's name,
/// the operands the call passes, the receiver first, and where the receiver
/// operand was lowered from, when the call may consume it.
pub(crate) struct HeldReceiverCall<'a> {
    pub receiver_ty: &'a Type,
    pub method_name: &'a str,
    pub args: Vec<Operand>,
    pub written_receiver: Option<WrittenReceiver<'a>>,
}

/// Where a held call's receiver operand came from, when the call may take
/// it: the expression it was lowered from, which names the binding the call
/// may consume (`None` for a value the compiler moved into a temporary of its
/// own to give the call), and the first local its lowering made: a temporary
/// at or past it is the call's own, handed over or released once the call
/// returns.
pub(crate) struct WrittenReceiver<'a> {
    pub expr: Option<&'a Expression>,
    pub watermark: usize,
}

/// The body a [`HeldReceiverCall`] reaches: the vtable slot a call on a value
/// of its receiver type goes through, or the one body it names.
enum HeldCallee {
    Slot {
        slot: usize,
        kept: Vec<bool>,
    },
    Static {
        symbol: Symbol,
        kept: Vec<bool>,
        restored_receiver: Option<Type>,
    },
}

impl HeldCallee {
    /// The positions the body owns, in operand order with the receiver
    /// first; empty when it owns none.
    fn kept(&self) -> &[bool] {
        match self {
            HeldCallee::Slot { kept, .. } | HeldCallee::Static { kept, .. } => kept,
        }
    }
}

/// The body a call of `method_name` on a `receiver_ty` value reaches, as a
/// written call on such a value reaches it, with the method's signature.
fn held_receiver_callee(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    method_name: &str,
    span: Span,
) -> Result<(HeldCallee, MethodInfo), LoweringError> {
    let unresolved = || held_receiver_method_missing(receiver_ty, method_name, span);
    let class_name = crate::type_checker::named_class(&receiver_ty.kind).ok_or_else(unresolved)?;
    let (owner, method) =
        super::expression::binary_expr::operator_method_body(ctx, class_name, method_name)
            .or_else(|| {
                resolve_in_trait_hierarchy(
                    ctx.type_checker.type_definitions(),
                    class_name,
                    method_name,
                )
            })
            .ok_or_else(unresolved)?;
    if let Some(SlotCallee { slot, kept, .. }) =
        slot_callee(ctx, receiver_ty, (class_name, method_name), &method)
    {
        return Ok((HeldCallee::Slot { slot, kept }, method));
    }
    let (symbol, _) = operator_method_callee(ctx, receiver_ty, &owner, method_name, &method);
    let kept = operator_call_convention(ctx, receiver_ty, (&owner, method_name), &method);
    let callee = HeldCallee::Static {
        symbol,
        kept,
        restored_receiver: restored_receiver(ctx, &method, receiver_ty, method_name),
    };
    Ok((callee, method))
}

/// The body a [`HeldReceiverCall`] reaches, resolved once for a caller that
/// asks whether it owns the receiver before lowering the receiver.
pub(crate) struct HeldCallTarget {
    callee: HeldCallee,
    method: MethodInfo,
}

impl HeldCallTarget {
    /// The body a call of `method_name` on a `receiver_ty` value reaches, as
    /// a written call on such a value reaches it.
    pub(crate) fn of(
        ctx: &mut LoweringContext,
        receiver_ty: &Type,
        method_name: &str,
        span: Span,
    ) -> Result<Self, LoweringError> {
        let (callee, method) = held_receiver_callee(ctx, receiver_ty, method_name, span)?;
        Ok(HeldCallTarget { callee, method })
    }

    /// Whether the body owns the call's receiver.
    pub(crate) fn owns_receiver(&self) -> bool {
        self.callee.kept().first() == Some(&true)
    }
}

/// [`emit_held_call_to`] the body a written call on a value of the call's
/// receiver type reaches.
pub(crate) fn emit_held_receiver_method_call(
    ctx: &mut LoweringContext,
    call: HeldReceiverCall,
    destination: &Place,
    span: Span,
) -> Result<(), LoweringError> {
    let target = HeldCallTarget::of(ctx, call.receiver_ty, call.method_name, span)?;
    emit_held_call_to(ctx, call, target, destination, span)
}

/// Emit `call` into `destination`, to `target`: through the vtable when the
/// receiver is a trait or a class that has one, so the instance's own body
/// answers, and to the body a written call names otherwise.
///
/// The call follows the convention of the body or slot it reaches, as a
/// written call does: an operand at a position it owns is handed over by
/// `move` when it is the binding `written_receiver` names and the call
/// consumes, or a temporary only the call releases, and as a funded copy
/// otherwise, the caller keeping its own.
pub(crate) fn emit_held_call_to(
    ctx: &mut LoweringContext,
    call: HeldReceiverCall,
    HeldCallTarget { callee, method }: HeldCallTarget,
    destination: &Place,
    span: Span,
) -> Result<(), LoweringError> {
    let HeldReceiverCall {
        receiver_ty,
        method_name,
        mut args,
        written_receiver,
    } = call;
    let arg_types: Vec<Type> = (method.params.iter())
        .map(|(_, declared)| super::read_self_as(declared, receiver_ty))
        .collect();
    let written_count = args.len().saturating_sub(1);
    if let Some(alloc_local) = ctx.allocator_local() {
        args.push(Operand::Copy(Place::new(alloc_local)));
    }
    let arg_watermark =
        (written_receiver.as_ref()).map_or(ctx.body.local_decls.len(), |written| written.watermark);
    let receiver_temp = (written_receiver.as_ref())
        .and_then(|_| super::dispatch::operand_locals(args.get(..1).unwrap_or_default()).pop());
    let lowered = LoweredMethodCall {
        args,
        written_count,
        restores: Restores::none(),
    };
    let handover = KeptCall {
        span,
        receiver: written_receiver.and_then(|written| written.expr),
        kept: callee.kept(),
        args: &[],
        arg_watermark,
        destination: destination.local,
    };
    match &callee {
        HeldCallee::Slot { slot, .. } => {
            let virtual_call = VirtualMethodCall {
                slot: *slot,
                call: lowered,
                handover,
                method_info: &method,
                arg_types: &arg_types,
                receiver_temp,
            };
            emit_virtual_method_call(ctx, virtual_call, destination, span)
        }
        HeldCallee::Static {
            symbol,
            restored_receiver,
            ..
        } => {
            let static_call = StaticMethodCall {
                symbol: symbol.clone(),
                call: lowered,
                handover,
                method_info: &method,
                receiver_temp,
                restored_receiver: restored_receiver.clone(),
                lent_result: match lends_result(ctx, receiver_ty, method_name) {
                    true => Some(whole_destination_type(ctx, destination, span)?),
                    false => None,
                },
            };
            emit_static_method_call(ctx, static_call, destination, span)
        }
    }
}

/// The vtable slot a call goes through, the positions it owns, in operand
/// order with the receiver first, and the type each parameter is passed at.
pub(crate) struct SlotCallee {
    pub slot: usize,
    pub kept: Vec<bool>,
    pub arg_types: Vec<Type>,
}

/// The slot a call of `method_name`, declared as `method`, on a value held
/// at `receiver_ty` of class `class_name` goes through, as a written call on
/// such a value goes through it: `None` when the call names one body, which
/// it does unless a class below the receiver's overrides the method
/// ([`dispatch_slot`]). The positions the slot owns are read at the types
/// the call passes its operands at ([`slot_call_convention`]).
pub(crate) fn slot_callee(
    ctx: &LoweringContext,
    receiver_ty: &Type,
    (class_name, method_name): (&str, &str),
    method: &MethodInfo,
) -> Option<SlotCallee> {
    let (slot, root) = dispatch_slot(ctx, class_name, method_name)?;
    let arg_types: Vec<Type> = (method.params.iter())
        .map(|(_, declared)| super::read_self_as(declared, receiver_ty))
        .collect();
    let operand_types = std::iter::once(receiver_ty).chain(&arg_types);
    let kept = slot_call_convention(ctx, (root, method_name), operand_types);
    Some(SlotCallee {
        slot,
        kept,
        arg_types,
    })
}

/// The vtable slot a call of `method_name` on a `class_name` receiver goes
/// through, with the root of the hierarchy numbering it, or `None` when the
/// call names one body directly ([`vtable_slot_index`]); the convention
/// ([`slot_call_convention`]) is read from the same root.
fn dispatch_slot<'t>(
    ctx: &LoweringContext<'t>,
    class_name: &str,
    method_name: &str,
) -> Option<(usize, &'t str)> {
    let dispatch = &ctx.type_checker.dispatch_table;
    vtable_slot_index(&ctx.vtable_layout(), dispatch, class_name, method_name)
}

/// The internal error raised when the compiler is asked to call a method the
/// receiver's type does not have.
fn held_receiver_method_missing(
    receiver_ty: &Type,
    method_name: &str,
    span: Span,
) -> LoweringError {
    LoweringError::internal(
        crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
        format!("a call of `{method_name}` on `{receiver_ty}` reached lowering, which has no such method"),
        span,
    )
}

/// Resolve the receiver type override for inherited methods in abstract classes.
pub(super) fn resolve_receiver_override(
    ctx: &LoweringContext,
    raw_obj_ty: &Type,
    obj: &Expression,
) -> Option<Type> {
    if let TypeKind::Custom(name, _) = &raw_obj_ty.kind {
        let type_defs = ctx.type_checker.type_definitions();
        let needs_override = matches!(
            type_defs.get(name.as_str()),
            Some(TypeDefinition::Class(cd)) if cd.is_abstract
        ) || matches!(
            ctx.type_checker
                .type_table
                .global_type_definitions
                .get(name.as_str()),
            Some(TypeDefinition::Trait(_))
        );
        if needs_override {
            if let ExpressionKind::Identifier(var_name, _) = &obj.node {
                match ctx.resolve_name(var_name) {
                    Some(NameBinding::Local(local)) => {
                        return Some(ctx.body.local_decls[local.0].ty.clone());
                    }
                    // A slot's recorded type is already its element's.
                    Some(NameBinding::ElementSlot(_)) | None => {}
                }
            }
        }
    }
    None
}

/// The trait a receiver typed as a bounded type parameter is called through.
///
/// A body still written at its open parameter — `x.close()` for
/// `x T` where `T extends Closable` — knows only what the bound promises, so
/// the call dispatches through the trait's vtable exactly as one through a
/// binding of the trait's type would. Of several bounds, the one declaring
/// `method` is called through. A body instantiated at a concrete type has its
/// parameter substituted and never reaches this.
fn bounding_trait(ctx: &LoweringContext, obj_ty: &Type, method: &str) -> Option<Type> {
    let bounds = match &obj_ty.kind {
        TypeKind::Generic(_, bounds) => bounds.clone(),
        TypeKind::Custom(name, None) => enclosing_parameter_bounds(ctx, name)?,
        _ => return None,
    };
    let declaring = ctx.type_checker.bound_declaring(&bounds, method)?;
    let TypeKind::Custom(trait_name, _) = &declaring.ty.kind else {
        return None;
    };
    matches!(
        ctx.type_checker.type_definitions().get(trait_name.as_str()),
        Some(TypeDefinition::Trait(_))
    )
    .then(|| declaring.ty.clone())
}

/// The bounds the enclosing class declares for its type parameter `name`, or
/// `None` when `name` is none of its parameters.
fn enclosing_parameter_bounds(
    ctx: &LoweringContext,
    name: &str,
) -> Option<crate::ast::bounds::Bounds> {
    let self_type = ctx.self_type.as_ref()?;
    let TypeKind::Custom(class_name, _) = &self_type.kind else {
        return None;
    };
    let Some(TypeDefinition::Class(class_def)) =
        ctx.type_checker.type_definitions().get(class_name.as_str())
    else {
        return None;
    };
    class_def
        .generics
        .as_ref()?
        .iter()
        .find(|generic| generic.name == name)
        .map(|generic| generic.bounds.clone())
}

/// Lower a method call on a class or trait object.
///
/// This handles inheritance resolution, virtual vs static dispatch, and specialized
/// collection intrinsics (`push`, `get`, etc.).
pub(super) fn try_lower_method_call(
    ctx: &mut LoweringContext,
    span: &Span,
    call_expr_id: usize,
    obj: &Expression,
    method_expr: &Expression,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let args = MethodArguments {
        written: args,
        lowered: &[],
    };
    lower_method_call_with(ctx, (span, call_expr_id), obj, method_expr, args, dest)
}

/// The arguments of a method call: the expressions written, and the
/// operands of the leading ones lowered before the call began, in written
/// order. The call lowers every argument past those, in order, after its
/// receiver.
#[derive(Clone, Copy)]
pub(crate) struct MethodArguments<'a> {
    pub written: &'a [Expression],
    /// The operands of `written`'s first arguments, already lowered: `lhs in
    /// rhs` evaluates its left side before the collection that receives the
    /// call. A coercion to the parameter's type still applies to each.
    pub lowered: &'a [Operand],
}

/// Lowers a method call on a class or trait object, as
/// [`try_lower_method_call`] does, whose leading arguments may already be
/// lowered.
///
/// A collection intrinsic lowers its arguments itself, so a call carrying a
/// lowered argument is never taken for one.
pub(crate) fn lower_method_call_with(
    ctx: &mut LoweringContext,
    (span, call_expr_id): (&Span, usize),
    obj: &Expression,
    method_expr: &Expression,
    args: MethodArguments<'_>,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some((obj_ty, class_name, method_name)) = resolve_method_receiver(ctx, obj, method_expr)
    else {
        return Ok(None);
    };

    if args.lowered.is_empty() {
        let call = super::dispatch::CollectionIntrinsicCall {
            span,
            call_expr_id,
            obj,
            obj_ty: &obj_ty,
            method_name: &method_name,
            args: args.written,
        };
        if let Some(op) = super::dispatch::try_lower_collection_intrinsic(ctx, call, dest.clone())?
        {
            return Ok(Some(op));
        }
    }

    if let Some(argument) =
        class_equality::runtime_class_equals_argument(ctx, obj, (&obj_ty, &method_name), args)
    {
        let receiver = (obj, argument);
        let verdict =
            class_equality::lower_written_class_equals(ctx, &obj_ty, receiver, *span, dest)?;
        return Ok(Some(verdict));
    }

    let Some((defining_class, method_info)) = resolve_inherited_method(
        ctx.type_checker.type_definitions(),
        &class_name,
        &method_name,
    ) else {
        return Ok(None);
    };

    emit_resolved_method_call(
        ctx,
        ResolvedMethod {
            span,
            call_expr_id,
            obj,
            method_expr,
            obj_ty: &obj_ty,
            class_name: &class_name,
            method_name: &method_name,
            defining_class: &defining_class,
            method_info: &method_info,
            args,
        },
        dest,
    )
}

/// Resolve a method call's receiver type (applying abstract/trait overrides),
/// class name, and method name. Returns owned values to avoid borrowing `ctx`.
fn resolve_method_receiver(
    ctx: &LoweringContext,
    obj: &Expression,
    method_expr: &Expression,
) -> Option<(Type, String, String)> {
    let raw_obj_ty = ctx.recorded_type(obj.id)?;
    let obj_ty = resolve_receiver_override(ctx, &raw_obj_ty, obj).unwrap_or(raw_obj_ty);
    let method_name = match &method_expr.node {
        ExpressionKind::Identifier(name, _) => name.clone(),
        _ => return None,
    };
    let obj_ty = bounding_trait(ctx, &obj_ty, &method_name).unwrap_or(obj_ty);
    let class_name = ctx.type_checker.method_owner(&obj_ty)?;
    Some((obj_ty, class_name, method_name))
}

/// A method call whose receiver type and target method have been resolved.
struct ResolvedMethod<'a> {
    span: &'a Span,
    /// Expression id of the whole call, used to read the concrete type the type
    /// checker inferred for its result.
    call_expr_id: usize,
    obj: &'a Expression,
    /// The expression naming the method.
    method_expr: &'a Expression,
    obj_ty: &'a Type,
    class_name: &'a str,
    method_name: &'a str,
    defining_class: &'a str,
    method_info: &'a MethodInfo,
    args: MethodArguments<'a>,
}

/// Emit a resolved user-method call via virtual (vtable) or static dispatch.
fn emit_resolved_method_call(
    ctx: &mut LoweringContext,
    m: ResolvedMethod,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let mono = match &m.obj.node {
        ExpressionKind::Super => resolve_super_monomorph(ctx, m.method_name, m.method_info),
        _ => resolve_generic_class_monomorph(ctx, m.obj_ty, m.method_name, m.method_info),
    };
    if mono.is_some() {
        ctx.record_class_instantiations(&receiver_class_type(ctx.type_checker, m.obj_ty));
    }
    let return_ty = call_result_type(ctx, &m, mono.as_ref());
    let arg_types = method_argument_types(ctx, &m)?;
    let obj_watermark = ctx.body.local_decls.len();
    let (self_op, obj_temp_local) =
        prepare_method_self(ctx, m.obj, m.obj_ty, (m.class_name, m.method_name), *m.span)?;
    let lent_result = lends_result(ctx, m.obj_ty, m.method_name).then(|| return_ty.clone());
    let (destination, op, projected) =
        lent_call_destination(ctx, (return_ty, dest), &lent_result, *m.span);
    let lowered = emit_method_call(
        ctx,
        &m,
        (mono, lent_result),
        (self_op, obj_temp_local, obj_watermark),
        (&destination, &op, &arg_types),
    )?;
    let Some(projected) = projected else {
        return Ok(lowered);
    };
    let moved = Rvalue::Use(Operand::Move(destination));
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(projected.clone(), moved),
        span: *m.span,
    });
    Ok(Some(Operand::Copy(projected)))
}

/// Where a method call lands its result, for a call asked to land in
/// `dest`, with the operand reading it. A call returning a borrow of its
/// receiver (`lent_result`) and asked for no place lands in a borrowed
/// temporary; one asked for a projected place lands in a temporary of its
/// own, returned third, moved into that place once the call is done.
fn lent_call_destination(
    ctx: &mut LoweringContext,
    (return_ty, dest): (Type, Option<Place>),
    lent_result: &Option<Type>,
    span: Span,
) -> (Place, Operand, Option<Place>) {
    match (lent_result, dest) {
        (None, dest) => {
            let (destination, op) = super::dispatch::call_destination(ctx, return_ty, dest, span);
            (destination, op, None)
        }
        (Some(_), Some(dest)) if dest.projection.is_empty() => {
            (dest.clone(), Operand::Copy(dest), None)
        }
        (Some(_), dest) => {
            let temp = ctx.push_temp(return_ty, span);
            if dest.is_none() {
                ctx.mark_borrowed_temp(temp);
            }
            let place = Place::new(temp);
            (place.clone(), Operand::Copy(place), dest)
        }
    }
}

/// Emit the call `m` resolves to — through its vtable slot when it is
/// dispatched, otherwise to `mono` or the method's shared body — on the
/// receiver `self_op`.
fn emit_method_call(
    ctx: &mut LoweringContext,
    m: &ResolvedMethod,
    (mono, lent_result): (Option<Monomorph>, Option<Type>),
    (self_op, obj_temp_local, obj_watermark): (Receiver<'_>, Option<Local>, usize),
    (destination, op, arg_types): (&Place, &Operand, &[Type]),
) -> Result<Option<Operand>, LoweringError> {
    let user_args = (m.args, *m.span);
    let lending = (ctx.type_checker).parameters_lent_at_run_time(m.class_name, m.method_name);
    let callee = (m.method_info, &lending);
    let (args, restores) = method_call_args(ctx, self_op, user_args, callee, arg_types)?;
    let call = LoweredMethodCall {
        args,
        written_count: m.args.written.len(),
        restores,
    };
    let is_super = matches!(&m.obj.node, ExpressionKind::Super);
    if !is_super {
        if let Some((slot, root)) = dispatch_slot(ctx, m.class_name, m.method_name) {
            let operand_types = std::iter::once(m.obj_ty).chain(arg_types);
            let convention = slot_call_convention(ctx, (root, m.method_name), operand_types);
            let handover = KeptCall {
                span: m.method_expr.span,
                receiver: Some(m.obj),
                kept: &convention,
                args: m.args.written,
                arg_watermark: obj_watermark,
                destination: destination.local,
            };
            let virtual_call = VirtualMethodCall {
                slot,
                call,
                handover: handover.checked_against_method(m.method_info)?,
                method_info: m.method_info,
                arg_types,
                receiver_temp: obj_temp_local,
            };
            emit_virtual_method_call(ctx, virtual_call, destination, *m.span)?;
            return Ok(Some(op.clone()));
        }
    }
    let kept = static_call_convention(ctx, m, mono.as_ref(), arg_types);
    let symbol = if m.method_info.declares_type_parameters() {
        resolved_generic_method_symbol(ctx, m)?
    } else if let Some(mono) = mono {
        mono.symbol
    } else {
        Symbol::method(m.defining_class, &[], m.method_name, &[])
    };
    let handover = KeptCall {
        span: m.method_expr.span,
        receiver: Some(m.obj),
        kept: &kept,
        args: m.args.written,
        arg_watermark: obj_watermark,
        destination: destination.local,
    };
    let restored_receiver = restored_receiver(ctx, m.method_info, m.obj_ty, m.method_name);
    let static_call = StaticMethodCall {
        symbol,
        call,
        handover: handover.checked_against_method(m.method_info)?,
        method_info: m.method_info,
        receiver_temp: obj_temp_local,
        restored_receiver,
        lent_result,
    };
    emit_static_method_call(ctx, static_call, destination, *m.span)?;
    Ok(Some(op.clone()))
}

/// The receiver's type, `receiver_ty`, when a call of the instance method
/// `info` named `name` restores its receiver ([`TypeChecker::restores_receiver`]): what
/// every site emitting a call of a method body reads to pass the receiver
/// ([`lend_restored_receiver`]).
pub(crate) fn restored_receiver(
    ctx: &LoweringContext,
    info: &MethodInfo,
    receiver_ty: &Type,
    name: &str,
) -> Option<Type> {
    (!info.is_static && ctx.type_checker.restores_receiver(receiver_ty, name))
        .then(|| receiver_ty.clone())
}

/// The positions the body a statically dispatched call `m` names owns, read
/// at the types that body is compiled at
/// ([`crate::type_checker::TypeChecker::kept_parameters_of_method_at`]): its
/// receiver at the class `mono` compiles it for, else at the class the call
/// resolved it in named bare, and each parameter at `arg_types`, the types
/// the call passes its arguments at. Its type parameters are those of the
/// class declaring the body, bound as the receiver reaches it
/// ([`declaring_class_bindings`]): a concrete class's copy of a body an
/// abstract base declares is still written in the base's.
fn static_call_convention(
    ctx: &LoweringContext,
    m: &ResolvedMethod,
    mono: Option<&Monomorph>,
    arg_types: &[Type],
) -> Vec<bool> {
    let (owner, self_type) = mono.map_or_else(
        || {
            let bare = TypeKind::Custom(m.defining_class.to_string(), None);
            (m.defining_class, Type::new(bare, *m.span))
        },
        |mono| (mono.owner.as_str(), mono.self_type.clone()),
    );
    let definitions = &ctx.type_checker.type_table.global_type_definitions;
    let mut bindings = declaring_class_bindings(&self_type, m.method_name, definitions);
    bindings.extend(
        ctx.instantiated_call_mapping(m.call_expr_id)
            .unwrap_or_default(),
    );
    let receiver = (!m.method_info.is_static).then_some(self_type);
    let operands: Vec<&Type> = receiver.iter().chain(arg_types).collect();
    (ctx.type_checker).kept_parameters_of_method_at(
        (owner, m.method_name),
        operands.into_iter(),
        &bindings,
    )
}

/// The symbol of the copy of the generic method `m` calls, recorded on the
/// body so the pipeline lowers it.
fn resolved_generic_method_symbol(
    ctx: &mut LoweringContext,
    m: &ResolvedMethod,
) -> Result<Symbol, LoweringError> {
    let receiver = if matches!(m.obj.node, ExpressionKind::Super) {
        super_instantiation(ctx)
    } else {
        receiver_instantiation(ctx, m.obj_ty)
    };
    let site = GenericMethodSite {
        receiver,
        class_name: m.class_name,
        defining_class: m.defining_class,
        method_name: m.method_name,
        parameters: &m.method_info.generics,
        is_static: m.method_info.is_static,
        call_expr_id: m.call_expr_id,
        span: *m.span,
    };
    super::generic_method_calls::generic_method_symbol(ctx, &site)
}

/// The type each parameter of the method `m` calls is passed at: its declared
/// type with `Self` read as the receiver, the owner's parameters at the
/// arguments the receiver reaches it at, and a generic method's own at what
/// the call binds ([`instantiated_parameter_types`]).
fn method_argument_types(
    ctx: &LoweringContext,
    m: &ResolvedMethod,
) -> Result<Vec<Type>, LoweringError> {
    let mut method_subs = Vec::new();
    if m.method_info.declares_type_parameters() {
        if let Some(args) = ctx.instantiated_call_mapping(m.call_expr_id) {
            method_subs = bound_by_position(m.method_name, &m.method_info.generics, args, *m.span)?;
        }
    }
    let callee = (m.obj_ty, m.defining_class, m.method_name);
    Ok(instantiated_parameter_types(
        ctx,
        callee,
        m.method_info,
        method_subs,
    ))
}

/// The type each parameter of `method_name`, which `defining` declares as
/// `method_info`, is passed at on a receiver of type `obj_ty`: its declared
/// type with `Self` read as the receiver, the owner's parameters at the
/// arguments the receiver reaches it at, and the method's own at
/// `method_subs`.
fn instantiated_parameter_types(
    ctx: &LoweringContext,
    (obj_ty, defining, method_name): (&Type, &str, &str),
    method_info: &MethodInfo,
    method_subs: Vec<(String, Type)>,
) -> Vec<Type> {
    let defs = ctx.type_checker.type_definitions();
    let (owner, owner_subs) = receiver_instantiation(ctx, obj_ty)
        .and_then(|(name, resolved)| instantiated_callee(defs, &name, &resolved, method_name))
        .map(|callee| (callee.owner, callee.owner_subs))
        .unwrap_or_else(|| {
            let subs = trait_receiver_substitution(ctx, obj_ty, defining);
            (defining.to_string(), subs)
        });
    // The body's own substitution: a trait default reads the trait's
    // parameters at what the class's clauses pin, not at a class parameter
    // that happens to share a name.
    let mut body_subs =
        instantiation_substitution(ctx.type_checker, &owner, method_name, &owner_subs);
    if !method_subs.is_empty() {
        body_subs.to_mut().extend(method_subs);
    }
    (method_info.params.iter())
        .map(|(_, declared)| {
            let at_receiver = super::read_self_as(declared, obj_ty);
            let instantiated = apply_generic_sub(&at_receiver, &body_subs);
            super::variable::canonical_declared_type(ctx.type_checker, &instantiated)
        })
        .collect()
}

/// The arguments a call through a trait-typed receiver binds the trait's own
/// parameters to, when the trait named `defining` declares the method: a
/// `Sink<int>` receiver reads `put(x T?)` as `put(x int?)`. Empty for any
/// other receiver.
fn trait_receiver_substitution(
    ctx: &LoweringContext,
    receiver: &Type,
    defining: &str,
) -> HashMap<String, Type> {
    let TypeKind::Custom(name, Some(args)) = &receiver.kind else {
        return HashMap::new();
    };
    let Some(TypeDefinition::Trait(trait_def)) = ctx.type_checker.type_definitions().get(name)
    else {
        return HashMap::new();
    };
    if name != defining {
        return HashMap::new();
    }
    trait_def
        .generics
        .iter()
        .flatten()
        .zip(args)
        .filter_map(|(generic, arg)| {
            Some((
                generic.name.clone(),
                crate::mir::instantiation::type_argument(arg)?,
            ))
        })
        .collect()
}

/// Lower a method call's arguments, each brought to the type its parameter is
/// passed at — a plain value handed to an optional parameter is wrapped, as a
/// function call's is. An `out` argument is the caller's own place and is
/// passed as it is, and so is one whose parameter type still names a type
/// parameter nothing here binds.
///
/// A field or an element an `out` parameter takes is lowered up to the call
/// ([`TakenArguments::take`]) and returned beside the slots, its slot left
/// empty, for the caller to make the call's own right before it.
///
/// An argument handed a function-typed parameter whose calls lend some of
/// their arguments (`lending`) owns none of those: a lambda literal and a
/// function named there are built lent them, and so are a local holding a
/// known function there and a lambda every read of whose local is passed
/// to such a parameter ([`try_lower_held_function`]); any other function
/// is wrapped in an adapter that is ([`adapt_lent_closure`]).
fn lower_method_args(
    ctx: &mut LoweringContext,
    args: MethodArguments<'_>,
    (method_info, lending): (&MethodInfo, &RunTimeLending),
    arg_types: &[Type],
) -> Result<MethodArgumentSlots, LoweringError> {
    let names: Vec<&str> = method_info
        .params
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let bound = crate::ast::expression::bind_arguments_to_parameters(args.written, &names);
    let mut slots = Vec::with_capacity(args.written.len());
    let mut taken = TakenArguments::default();
    let mut owed = OwedWraps::default();
    for (written, (position, value)) in bound.into_iter().enumerate() {
        let is_out = method_info.is_param_out(position);
        let pre_lowered = args.lowered.get(written);
        if is_out && pre_lowered.is_some() {
            return Err(pre_lowered_out_argument(position, value.span));
        }
        if taken.take(ctx, (position, is_out), value)? {
            continue;
        }
        let watermark = ctx.body.local_decls.len();
        let lent = lending.get(&position).filter(|_| !ctx.body.is_gpu());
        if let (Some(lent), None) = (lent, pre_lowered) {
            ctx.lent_values.insert(value.id, lent.clone());
        }
        let op = match pre_lowered {
            Some(lowered) => lowered.clone(),
            None => lower_lent_argument(ctx, value, lent)?,
        };
        let is_built_lent = lent.is_some() && ctx.lent_values.remove(&value.id).is_none();
        let op = match lent {
            Some(lent) if !is_built_lent => {
                adapt_lent_closure(ctx, op, lent, (value.id, position, watermark))?
            }
            Some(_) | None => op,
        };
        let target = arg_types.get(position).filter(|target| {
            !method_info.is_param_out(position) && names_a_settled_type(ctx, target)
        });
        let op = match target {
            Some(target) if owed.owe(ctx, (position, &op, value), target, watermark) => op,
            Some(target) => {
                super::dispatch::coerce_arg_to_declared(ctx, op, value, target, watermark)
            }
            None => op,
        };
        super::dispatch::place_at_parameter(&mut slots, position, op);
    }
    owed.settle(ctx, slots.iter_mut().map(Option::as_mut).collect());
    Ok((slots, taken))
}

/// Lower the argument `value`, handed to a parameter whose calls lend the
/// positions `lent`, if any: a local read holding a known function there is
/// passed as that function ([`try_lower_held_function`]).
fn lower_lent_argument(
    ctx: &mut LoweringContext,
    value: &Expression,
    lent: Option<&BTreeSet<usize>>,
) -> Result<Operand, LoweringError> {
    let held = match lent {
        Some(lent) => try_lower_held_function(ctx, value, lent)?,
        None => None,
    };
    match held {
        Some(held) => Ok(held),
        None => super::sequencing::lower_operand(ctx, value),
    }
}

/// The internal error for an argument lowered before the call that binds the
/// `out` parameter at `position`: the call would hand it over as the `out`
/// place without taking it, so the callee would write a copy of no place.
fn pre_lowered_out_argument(position: usize, span: Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirCustomLoweringError,
        format!("an argument lowered before the call binds the `out` parameter at {position}, which the call must take as a place"),
        span,
    )
}

/// A static method call's operands in parameter order, each passed as it is
/// written, and what the call leaves to store back into the fields and
/// elements it takes `out` once it returns. A static method takes a place as
/// an instance method does ([`lower_method_args`]), made the call's own after
/// every other argument; there is no receiver to make its own first.
pub(super) fn static_method_call_args(
    ctx: &mut LoweringContext,
    args: &[Expression],
    (method_info, lending): (&MethodInfo, &RunTimeLending),
    span: Span,
) -> Result<(Vec<Operand>, Restores), LoweringError> {
    let written = MethodArguments {
        written: args,
        lowered: &[],
    };
    let callee = (method_info, lending);
    let (mut slots, taken) = lower_method_args(ctx, written, callee, &[])?;
    let restores = taken.make_own(ctx, &mut slots)?;
    let operands = super::dispatch::operands_in_parameter_order(slots, span)?;
    Ok((operands, restores))
}

/// A method call's written arguments, each at the parameter it binds, and
/// the fields and elements `out` parameters take, still to be made the
/// call's own.
type MethodArgumentSlots = (Vec<Option<Operand>>, TakenArguments);

/// Whether `ty` names a type every part of which is known here: no type
/// parameter left unbound, and no name the program does not declare.
fn names_a_settled_type(ctx: &LoweringContext, ty: &Type) -> bool {
    let definitions = ctx.type_checker.type_definitions();
    !crate::type_checker::instantiation_requirements::spells_a_type(&ty.kind, &|kind| {
        matches!(kind, TypeKind::Generic(..) | TypeKind::Error)
            || matches!(kind, TypeKind::Custom(name, _) if !definitions.contains_key(name))
    })
}

/// The type to give the local that receives a method call's result.
///
/// A generic method declares its result in the class's own parameters — `V?`
/// for `Map<String, Node>.get` — and a local typed that way tells RC insertion
/// nothing about what it holds, so the result is never released. The type
/// checker already inferred the concrete type at this call site; the declared
/// return type is the fallback for a call it did not record.
fn call_result_type(ctx: &LoweringContext, m: &ResolvedMethod, mono: Option<&Monomorph>) -> Type {
    if let Some(inferred) = ctx.type_checker.get_type(m.call_expr_id) {
        let resolved = ctx.resolve_self_in(inferred);
        return apply_generic_sub(&resolved, &ctx.generic_subs);
    }
    mono.map_or_else(
        || m.method_info.return_type.clone(),
        |mono| mono.return_ty.clone(),
    )
}

/// Whether a type argument sorts differently from the signed integer an
/// unmonomorphized generic body falls back to.
///
/// A list the shared body builds carries no element order of its own, so the
/// runtime reads its elements as signed values. That is wrong for an unsigned
/// integer with its top bit set and for every negative float. Most such types
/// already differ in layout; `u64` does not, and only its order asks for a body
/// of its own.
fn orders_differently_from_signed_fallback(kind: &TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::U8
            | TypeKind::U16
            | TypeKind::U32
            | TypeKind::U64
            | TypeKind::U128
            | TypeKind::Float
            | TypeKind::F16
            | TypeKind::F32
            | TypeKind::F64
    )
}

/// Whether a built-in collection's `method_name` has a body the runtime settles,
/// which makes its shared generic body correct at every element type.
///
/// The type checker records the set on the class; the rule is stated once, in
/// [`crate::type_checker::runtime_settled`]. A settled body only hands elements
/// between the caller and the runtime — `push` gives its element to a store
/// that keeps the caller's reference — so lowering it once leaves every
/// reference where the runtime expects it. A method the collection only
/// inherits is never in the set.
pub(crate) fn is_settled_by_the_runtime(
    class_def: &crate::type_checker::context::ClassDefinition,
    method_name: &str,
) -> bool {
    class_def.runtime_settled_methods.contains(method_name)
}

/// Whether a built-in collection instantiated at `resolved` needs a
/// per-instantiation body for `method_name`, rather than the shared generic one.
///
/// The shared body is compiled once, with every type parameter open: each is
/// one uncounted word. An instantiation may share it only when every type the
/// body handles is represented at the instantiation's arguments as it is at
/// that fallback; see [`SharedBody`]. Apart from representation, an argument
/// ordered unlike a signed integer would sort wrongly in any list the body
/// builds.
///
/// Every other class always needs one, so it passes straight through.
fn builtin_collection_needs_its_own_body(
    class_name: &str,
    class_def: &crate::type_checker::context::ClassDefinition,
    method_name: &str,
    resolved: &[Type],
    defs: &HashMap<String, TypeDefinition>,
) -> bool {
    if BuiltinCollectionKind::from_name(class_name).is_none() {
        return true;
    }
    let arguments = ClassArguments::of(class_def, resolved);
    if arguments
        .substitution
        .values()
        .any(|arg| orders_differently_from_signed_fallback(&arg.kind))
    {
        return true;
    }
    let shared = SharedBody {
        fallback: LayoutScope::new(defs, &arguments.parameters),
        program: LayoutScope::new(defs, &arguments.values),
        substitution: &arguments.substitution,
        is_settled: is_settled_by_the_runtime(class_def, method_name),
        definitions: defs,
    };
    let signature =
        crate::type_checker::context::resolve_method_source(defs, class_name, method_name)
            .map(|source| source.info());
    shared.represents_an_argument_differently()
        || signature.is_some_and(|method| shared.represents_signature_differently(method))
}

/// A class's type parameters at the arguments it is instantiated with.
struct ClassArguments {
    /// Each type parameter's argument, by the parameter's name.
    substitution: HashMap<String, Type>,
    /// Every parameter's name: what the shared body leaves open.
    parameters: HashSet<String>,
    /// The value parameters' names. A value generic occupies a parameter slot
    /// but describes no storage — an `Array`'s size changes neither the width
    /// of a type-parameter position nor what anyone releases — so it stays as
    /// written on both sides of the comparison.
    values: HashSet<String>,
}

impl ClassArguments {
    fn of(class_def: &crate::type_checker::context::ClassDefinition, resolved: &[Type]) -> Self {
        let mut arguments = Self {
            substitution: HashMap::new(),
            parameters: HashSet::new(),
            values: HashSet::new(),
        };
        for (generic, arg) in class_def.generics.iter().flatten().zip(resolved) {
            arguments.parameters.insert(generic.name.clone());
            if crate::type_checker::generics::extract_value_generic(arg).is_some() {
                arguments.values.insert(generic.name.clone());
            } else {
                arguments
                    .substitution
                    .insert(generic.name.clone(), arg.clone());
            }
        }
        arguments
    }
}

/// A built-in collection's shared body, set beside one instantiation of it.
///
/// Each type the body handles is compared at the top level: with the class's
/// parameters open, as the shared body reads it, and at the instantiation's
/// arguments, as the caller does. A type written inside another — the element
/// of a `List<T>` the body returns — is compared on its own, so a parameter's
/// argument is only ever compared with the word the body reads it as, never
/// with the types written inside the argument. A body the runtime settles
/// only hands values between the caller and the runtime, so reference
/// counting is left out of the comparison for it.
///
/// A class or trait value is a pointer on both sides, but a caller reaches
/// more through it: the values its own methods hand out. See
/// [`hands_out_parameter_derived_values`].
struct SharedBody<'a> {
    fallback: LayoutScope<'a>,
    program: LayoutScope<'a>,
    substitution: &'a HashMap<String, Type>,
    is_settled: bool,
    definitions: &'a HashMap<String, TypeDefinition>,
}

impl SharedBody<'_> {
    /// Whether some parameter's argument is represented unlike the parameter,
    /// bare, optional or doubly optional: what a shared body may hold,
    /// whatever its signature spells. A body the runtime settles holds no
    /// value built from a parameter (see
    /// [`crate::type_checker::runtime_settled`]), so only the bare parameter
    /// is compared for it.
    fn represents_an_argument_differently(&self) -> bool {
        let probes = if self.is_settled { 1 } else { 3 };
        self.substitution.iter().any(|(name, arg)| {
            let mut open = Type::new(TypeKind::Custom(name.clone(), None), Span::default());
            let mut bound = arg.clone();
            for _ in 0..probes {
                if self.differ(&open.kind, &bound.kind) {
                    return true;
                }
                open = optional_of(open);
                bound = optional_of(bound);
            }
            false
        })
    }

    /// Whether a type `method`'s signature names, or a type written inside
    /// one, is represented differently at the instantiation.
    fn represents_signature_differently(&self, method: &MethodInfo) -> bool {
        method
            .params
            .iter()
            .map(|(_, ty)| ty)
            .chain(std::iter::once(&method.return_type))
            .any(|ty| self.represents_type_differently(ty))
    }

    /// Whether `open`, or a type written inside it, is represented
    /// differently with the parameters bound, or hands a caller, through its
    /// own methods, a value that is. A type that names no parameter reads
    /// alike on both sides and is not compared.
    fn represents_type_differently(&self, open: &Type) -> bool {
        self.mentions_parameter(&open.kind)
            && (self.differ(&open.kind, &apply_generic_sub(open, self.substitution).kind)
                || hands_out_parameter_derived_values(
                    &open.kind,
                    self.definitions,
                    &mut HashSet::new(),
                )
                || written_type_arguments(&open.kind)
                    .any(|part| self.represents_type_differently(part)))
    }

    /// Whether `kind` names a parameter the instantiation binds.
    fn mentions_parameter(&self, kind: &TypeKind) -> bool {
        crate::type_checker::generics::generic_parameter_name(kind)
            .is_some_and(|name| self.substitution.contains_key(name))
            || written_type_arguments(kind).any(|part| self.mentions_parameter(&part.kind))
    }

    /// Whether `open`, read with the parameters open, and `bound`, read at the
    /// instantiation, are represented differently.
    fn differ(&self, open: &TypeKind, bound: &TypeKind) -> bool {
        let shared = Representation::of(open, self.fallback);
        let own = Representation::of(bound, self.program);
        if self.is_settled {
            shared.without_counting() != own.without_counting()
        } else {
            shared != own
        }
    }
}

/// Whether a value of the class or trait type `kind` hands a caller, through
/// one of its own methods, a value built from its type parameters — or a
/// further such class or trait value, built at them.
///
/// A body shared by every instantiation builds such a value with the
/// parameters open, and the methods it then answers with hold a value built
/// from them as they are held open, while a caller knowing the arguments holds
/// it as they make it (see [`hands_a_parameter_derived_value`]). A built-in
/// collection hands out nothing this way: each call to one of its methods is
/// judged by [`builtin_collection_needs_its_own_body`] at that call.
/// `visited` holds the types already asked, so a method naming its own type
/// ends the walk.
fn hands_out_parameter_derived_values(
    kind: &TypeKind,
    definitions: &HashMap<String, TypeDefinition>,
    visited: &mut HashSet<String>,
) -> bool {
    let TypeKind::Custom(name, Some(_)) = kind else {
        return false;
    };
    if BuiltinCollectionKind::from_name(name).is_some() || !visited.insert(name.clone()) {
        return false;
    }
    for (method, generics) in methods_of_type(name, definitions) {
        if hands_a_parameter_derived_value(method, generics, definitions) {
            return true;
        }
        let built_at_parameters = method
            .params
            .iter()
            .map(|(_, ty)| ty)
            .chain(std::iter::once(&method.return_type))
            .filter(|ty| mentions_any_parameter(&ty.kind, generics));
        for ty in built_at_parameters {
            if hands_out_parameter_derived_values(&ty.kind, definitions, visited) {
                return true;
            }
        }
    }
    false
}

/// Every method a value of the class or trait `name` answers, each with the
/// type parameters of the class or trait declaring it: a class's own and its
/// ancestors', and the methods of every trait they implement; a trait's own
/// and those of the traits it extends. Any other type answers none.
fn methods_of_type<'d>(
    name: &str,
    definitions: &'d HashMap<String, TypeDefinition>,
) -> Vec<(&'d MethodInfo, Option<&'d Vec<GenericDefinition>>)> {
    let trait_methods = |trait_name: &str| {
        trait_lineage(definitions, trait_name)
            .flat_map(|(_, trait_def)| {
                trait_def
                    .methods
                    .values()
                    .map(|method| (method, trait_def.generics.as_ref()))
            })
            .collect::<Vec<_>>()
    };
    match definitions.get(name) {
        Some(TypeDefinition::Class(_)) => class_ancestry(name, definitions)
            .flat_map(|(_, class)| {
                let own = class
                    .methods
                    .values()
                    .map(|method| (method, class.generics.as_ref()));
                own.chain(class.traits.iter().flat_map(|t| trait_methods(t)))
                    .collect::<Vec<_>>()
            })
            .collect(),
        Some(TypeDefinition::Trait(_)) => trait_methods(name),
        Some(
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => Vec::new(),
    }
}

/// Whether `kind` names one of `generics`, or is written with a type that does.
fn mentions_any_parameter(kind: &TypeKind, generics: Option<&Vec<GenericDefinition>>) -> bool {
    crate::type_checker::generics::generic_parameter_name(kind)
        .is_some_and(|name| generics.is_some_and(|gens| gens.iter().any(|g| g.name == name)))
        || written_type_arguments(kind).any(|part| mentions_any_parameter(&part.kind, generics))
}

/// The optional of `ty`.
fn optional_of(ty: Type) -> Type {
    Type::new(TypeKind::Option(Box::new(ty)), Span::default())
}

/// The symbol an operator calls for `owner`'s `method_name` on a receiver of
/// `receiver_ty`, and the type that call returns.
///
/// An operator reaches the same body a written call to the method does. For an
/// instantiation of a generic class that is the body compiled for it: the
/// shared one reads every type-parameter value as an unmanaged word, so its
/// `self.value == other.value` over two `String`s compares their addresses.
/// A method the class inherits from another class is named by that class, at
/// the type arguments the `extends` chain maps the receiver's onto — so the
/// operator, a written call and a container's element thunk all reach one body.
///
/// The symbol names the static type's own body. A call on a value held at a
/// class a class below may override asks [`slot_callee`] first, as a written
/// call does, and names this body only when no slot answers; a caller that
/// skips the question says why no slot can exist where it calls.
pub(crate) fn operator_method_callee(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    owner: &str,
    method_name: &str,
    method: &MethodInfo,
) -> (Symbol, Type) {
    match resolve_generic_class_monomorph(ctx, receiver_ty, method_name, method) {
        Some(callee) => {
            ctx.record_class_instantiations(receiver_ty);
            (callee.symbol, callee.return_ty)
        }
        None => (
            Symbol::method(owner, &[], method_name, &[]),
            method.return_type.clone(),
        ),
    }
}

/// The positions the body a call the compiler makes of `method_name` on a
/// `receiver_ty` value names ([`operator_method_callee`]) owns, read at the
/// types that body is compiled at, as a written call to it reads them
/// ([`static_call_convention`]): its receiver at the class the copy is
/// compiled for, else at `owner` named bare, each parameter at the type the
/// receiver passes it at, and its type parameters bound as that call binds
/// them. Empty when the body owns none.
pub(crate) fn operator_call_convention(
    ctx: &LoweringContext,
    receiver_ty: &Type,
    (owner, method_name): (&str, &str),
    method: &MethodInfo,
) -> Vec<bool> {
    let mono = resolve_generic_class_monomorph(ctx, receiver_ty, method_name, method);
    let (owner, self_type) = mono.map_or_else(
        || {
            let bare = TypeKind::Custom(owner.to_string(), None);
            (owner.to_string(), Type::new(bare, receiver_ty.span))
        },
        |mono| (mono.owner, mono.self_type),
    );
    let definitions = &ctx.type_checker.type_table.global_type_definitions;
    let bindings = declaring_class_bindings(&self_type, method_name, definitions);
    let receiver = (!method.is_static).then_some(self_type);
    let callee = (receiver_ty, owner.as_str(), method_name);
    let arg_types = instantiated_parameter_types(ctx, callee, method, Vec::new());
    let operands: Vec<&Type> = receiver.iter().chain(&arg_types).collect();
    (ctx.type_checker).kept_parameters_of_method_at(
        (&owner, method_name),
        operands.into_iter(),
        &bindings,
    )
}

/// Resolve a generic-class method call to its per-instantiation monomorphized
/// symbol and concrete return type, or `None` when the plain generic body applies.
///
/// The symbol names the class that declares the method, at the type arguments
/// that class is instantiated at — which the `extends` chain maps from the
/// receiver's own. A receiver's instantiation is what gets registered, and the
/// pipeline derives its ancestors' from it, so the named body is lowered.
fn resolve_generic_class_monomorph(
    ctx: &LoweringContext,
    obj_ty: &Type,
    method_name: &str,
    method_info: &MethodInfo,
) -> Option<Monomorph> {
    let (name, resolved) = receiver_instantiation(ctx, obj_ty)?;
    monomorph_for_instantiation(ctx, &name, &resolved, method_name, method_info)
}

/// The per-instantiation body a call to one method on an instance of a class
/// at concrete type arguments reaches.
pub(crate) struct InstantiatedCallee {
    /// The class compiling the body: the receiver's, or the ancestor it
    /// inherits the method from.
    pub(crate) owner: String,
    /// The owner's type arguments, in declaration order.
    pub(crate) owner_args: Vec<Type>,
    /// The owner's parameters at the arguments the receiver reaches it at.
    pub(crate) owner_subs: HashMap<String, Type>,
    /// The body's symbol, linked as `miri.{owner}${args}.{method}`.
    pub(crate) symbol: Symbol,
}

/// The per-instantiation body `method_name` resolves to on `name` instantiated
/// at `resolved` — the one a static call and a vtable slot both name — or
/// `None` when the shared generic body applies: the method belongs to a class
/// declaring no parameters, the owner's arguments have no monomorphized
/// spelling, or a built-in collection's shared body serves. An inherited
/// method's body belongs to the ancestor declaring it, at its own arguments.
pub(crate) fn instantiated_callee(
    defs: &HashMap<String, TypeDefinition>,
    name: &str,
    resolved: &[Type],
    method_name: &str,
) -> Option<InstantiatedCallee> {
    if let Some(TypeDefinition::Enum(enum_def)) = defs.get(name) {
        return instantiated_enum_callee(defs, name, enum_def, resolved, method_name);
    }
    let Some(TypeDefinition::Class(class_def)) = defs.get(name) else {
        return None;
    };
    // The arguments are the call's resolved ones, read against the program's
    // table: no body's open parameters are known where a callee is named.
    if !builtin_collection_needs_its_own_body(name, class_def, method_name, resolved, defs) {
        return None;
    }
    let (owner, owner_args) =
        crate::mir::lowering::inherited_instantiation::declaring_class_instantiation(
            defs,
            name,
            resolved,
            method_name,
        )?;
    let Some(TypeDefinition::Class(owner_def)) = defs.get(owner.as_str()) else {
        return None;
    };
    let owner_gens = owner_def.generics.as_ref()?;
    if !super::is_monomorphized_instantiation(&owner_args, owner_gens.len(), defs) {
        return None;
    }
    let symbol = Symbol::method(&owner, &owner_args, method_name, &[]);
    let owner_subs = owner_substitution(defs, &owner, &owner_args);
    Some(InstantiatedCallee {
        owner,
        owner_args,
        owner_subs,
        symbol,
    })
}

/// The per-instantiation body of `method_name` on the generic enum `name` at
/// `resolved`, or `None` when the enum declares no parameters or `resolved`
/// has no monomorphized spelling.
///
/// An enum has no ancestors, so the body is its own method compiled at its
/// own arguments: a shared body reads a managed `T` as an unmanaged word and a
/// narrow scalar at the wrong width.
fn instantiated_enum_callee(
    defs: &HashMap<String, TypeDefinition>,
    name: &str,
    enum_def: &crate::type_checker::context::EnumDefinition,
    resolved: &[Type],
    method_name: &str,
) -> Option<InstantiatedCallee> {
    let gens = enum_def.generics.as_ref()?;
    if !super::is_monomorphized_instantiation(resolved, gens.len(), defs) {
        return None;
    }
    Some(InstantiatedCallee {
        owner: name.to_string(),
        owner_args: resolved.to_vec(),
        owner_subs: owner_substitution(defs, name, resolved),
        symbol: Symbol::method(name, resolved, method_name, &[]),
    })
}

/// Each type parameter the class or enum `owner` declares, at the argument
/// `owner_args` holds in its position: what a body compiled under `owner` at
/// those arguments reads its parameters as.
pub(crate) fn owner_substitution(
    defs: &HashMap<String, TypeDefinition>,
    owner: &str,
    owner_args: &[Type],
) -> HashMap<String, Type> {
    defs.get(owner)
        .and_then(TypeDefinition::generics)
        .into_iter()
        .flatten()
        .zip(owner_args)
        .map(|(generic, arg)| (generic.name.clone(), arg.clone()))
        .collect()
}

/// Resolve a `super.method(...)` call inside a generic class to the body
/// compiled for the base class's own instantiation.
///
/// `super` is typed as the bare base-class name, carrying none of the type
/// arguments the `extends` clause gives it, so the receiver type alone would
/// name the shared body — which reads a managed type argument as an unmanaged
/// word and so stores a field without taking a reference to it. The enclosing
/// class's instantiation is what supplies them.
fn resolve_super_monomorph(
    ctx: &LoweringContext,
    method_name: &str,
    method_info: &MethodInfo,
) -> Option<Monomorph> {
    let (base, base_args) = super_instantiation(ctx)?;
    monomorph_for_instantiation(ctx, &base, &base_args, method_name, method_info)
}

/// The base class `super` names inside the body being lowered, at the type
/// arguments the enclosing class's `extends` clause gives it.
fn super_instantiation(ctx: &LoweringContext) -> Option<(String, Vec<Type>)> {
    let self_type = ctx.self_type.as_ref()?;
    let (class_name, class_args) = receiver_instantiation(ctx, self_type)?;
    crate::mir::lowering::inherited_instantiation::base_class_instantiation(
        ctx.type_checker.type_definitions(),
        &class_name,
        &class_args,
    )
}

/// The class and concrete type arguments a receiver's type names, or `None`
/// when it names no monomorphizable instantiation of a generic class.
///
/// A class that declares no parameters is reached at no arguments and still
/// names an instantiation: the class it extends may pin the parent's
/// parameters (`class Child extends Base<String>`), and every body the child
/// inherits belongs to that instantiation of the parent.
fn receiver_instantiation(ctx: &LoweringContext, obj_ty: &Type) -> Option<(String, Vec<Type>)> {
    let obj_ty = receiver_class_type(ctx.type_checker, obj_ty);
    let defs = &ctx.type_checker.type_definitions();
    let TypeKind::Custom(name, arg_exprs) = &obj_ty.kind else {
        return None;
    };
    let definition = defs.get(name.as_str())?;
    if !matches!(
        definition,
        TypeDefinition::Class(_) | TypeDefinition::Enum(_)
    ) {
        return None;
    }
    let Some(gens) = definition.generics() else {
        return Some((name.clone(), Vec::new()));
    };
    let resolved = super::monomorphized_arguments(arg_exprs.as_ref()?, gens.len(), defs)?;
    Some((name.clone(), resolved))
}

/// The class type a method call on `obj_ty` is dispatched at.
///
/// A tuple keeps its per-element type, while the type checker gives a tuple
/// whose elements share one type the methods of the tuple class at that type
/// and its length. An optional is the enum marked `@optional` at its payload.
/// Every other receiver is its own class type.
fn receiver_class_type<'t>(type_checker: &TypeChecker, obj_ty: &'t Type) -> Cow<'t, Type> {
    if let TypeKind::Option(payload) = &obj_ty.kind {
        let Some(optional) = type_checker.optional_enum() else {
            return Cow::Borrowed(obj_ty);
        };
        let args = vec![crate::ast::type_arguments::type_argument(
            (**payload).clone(),
        )];
        return Cow::Owned(Type::new(
            TypeKind::Custom(optional.name.clone(), Some(args)),
            obj_ty.span,
        ));
    }
    let TypeKind::Tuple(elements) = &obj_ty.kind else {
        return Cow::Borrowed(obj_ty);
    };
    let args = elements
        .first()
        .map(|first| tuple_class_arguments(first.clone(), elements.len()).to_vec());
    Cow::Owned(Type::new(
        TypeKind::Custom(TUPLE_TYPE_NAME.to_string(), args),
        obj_ty.span,
    ))
}

/// The per-instantiation body a statically dispatched call names: its symbol,
/// the type its call returns, and the class it is compiled for, at the
/// arguments its `self` is typed at.
struct Monomorph {
    symbol: Symbol,
    return_ty: Type,
    owner: String,
    self_type: Type,
}

/// Resolve the monomorphized symbol and return type for `method_name` called on
/// `name` instantiated at `resolved`.
fn monomorph_for_instantiation(
    ctx: &LoweringContext,
    name: &str,
    resolved: &[Type],
    method_name: &str,
    method_info: &MethodInfo,
) -> Option<Monomorph> {
    // An instantiated body reaches instantiations the registry was never told
    // about; the caller records the receiver's so the pipeline registers it.
    // A receiver that declares no parameters carries no instantiation to
    // register — its own bodies are lowered once, unconditionally — so only a
    // generic receiver has to be found in the registry.
    let is_recorded =
        resolved.is_empty() || is_registered_instantiation(ctx.type_checker, name, resolved);
    if !is_recorded && ctx.generic_subs.is_empty() {
        return None;
    }
    let callee = instantiated_callee(
        ctx.type_checker.type_definitions(),
        name,
        resolved,
        method_name,
    )?;
    let subs = instantiation_substitution(
        ctx.type_checker,
        &callee.owner,
        method_name,
        &callee.owner_subs,
    );
    let return_ty = apply_generic_sub(&method_info.return_type, &subs);
    let self_type = super::monomorphized_self_type(
        &callee.owner,
        ctx.type_checker,
        &callee.owner_subs,
        method_info.return_type.span,
    );
    Some(Monomorph {
        symbol: callee.symbol,
        return_ty,
        owner: callee.owner,
        self_type,
    })
}

/// The copy-on-write entry point a call of `method_name` of `class_name` on a
/// receiver of type `obj_ty` goes through first, when the call writes a
/// built-in collection receiver; `None` when it writes none.
///
/// Note: Method dispatch through a trait or generic type parameter relies on the static
/// receiver type (which is not recognized as a built-in collection), so copy-on-write
/// is not dispatched at the caller site for trait-bound calls.
fn call_writes_receiver(
    ctx: &LoweringContext,
    obj_ty: &Type,
    class_name: &str,
    method_name: &str,
) -> Option<&'static Intrinsic> {
    let writes_receiver =
        (ctx.type_checker.receiver_writes).writes_receiver(class_name, method_name);
    obj_ty
        .kind
        .as_builtin_collection()
        .filter(|_| writes_receiver)
        .map(copy_on_write_of)
}

/// Lower the receiver, apply a CoW check when the call writes a collection
/// receiver, and return the self operand plus the receiver temp local (for
/// RC insertion drops).
///
/// Whether `method_name` of `class_name` writes its receiver is read off the
/// method's body by the type checker ([`ReceiverWrites`]), so no method is
/// named here.
///
/// [`ReceiverWrites`]: crate::type_checker::body_writes::ReceiverWrites
fn prepare_method_self<'e>(
    ctx: &mut LoweringContext,
    obj: &'e Expression,
    obj_ty: &Type,
    (class_name, method_name): (&str, &str),
    span: Span,
) -> Result<(Receiver<'e>, Option<Local>), LoweringError> {
    let cow = call_writes_receiver(ctx, obj_ty, class_name, method_name);
    if cow.is_some() || ctx.type_checker.restores_receiver(obj_ty, method_name) {
        let cow = cow.map(|cow| (obj_ty, cow));
        let (pending, temporary) = lower_pending_receiver(ctx, obj, cow, span)?;
        let temporary = temporary.map(|temporary| temporary.local());
        return Ok((Receiver::Pending(pending), temporary));
    }
    let self_op = lower_method_receiver(ctx, obj)?;
    let obj_temp_local = if let Operand::Copy(ref p) = self_op {
        Some(p.local)
    } else {
        None
    };
    Ok((Receiver::Ready(self_op), obj_temp_local))
}

/// Lower a method receiver, resolving `super` to the `self` binding, which a
/// call keeping its receiver consumes as it consumes `self`.
fn lower_method_receiver(
    ctx: &mut LoweringContext,
    obj: &Expression,
) -> Result<Operand, LoweringError> {
    if matches!(&obj.node, ExpressionKind::Super) {
        if let Some(self_local) = ctx.receiver_local() {
            if super::variable::is_consumed_here(ctx, obj) {
                let read = super::variable::ConsumedRead::Pending(self_local);
                ctx.consumed_reads.insert(obj.id, read);
            }
            return Ok(Operand::Copy(Place::new(self_local)));
        }
    }
    super::sequencing::lower_operand(ctx, obj)
}

/// Lowers the receiver `obj` of a write ([`lower_pending_receiver`]), hands it
/// to `write` — which lowers the write's other operands, makes the receiver
/// its own and emits the write — then releases the temp the receiver's path
/// started at, so a write into a value no binding holds neither leaks that
/// value nor releases it twice.
pub(super) fn with_mutated_receiver<R>(
    ctx: &mut LoweringContext,
    obj: &Expression,
    cow: Option<(&Type, &'static crate::mir::compiler_intrinsics::Intrinsic)>,
    span: Span,
    write: impl FnOnce(&mut LoweringContext, Receiver<'_>) -> Result<R, LoweringError>,
) -> Result<R, LoweringError> {
    let (pending, temporary) = lower_pending_receiver(ctx, obj, cow, span)?;
    let written = write(ctx, Receiver::Pending(pending))?;
    TemporaryRoot::release(temporary, ctx, span);
    Ok(written)
}

/// The local a write through `obj_op` checks for sharing first: a whole host
/// local, not a GPU-resident binding — reference counts exist on the host
/// only, and such a binding's host copy is detached by residency. The place
/// the operand reads decides, never whether it is spelled as a copy or a
/// move: either reads the binding the write lands in.
///
/// A parameter whose value its caller still holds is never checked: its
/// count holds only the caller's references, and the write would land in the
/// caller's value. A body writing one binds a copy of it on entry, so reaching
/// one is a write that entry missed, reported as an internal error.
fn cow_checked_local(
    ctx: &LoweringContext,
    obj_op: &Operand,
    span: Span,
) -> Result<Option<Local>, LoweringError> {
    let Some(local) = obj_op.bare_local() else {
        return Ok(None);
    };
    let decl = &ctx.body.local_decls[local.0];
    if ctx.body.is_gpu() || decl.device_handle.is_some() {
        return Ok(None);
    }
    if ctx.body.is_lent_param(local) {
        let name = decl.name.as_deref().unwrap_or("?");
        return Err(lent_parameter_write(name, span));
    }
    Ok(Some(local))
}

/// Emit a Copy-on-Write check before a mutation operation on a collection local.
///
/// If the receiver is a whole local ([`cow_checked_local`]), however it is read, emits a call to
/// `cow` that returns either the same pointer (RC ≤ 1 → no copy) or a fresh exclusive
/// clone (RC > 1 → clone + decrement old RC). The result is stored back into the receiver local
/// so the subsequent mutation operates on an exclusively-owned collection.
///
/// The check is a transfer lowering re-binds in the same sequence: `cow` takes the receiver's
/// reference over (`move`, passed owned as its declaration states), and the write-back `Assign`
/// (not `Reassign`, so the old value is not released) moves the result back into the receiver,
/// so `cow_result` gets no `StorageDead`.
/// The write that follows reads the receiver by `Copy`: the call lends it, and the receiver keeps
/// its own release.
///
/// The body's own receiver is checked instead of copied ([`emit_receiver_unique_check`]).
pub(super) fn emit_cow_check(
    ctx: &mut LoweringContext,
    obj_op: Operand,
    obj_ty: &Type,
    cow: &Intrinsic,
    span: Span,
) -> Result<Operand, LoweringError> {
    let Some(self_local) = cow_checked_local(ctx, &obj_op, span)? else {
        return Ok(obj_op);
    };
    if ctx.body.signature.receiver == Some(self_local) {
        emit_receiver_unique_check(ctx, self_local, span);
        return Ok(obj_op);
    }
    let cow_result = ctx.push_temp(obj_ty.clone(), span);
    let cow_fn = Operand::runtime(cow.callee(), span);
    let receiver = vec![Operand::Move(Place::new(self_local))];
    let destination = Place::new(cow_result);
    super::dispatch::emit_call_terminator(
        ctx,
        cow_fn,
        receiver,
        Vec::new(),
        Vec::new(),
        destination,
        span,
    );
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            Place::new(self_local),
            Rvalue::Use(Operand::Move(Place::new(cow_result))),
        ),
        span,
    });
    Ok(Operand::Copy(Place::new(self_local)))
}

/// Checks that the body's own receiver, about to be written, is held by this
/// call alone, and stops the program when it is not.
///
/// A caller makes a collection the method's own before calling a method that
/// writes it, so the receiver's count is 1 on entry, and a write through it
/// keeps it so. A copy-on-write call would release the reference it replaces,
/// which on a receiver is a reference the method never held: a caller that
/// skipped making it unique would then lose the value under its own name.
/// The check only reads the receiver, so nothing is redefined; it is a call
/// of its own rather than a sharing question, which the passes that answer
/// or hoist those questions would remove.
fn emit_receiver_unique_check(ctx: &mut LoweringContext, receiver: Local, span: Span) {
    let checked = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let target = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: Operand::runtime(
                crate::mir::compiler_intrinsics::RECEIVER_UNIQUE.callee(),
                span,
            ),
            args: vec![Operand::Copy(Place::new(receiver))],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(checked),
            target: Some(target),
        },
        span,
    ));
    ctx.set_current_block(target);
}
