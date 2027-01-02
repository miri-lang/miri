// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call handing device buffers to a function that launches kernels on them.
//!
//! A function that touches the buffers it is handed only in its `forall`
//! bodies is compiled once more for the arguments a call hands it on the
//! device, and the call is retargeted to that copy. An argument is on the
//! device when its operand is a gpu-resident binding, however the program
//! writes it: a name, a field of a gpu-resident struct, a named argument.
//!
//! A gpu-resident struct or class handed whole is handed as its fields, one
//! operand each ([`GroupArguments`]), since its fields are the bindings that
//! hold device buffers and the struct is none beside them. The copy declares
//! one parameter per field in the struct's place
//! ([`push_grouped_parameter`]), named as the field's binding is, so its body
//! reads `s.spots` as the body declaring the struct does.

use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::types::Type;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::body::{BindingResidency, DeviceHandleId};
use crate::mir::symbol::Symbol;
use crate::mir::{ArgMode, Local, Operand, Place};
use crate::type_checker::FnResidency;

use super::context::LoweringContext;
use super::field_groups::{group_field_locals, grouped_fields};
use super::requests::{ArgumentResidency, ResidencyFunctionCall};

/// The arguments of one call that are gpu-resident structs or classes handed
/// whole to a function launching kernels on them: the parameter each binds
/// and the locals of its fields, in layout order.
#[derive(Debug, Default)]
pub(super) struct GroupArguments(Vec<(usize, Vec<Local>)>);

