// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A gpu-resident struct or class binding, lowered as its fields.
//!
//! A `gpu let` or `gpu var` binding of a struct or class groups its fields at
//! compile time only: each field is a gpu binding of its own, holding a
//! device handle of its own, named `bloom.spots` after the place that names
//! it ([`field_binding_name`]). The type checker decides which bindings group
//! their fields (`type_checker::field_bindings`) and records each place
//! naming one; lowering follows it.
//!
//! The declaration lowers its initializer into a host temp, gives each field
//! a gpu binding initialized from the temp's field, and ends the temp. The
//! struct then has no local of its own: a place naming a field reads the
//! field's binding, which a kernel captures as it captures a loose binding,
//! and a read of the struct whole builds it from its fields, each a host read
//! of a gpu binding the readback pass fences.

use crate::ast::expression::Expression;
use crate::ast::place_path::{field_binding_name, member_names};
use crate::ast::statement::VariableDeclaration;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::body::BindingResidency;
use crate::mir::instantiation::field_types;
use crate::mir::{
    AggregateKind, FilledFields, Local, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind,
};
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::field_bindings::group_fields;
use crate::type_checker::gpu_buffer_init::field_initializer;

use super::context::{LoweringContext, NameBinding};
use super::expression::assignment_expr::emit_gpu_upload;
use super::variable::emit_gpu_activation;

/// The fields a gpu-resident binding of `ty` holds as bindings of their own,
/// each with the type it is stored at, in layout order; `None` when `ty`
/// groups no fields.
fn grouped_fields(ctx: &LoweringContext, ty: &Type) -> Option<Vec<(String, Type)>> {
    let TypeKind::Custom(name, args) = &ty.kind else {
        return None;
    };
    let definitions = ctx.type_checker.type_definitions();
    let names = group_fields(&ty.kind, definitions)?;
    let types = field_types(definitions, name, args.as_deref())?;
    let fields = names.into_iter().map(str::to_string).zip(types).collect();
    Some(fields)
}

/// Lowers `decl`, of type `ty`, as its fields when it is a gpu-resident
/// binding of a struct or class: the initializer into a host temp, then each
/// field into a gpu binding of its own, bound to its field binding name, and
/// the temp ended. Answers whether it did; nothing is emitted otherwise.
pub(super) fn lower_grouped_declaration(
    ctx: &mut LoweringContext,
    decl: &VariableDeclaration,
    (ty, init): (&Type, &Expression),
    span: Span,
) -> Result<bool, LoweringError> {
    if decl.residency != crate::ast::statement::BindingResidency::Gpu {
        return Ok(false);
    }
    let Some(fields) = grouped_fields(ctx, ty) else {
        return Ok(false);
    };
    let watermark = ctx.body.local_decls.len();
    let whole = ctx.push_temp(ty.clone(), span);
    super::lower_expression(ctx, init, Some(Place::new(whole)))?;
    for (index, (field, field_ty)) in fields.into_iter().enumerate() {
        let name = field_binding_name(&decl.name, &field);
        let local = ctx.alloc_local(name.clone(), field_ty, span);
        ctx.body.local_decls[local.0].name_span = decl.name_span;
        // Where the field's value is written keys its build-time contents.
        if let Some(argument) = field_initializer(init, &field, index) {
            ctx.body.local_decls[local.0].span = argument.span;
        }
        ctx.body.local_decls[local.0].residency = BindingResidency::Gpu;
        let handle = ctx.fresh_device_handle();
        ctx.body.local_decls[local.0].device_handle = Some(handle);
        emit_gpu_activation(ctx, handle, span);
        let mut read = Place::new(whole);
        read.projection.push(PlaceElem::Field(index));
        ctx.push_statement(Statement {
            kind: StatementKind::Assign(Place::new(local), Rvalue::Use(Operand::Copy(read))),
            span,
        });
        ctx.bind_local_name(name, local);
    }
    ctx.emit_temp_drop(whole, watermark, span);
    Ok(true)
}