impl GroupArguments {
    /// The structs `args` hand whole to the function `callee` names, whose
    /// parameters are `names`, called through `func_op`. Empty for a callee
    /// no copy is compiled of.
    pub(super) fn of(
        ctx: &LoweringContext,
        (callee, func_op): (&Expression, &Operand),
        names: &[String],
        args: &[Expression],
    ) -> Self {
        if ctx.body.is_gpu()
            || !matches!(func_op, Operand::Function(_))
            || !launches_on_its_arguments(ctx, callee)
        {
            return Self::default();
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let groups = bind_arguments_to_parameters(args, &names)
            .into_iter()
            .filter_map(|(position, value)| Some((position, group_field_locals(ctx, value)?)))
            .collect();
        Self(groups)
    }

    /// The locals of the fields the argument at `position` is handed as;
    /// `None` when it is handed as the one value it is.
    pub(super) fn fields_at(&self, position: usize) -> Option<&[Local]> {
        (self.0.iter())
            .find(|(grouped, _)| *grouped == position)
            .map(|(_, fields)| fields.as_slice())
    }

    /// Puts each struct's fields in the place its argument holds in
    /// `operands` and `modes`, each passed in the mode the struct is.
    pub(super) fn expand(&self, operands: &mut Vec<Operand>, modes: &mut Vec<ArgMode>) {
        let mut groups: Vec<&(usize, Vec<Local>)> = self.0.iter().collect();
        groups.sort_unstable_by_key(|(position, _)| std::cmp::Reverse(*position));
        for (position, fields) in groups {
            let handed = fields.iter().map(|field| Operand::Copy(Place::new(*field)));
            operands.splice(position..=position, handed);
            if let Some(mode) = modes.get(*position).copied() {
                let repeated = std::iter::repeat_n(mode, fields.len());
                modes.splice(position..=position, repeated);
            }
        }
    }
}

/// Whether a call of `callee` is compiled for the buffers it hands: the
/// function touches them only in its `forall` bodies, so none is read on the
/// host, which the type checker holds every gpu-resident argument to.
fn launches_on_its_arguments(ctx: &LoweringContext, callee: &Expression) -> bool {
    ctx.type_checker.callee_residency(callee) == Some(FnResidency::GpuLaunchSafe)
}

/// The device handle of the gpu-resident binding `local` is, if it is one.
fn device_handle(ctx: &LoweringContext, local: Local) -> Option<DeviceHandleId> {
    let decl = &ctx.body.local_decls[local.0];
    match decl.residency {
        BindingResidency::Gpu => decl.device_handle,
        BindingResidency::Host => None,
    }
}

/// The device handles of the two buffers a call of `callee` with `operands`
/// exchanges: the callee is declared `@exchanges` and both arguments are
/// gpu-resident bindings, which the type checker holds it to when one is.
pub(super) fn exchanged_handles(
    ctx: &LoweringContext,
    callee: &Expression,
    operands: &[Operand],
) -> Option<(DeviceHandleId, DeviceHandleId)> {
    if !ctx.type_checker.exchanges_its_arguments(callee) {
        return None;
    }
    let handle = |position: usize| device_handle(ctx, operands.get(position)?.bare_local()?);
    handle(0).zip(handle(1))
}

/// Where each of `operands` lives, one entry per parameter of the callee.
fn argument_residencies(
    ctx: &LoweringContext,
    operands: &[Operand],
    groups: &GroupArguments,
) -> Vec<ArgumentResidency> {
    (operands.iter().enumerate())
        .map(|(position, operand)| match groups.fields_at(position) {
            Some(fields) => {
                let handles = fields.iter().map(|field| device_handle(ctx, *field));
                ArgumentResidency::Fields(handles.collect())
            }
            None => (operand.bare_local())
                .and_then(|local| device_handle(ctx, local))
                .map_or(ArgumentResidency::Host, ArgumentResidency::Device),
        })
        .collect()
}

/// If a direct call of `callee` passes gpu-resident buffers to a function
/// launching kernels on them, retargets `func_op` to the copy compiled for
/// them, records the copy for the pipeline to lower, and returns the device
/// handle each operand carries once `groups` are expanded. Otherwise leaves
/// `func_op` untouched and returns an empty vector (an ordinary host call).
///
/// A generic callee is specialized at the instantiation the call `call_expr_id`
/// reaches: the specialization is named by its type arguments and lowered with
/// them, so each instantiation's kernels are compiled at its own types.
pub(super) fn residency_specialize_call(
    ctx: &mut LoweringContext,
    call_expr_id: usize,
    callee: &Expression,
    func_op: &mut Operand,
    (operands, groups): (&[Operand], &GroupArguments),
) -> Result<Vec<Option<DeviceHandleId>>, LoweringError> {
    let ExpressionKind::Identifier(func_name, _) = &callee.node else {
        return Ok(Vec::new());
    };
    if !launches_on_its_arguments(ctx, callee) {
        return Ok(Vec::new());
    }
    let arguments = argument_residencies(ctx, operands, groups);
    let handles = ArgumentResidency::handles(&arguments);
    let on_device = ArgumentResidency::named_by(&arguments);
    if on_device.is_empty() {
        return Ok(Vec::new());
    }
    if !matches!(func_op, Operand::Function(_)) {
        return Ok(handles);
    }
    let function = ctx.declared_callee(callee, func_name)?.clone();
    let type_args = ctx
        .instantiated_call_mapping(call_expr_id)
        .unwrap_or_default();
    let symbol = Symbol::function(
        &function.module,
        &function.name,
        type_args.iter().map(|(_, ty)| ty),
    )
    .with_residency(&on_device);
    *func_op = Operand::function(symbol.clone(), callee.span);
    ctx.requests
        .residency_function_calls
        .push(ResidencyFunctionCall {
            symbol,
            function,
            type_args,
            arguments,
        });
    Ok(handles)
}

/// Declares the parameters a struct or class of type `ty`, the parameter
/// `name`, is taken as in a copy handed its fields: one per field, named as
/// the field's binding is. Answers whether it declared them; a type that
/// groups no fields declares nothing.
pub(super) fn push_grouped_parameter(
    ctx: &mut LoweringContext,
    name: &str,
    ty: &Type,
    span: Span,
) -> bool {
    let Some(fields) = grouped_fields(ctx, ty) else {
        return false;
    };
    for (field, field_ty) in fields {
        let field = crate::ast::place_path::field_binding_name(name, &field);
        ctx.push_param(field, field_ty, span);
    }
    true
}