/// Lowers `name = rhs`, the assignment `expr`, when `name` is a gpu-resident
/// struct or class binding lowered as its fields: `rhs` into a host temp,
/// then each field stored into its own binding as a loose gpu binding of its
/// type takes a host value, an array uploaded into its device buffer first,
/// and the temp ended. Answers whether it did; nothing is emitted otherwise.
pub(crate) fn lower_grouped_assignment(
    ctx: &mut LoweringContext,
    name: &str,
    rhs: &Expression,
    expr: &Expression,
) -> Result<bool, LoweringError> {
    let Some(ty) = ctx.recorded_type(rhs.id) else {
        return Ok(false);
    };
    let Some(fields) = grouped_fields(ctx, &ty) else {
        return Ok(false);
    };
    let mut locals = Vec::with_capacity(fields.len());
    for (field, _) in &fields {
        match ctx.resolve_name(&field_binding_name(name, field)) {
            Some(NameBinding::Local(local)) => locals.push(*local),
            Some(NameBinding::ElementSlot(_)) | None => return Ok(false),
        }
    }
    let watermark = ctx.body.local_decls.len();
    let whole = ctx.push_temp(ty, expr.span);
    super::lower_expression(ctx, rhs, Some(Place::new(whole)))?;
    for (index, local) in locals.into_iter().enumerate() {
        let mut read = Place::new(whole);
        read.projection.push(PlaceElem::Field(index));
        store_field(ctx, local, read, expr)?;
    }
    ctx.emit_temp_drop(whole, watermark, expr.span);
    Ok(true)
}

/// Stores `read`, a field of a host temp, into `local`, the binding of that
/// field: a counted value is uploaded into the binding's device buffer and
/// replaces the value the binding held, which is released; any other value
/// is stored as a host write the readback pass takes as current.
fn store_field(
    ctx: &mut LoweringContext,
    local: Local,
    read: Place,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let is_counted = ctx.is_counted(&ctx.body.local_decls[local.0].ty.kind);
    if is_counted {
        emit_gpu_upload(ctx, local, &read, expr)?;
    }
    let rvalue = Rvalue::Use(Operand::Copy(read));
    let kind = if is_counted {
        StatementKind::Reassign(Place::new(local), rvalue)
    } else {
        StatementKind::Assign(Place::new(local), rvalue)
    };
    ctx.push_statement(Statement {
        kind,
        span: expr.span,
    });
    Ok(())
}

/// The local of the field binding the place `member` names, when the type
/// checker recorded it as one (`bloom.spots`).
pub(crate) fn field_binding_local(ctx: &LoweringContext, member: &Expression) -> Option<Local> {
    use crate::ast::gpu_writes::OutArgumentQuery;
    if !ctx.type_checker.out_arguments.names_field_binding(member) {
        return None;
    }
    let (root, field) = member_names(member)?;
    match ctx.resolve_name(&field_binding_name(root, field))? {
        NameBinding::Local(local) => Some(*local),
        NameBinding::ElementSlot(_) => None,
    }
}

/// The names of the field bindings `name`, written `expr`, stands for when it
/// names a gpu-resident struct or class binding lowered as its fields, in
/// layout order; `None` for any other name. A kernel handing the struct whole
/// to a function captures each of them.
pub(crate) fn group_field_bindings(
    ctx: &LoweringContext,
    name: &str,
    expr: &Expression,
) -> Option<Vec<String>> {
    if ctx.resolve_name(name).is_some() {
        return None;
    }
    let ty = ctx.recorded_type(expr.id)?;
    let fields = grouped_fields(ctx, &ty)?;
    let names: Vec<String> = (fields.iter())
        .map(|(field, _)| field_binding_name(name, field))
        .collect();
    let bound = names.iter().all(|field| ctx.resolve_name(field).is_some());
    bound.then_some(names)
}

/// Lowers a read of `name`, written `expr`, when it names a gpu-resident
/// struct or class binding lowered as its fields: the struct built from the
/// values its fields' bindings hold, into `dest`. `None` when `name` is no
/// such binding.
pub(crate) fn lower_grouped_read(
    ctx: &mut LoweringContext,
    name: &str,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some(ty) = ctx.recorded_type(expr.id) else {
        return Ok(None);
    };
    let Some(fields) = grouped_fields(ctx, &ty) else {
        return Ok(None);
    };
    let mut operands = Vec::with_capacity(fields.len());
    for (field, _) in &fields {
        match ctx.resolve_name(&field_binding_name(name, field)) {
            Some(NameBinding::Local(local)) => operands.push(Operand::Copy(Place::new(*local))),
            Some(NameBinding::ElementSlot(_)) | None => return Ok(None),
        }
    }
    let TypeKind::Custom(type_name, _) = &ty.kind else {
        return Ok(None);
    };
    let kind = match ctx.type_checker.type_definitions().get(type_name) {
        Some(TypeDefinition::Class(_)) => AggregateKind::Class(ty.clone(), FilledFields::All),
        Some(
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_)
            | TypeDefinition::Trait(_),
        )
        | None => AggregateKind::Struct(ty.clone()),
    };
    let target = dest.unwrap_or_else(|| Place::new(ctx.push_temp(ty, expr.span)));
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(target.clone(), Rvalue::Aggregate(kind, operands)),
        span: expr.span,
    });
    Ok(Some(Operand::Copy(target)))
}
