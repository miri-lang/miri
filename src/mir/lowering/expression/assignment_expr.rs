// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::mir::body::BindingResidency as MirResidency;
use crate::mir::lowering::written_receiver::{lower_pending_receiver, PendingReceiver};
use crate::mir::{
    Constant, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind, Terminator,
    TerminatorKind,
};
use crate::runtime_fns::rt;

use crate::ast::literal::Literal;
use crate::mir::lowering::context::{LoweringContext, NameBinding};
use crate::mir::lowering::dispatch::{
    collection_slot_type, emit_call_terminator, lower_stored_value, ELEMENT_SLOT, MAP_VALUE_SLOT,
};
use crate::mir::lowering::expression::field_append::{
    append_in_place, appended_pieces, field_append_target, lower_field_append, same_path,
    whole_local,
};
use crate::mir::lowering::expression::lower_expression;
use crate::mir::lowering::expression::unshare::{ElementPath, TemporaryRoot};
use crate::mir::lowering::field_groups::{self, field_binding_local};
use crate::mir::lowering::helpers::{
    coerce_rvalue_in, ensure_place, push_place_store, release_coerced_source, resolve_arg_type,
    spellings_of_one_value, wrap_for_optional_slot,
};
use crate::mir::lowering::kept_parameters::end_stored_payloads;
use crate::mir::lowering::sequencing::lower_operand;
use crate::mir::lowering::stored_values::{lower_kept_value, StoreOperand, StoredValue};
use crate::mir::lowering::variable;

fn assign_to_identifier(
    ctx: &mut LoweringContext,
    id_expr: &Expression,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let ExpressionKind::Identifier(name, _) = &id_expr.node {
        let local = match ctx.resolve_name(name) {
            Some(NameBinding::ElementSlot(slot)) => {
                let slot = slot.clone();
                return assign_to_element_slot(ctx, slot, op, rhs, expr, dest);
            }
            Some(NameBinding::Local(local)) => *local,
            None => {
                // A gpu-resident struct whose fields are bindings of their own
                // has no local; each field takes its part of the value.
                if field_groups::lower_grouped_assignment(ctx, name, rhs, expr)? {
                    return Ok(discarded_value(ctx, expr.span));
                }
                lower_operand(ctx, rhs)?;
                return Err(LoweringError::undefined_variable(name, expr.span));
            }
        };
        assign_to_local(ctx, (local, id_expr), op, rhs, expr, dest)
    } else {
        Err(LoweringError::unsupported_lhs(
            "Expected identifier",
            expr.span,
        ))
    }
}

/// Lowers `target op rhs` into `variable`, the local `target` names: a
/// variable, or the field of a gpu-resident struct, which is a binding of
/// its own.
fn assign_to_local(
    ctx: &mut LoweringContext,
    (local, target): (crate::mir::Local, &Expression),
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(pieces) = appended_strings(ctx, local, target, op, rhs) {
        return lower_string_append(ctx, local, &pieces, expr, dest);
    }
    let rhs_watermark = ctx.body.local_decls.len();
    let val = lower_operand(ctx, rhs)?;
    match op {
        crate::ast::operator::AssignmentOp::Assign => {
            store_into_variable(ctx, local, (expr, rhs), (val, rhs_watermark), dest)
        }
        crate::ast::operator::AssignmentOp::AssignAdd
        | crate::ast::operator::AssignmentOp::AssignSub
        | crate::ast::operator::AssignmentOp::AssignMul
        | crate::ast::operator::AssignmentOp::AssignDiv
        | crate::ast::operator::AssignmentOp::AssignMod
        | crate::ast::operator::AssignmentOp::AssignBitwiseAnd
        | crate::ast::operator::AssignmentOp::AssignBitwiseOr
        | crate::ast::operator::AssignmentOp::AssignBitwiseXor => {
            // The type checker refuses reading an assignment's value, so
            // what this hands back is never read.
            assign_to_var_compound(ctx, (local, target), op, (val, rhs_watermark), expr)?;
            Ok(discarded_value(ctx, expr.span))
        }
    }
}

/// Lowers `variable = rhs`, the value `val` already lowered from `rhs`
/// (above `rhs_watermark`), storing it into the local the variable's value
/// is held in and answering the assignment's value.
fn store_into_variable(
    ctx: &mut LoweringContext,
    variable: crate::mir::Local,
    (expr, rhs): (&Expression, &Expression),
    (val, rhs_watermark): (Operand, usize),
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // The owner slot and a fresh binding are declared as the variable is.
    let slot_ty = ctx.body.local_decls[variable.0].ty.clone();
    let stored = stored_rhs(
        ctx,
        (expr, rhs),
        (val, rhs_watermark),
        &slot_ty,
        dest.as_ref(),
    );
    let store = move |ctx: &mut LoweringContext, slot: VariableSlot, dest: Option<Place>| {
        if stored.handed.is_none() {
            return assign_to_var_simple(ctx, slot, stored.op, expr, dest, &rhs_watermark);
        }
        let target = (Place::new(slot.local), slot.store());
        Ok(store_handed_payload(ctx, target, &stored, expr.span))
    };
    define_variable(ctx, variable, (expr, rhs), dest, store)
}

/// Stores a definition of `variable`, the assignment `expr` giving it the
/// value the type checker records as `defined` — a plain assignment's
/// right-hand side, a compound one's target, which names the result of the
/// operator call it stores. The store, made by `store`, goes into the local
/// the definition is held in ([`crate::mir::lowering::held_by_path::store_target`]),
/// bound afresh when the assignment rebinds the variable
/// ([`VariableSlot::assigned`]); the variable then reads it
/// ([`crate::mir::lowering::held_by_path::complete_definition`]).
fn define_variable(
    ctx: &mut LoweringContext,
    variable: crate::mir::Local,
    (expr, defined): (&Expression, &Expression),
    dest: Option<Place>,
    store: impl FnOnce(&mut LoweringContext, VariableSlot, Option<Place>) -> AssignResult,
) -> AssignResult {
    let local = crate::mir::lowering::held_by_path::store_target(ctx, variable, defined);
    let slot = VariableSlot::assigned(ctx, expr, local, dest.as_ref());
    let stored = store(ctx, slot, dest);
    let assigned = slot.end_replaced(ctx, expr.span, stored);
    let stored_into = (variable, local);
    crate::mir::lowering::held_by_path::complete_definition(ctx, stored_into, false, expr.span);
    assigned
}

/// What lowering an assignment hands back: the assignment's value.
type AssignResult = Result<Operand, LoweringError>;

/// Lowers `name op= rhs` where `name` is the binding of a loop that writes
/// through it, naming the element slot `slot`: a store into that slot of
/// the walked collection, the value lowered first and the path made the
/// program's own right before the store, as `xs[i] op= rhs` is.
fn assign_to_element_slot(
    ctx: &mut LoweringContext,
    slot: ElementPath,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(entry) = slot.split_entry() {
        return assign_to_entry_slot(ctx, entry, op, rhs, expr, dest);
    }
    if let Some(part) = slot.split_part() {
        let part_ty = slot.ty().clone();
        return assign_to_part_slot(ctx, (part, part_ty), op, rhs, (expr, dest));
    }
    let Some((collection, index)) = slot.split_element() else {
        return Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::MirValidationFailed,
            "an assignment to a loop binding names no element slot".to_string(),
            expr.span,
        ));
    };
    let collection_ty = collection.ty().clone();
    let val = match op {
        crate::ast::operator::AssignmentOp::Assign => {
            lower_kept_value(ctx, rhs, &collection_ty, ELEMENT_SLOT)?
        }
        crate::ast::operator::AssignmentOp::AssignAdd
        | crate::ast::operator::AssignmentOp::AssignSub
        | crate::ast::operator::AssignmentOp::AssignMul
        | crate::ast::operator::AssignmentOp::AssignDiv
        | crate::ast::operator::AssignmentOp::AssignMod
        | crate::ast::operator::AssignmentOp::AssignBitwiseAnd
        | crate::ast::operator::AssignmentOp::AssignBitwiseOr
        | crate::ast::operator::AssignmentOp::AssignBitwiseXor => {
            let watermark = ctx.body.local_decls.len();
            let op = lower_operand(ctx, rhs)?;
            let ty = op.ty(&ctx.body).clone();
            StoredValue::fitted(op, ty, watermark)
        }
    };
    let mut place = collection.make_own(ctx, expr)?;
    place.projection.push(PlaceElem::index(index));
    let elem_ty = collection_slot_type(ctx, &collection_ty, ELEMENT_SLOT);
    let element = ElementStore {
        place,
        ty: elem_ty.as_ref(),
        receiver: None,
    };
    store_into_element(ctx, element, op, val, expr, dest)
}

/// Lowers `name op= rhs` where `name` is a part of a destructured loop
/// variable naming the slot its loop is at: a store into that part of the
/// element, as `xs[i].0 op= rhs` would be. The right-hand side is lowered
/// first; every value on the path is then made the program's own, the store
/// made, and a map's entry held as its bytes on the way put back.
fn assign_to_part_slot(
    ctx: &mut LoweringContext,
    ((tuple, elem), part_ty): ((ElementPath, PlaceElem), Type),
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    (expr, dest): (&Expression, Option<Place>),
) -> Result<Operand, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let operand = lower_operand(ctx, rhs)?;
    let ty = resolve_arg_type(ctx, rhs, &operand);
    let written = tuple.make_own_holder(ctx, &elem, expr)?;
    let assigned = AssignedValue {
        operand,
        ty,
        watermark,
    };
    let target = FieldTarget {
        base: Operand::Copy(written.place.clone()),
        base_span: expr.span,
        elem,
        slot_ty: Some(part_ty),
    };
    let stored = store_into_field(ctx, assigned, target, op, rhs, expr, dest)?;
    written.finish(ctx, expr.span);
    Ok(stored)
}

/// Lowers `name op= rhs` where `name` is the value binding of a loop that
/// writes the entries of the map `map` it walks, naming the entry under the
/// key in `key`: a store under that key, as `m[k] op= rhs` is. The map is
/// made the program's own right before the store, and the key is the loop's,
/// which outlives the store.
fn assign_to_entry_slot(
    ctx: &mut LoweringContext,
    (map, key): (ElementPath, Place),
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let map_ty = map.ty().clone();
    match op {
        crate::ast::operator::AssignmentOp::Assign => {
            let val = lower_kept_value(ctx, rhs, &map_ty, MAP_VALUE_SLOT)?;
            let map_place = map.make_own(ctx, expr)?;
            let entry = (Operand::Copy(map_place), Operand::Copy(key));
            store_entry(ctx, entry, val, (expr, dest), |_| {})
        }
        crate::ast::operator::AssignmentOp::AssignAdd
        | crate::ast::operator::AssignmentOp::AssignSub
        | crate::ast::operator::AssignmentOp::AssignMul
        | crate::ast::operator::AssignmentOp::AssignDiv
        | crate::ast::operator::AssignmentOp::AssignMod
        | crate::ast::operator::AssignmentOp::AssignBitwiseAnd
        | crate::ast::operator::AssignmentOp::AssignBitwiseOr
        | crate::ast::operator::AssignmentOp::AssignBitwiseXor => {
            let value_ty = collection_slot_type(ctx, &map_ty, MAP_VALUE_SLOT)
                .unwrap_or_else(|| Type::new(TypeKind::Int, expr.span));
            let value_watermark = ctx.body.local_decls.len();
            let rhs_op = lower_operand(ctx, rhs)?;
            let map_read = Operand::Copy(map.read_place(ctx, expr.span));
            let key_op = Operand::Copy(key.clone());
            let old = emit_map_get_checked_call(ctx, map_read, key_op, &value_ty, expr.span);
            let combined =
                combine_compound_operands(ctx, &value_ty, op, old, rhs_op, expr, value_watermark)?;
            let map_place = map.make_own(ctx, expr)?;
            let map_op = Operand::Copy(map_place);
            emit_map_set_call(ctx, map_op, Operand::Copy(key), combined.clone(), expr)?;
            finalize_assign_result(ctx, combined, dest, expr, value_watermark)
        }
    }
}

/// The strings `s = s + t + u` or `s += t` appends, in order, to the string
/// local `local` the identifier `target` names: when `local` is declared
/// `String` and is a binding of this host body, and every piece is a string too.
fn appended_strings<'e>(
    ctx: &LoweringContext,
    local: crate::mir::Local,
    target: &Expression,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &'e Expression,
) -> Option<Vec<&'e Expression>> {
    let decl = ctx.body.local_decls.get(local.0)?;
    let is_host = decl.device_handle.is_none()
        && !ctx.body.captures.env_capture_locals.contains(&local)
        && !ctx.body.is_gpu();
    if decl.ty.kind != TypeKind::String || !is_host {
        return None;
    }
    // A target a piece replaces is read before that piece runs, where an append
    // would extend what the piece left in it.
    let reaches_target = |candidate: &Expression| {
        same_path(ctx, target, candidate) && !ctx.type_checker.held_operands.holds(candidate)
    };
    appended_pieces(ctx, op, rhs, reaches_target).map(|appended| appended.pieces)
}

/// Lowers `s = s + t + …` and `s += t` on the string local `local` to one
/// append per piece, each taking over `local`'s reference and handing back the
/// result, written back into `local`: the runtime extends a string nothing
/// else holds in place, and copies a shared one.
fn lower_string_append(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    pieces: &[&Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    for piece in pieces {
        append_piece(ctx, local, piece, expr.span)?;
    }
    let value = Operand::Copy(Place::new(local));
    finalize_assign_result(ctx, value, dest, expr, watermark)
}

/// Appends the string `appended` evaluates to onto the string `local` holds.
fn append_piece(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    appended: &Expression,
    expr_span: crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let piece = lower_operand(ctx, appended)?;
    let piece = ensure_place(ctx, piece, expr_span);
    let appended = whole_local(ctx, &piece, expr_span);
    append_in_place(ctx, local, appended, expr_span);
    if appended != piece.local {
        ctx.emit_temp_drop(appended, watermark, expr_span);
    }
    ctx.emit_temp_drop(piece.local, watermark, expr_span);
    Ok(())
}

/// The variable an assignment, plain or compound, stores into.
#[derive(Debug, Clone, Copy)]
struct VariableSlot {
    local: crate::mir::Local,
    /// The binding of the variable the store binds `local` in place of,
    /// when the assignment binds the variable afresh.
    replaced: Option<crate::mir::Local>,
}

/// Whether a store into a variable releases what it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VariableStore {
    /// The variable held a value, which the store releases.
    Replace,
    /// The variable is a fresh binding, holding nothing yet.
    Bind,
}

impl VariableStore {
    /// The statement storing `rvalue` into `place`.
    fn statement(self, place: Place, rvalue: Rvalue) -> MirStatementKind {
        match self {
            VariableStore::Replace => MirStatementKind::Reassign(place, rvalue),
            VariableStore::Bind => MirStatementKind::Assign(place, rvalue),
        }
    }
}

impl VariableSlot {
    /// The variable `local`, whose value the store replaces.
    fn held(local: crate::mir::Local) -> Self {
        Self {
            local,
            replaced: None,
        }
    }

    /// Where the assignment `expr`, its value read into `dest` or not,
    /// stores into the variable bound to `local`: a fresh binding of it when
    /// the type checker records that the statement binds the variable
    /// afresh ([`crate::type_checker::TypeChecker::rebinds_variable`]) —
    /// a variable borrowing a value read out of a place, or given one, is
    /// never one binding with a value of its own — else `local`.
    fn assigned(
        ctx: &mut LoweringContext,
        expr: &Expression,
        local: crate::mir::Local,
        dest: Option<&Place>,
    ) -> Self {
        let fresh = (dest.is_none() && ctx.type_checker.rebinds_variable(expr))
            .then(|| ctx.start_rebinding(local, expr.span))
            .flatten();
        match fresh {
            Some(fresh) => Self {
                local: fresh,
                replaced: Some(local),
            },
            None => Self::held(local),
        }
    }

    fn store(self) -> VariableStore {
        match self.replaced {
            Some(_) => VariableStore::Bind,
            None => VariableStore::Replace,
        }
    }

    /// Ends the binding the store replaced, once the fresh one holds its
    /// value: the value it held is released there, as a store releases it.
    /// Hands back the value of the assignment, `assigned`: nothing for one
    /// binding the variable afresh, a statement whose value no one reads.
    fn end_replaced(
        self,
        ctx: &mut LoweringContext,
        span: crate::error::syntax::Span,
        assigned: Result<Operand, LoweringError>,
    ) -> Result<Operand, LoweringError> {
        let Some(old) = self.replaced else {
            return assigned;
        };
        assigned?;
        ctx.end_rebinding(old, self.local, span);
        Ok(discarded_value(ctx, span))
    }
}

fn assign_to_var_simple(
    ctx: &mut LoweringContext,
    slot: VariableSlot,
    val: Operand,
    expr: &Expression,
    dest: Option<Place>,
    rhs_watermark: &usize,
) -> Result<Operand, LoweringError> {
    let local = slot.local;
    let lhs_ty = ctx.body.local_decls[local.0].ty.clone();
    let rhs_ty = crate::mir::lowering::helpers::operand_value_type(ctx, &val);

    let rvalue = if rhs_ty.kind != lhs_ty.kind && !spellings_of_one_value(&rhs_ty, &lhs_ty) {
        variable::optional_view_of_read(ctx, &val, &lhs_ty)
            .unwrap_or_else(|| coerce_rvalue_in(ctx, val.clone(), &rhs_ty, &lhs_ty, expr.span))
    } else {
        Rvalue::Use(val.clone())
    };

    if ctx.holds_counted(&lhs_ty.kind) {
        let rhs_place = match &rvalue {
            Rvalue::Use(Operand::Copy(p)) | Rvalue::Use(Operand::Move(p)) => Some(p.clone()),
            _ => None,
        };

        if let Some(rhs_place) = rhs_place {
            handle_managed_place_assign(ctx, slot, &lhs_ty, rhs_place, expr, dest, rhs_watermark)
        } else {
            let assigned = handle_managed_nonplace_assign(ctx, slot, rvalue, expr, dest)?;
            release_coerced_source(ctx, &val, &rhs_ty, &lhs_ty, *rhs_watermark, expr.span);
            Ok(assigned)
        }
    } else {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(Place::new(local), rvalue),
            span: expr.span,
        });
        finalize_assign_result(ctx, val, dest, expr, *rhs_watermark)
    }
}

fn handle_managed_place_assign(
    ctx: &mut LoweringContext,
    slot: VariableSlot,
    lhs_ty: &Type,
    rhs_place: Place,
    expr: &Expression,
    dest: Option<Place>,
    rhs_watermark: &usize,
) -> Result<Operand, LoweringError> {
    // A whole array assigned into a gpu-resident binding is uploaded into the
    // binding's device buffer: a host value, and equally another gpu binding's
    // value (`b = a`), which the readback pass reads back before the upload
    // copies its host array. Only a binding sharing the target's device buffer
    // needs no upload. A host value stored into a gpu *scalar* is not uploaded:
    // nothing reads a scalar's device buffer but a readback, and the readback
    // pass treats the store as making the host copy current
    // (`residency::host_overwrite`), so no readback replaces it.
    let local = slot.local;
    let lhs_decl = &ctx.body.local_decls[local.0];
    let rhs_decl = &ctx.body.local_decls[rhs_place.local.0];
    let shares_the_device_buffer =
        rhs_decl.residency == MirResidency::Gpu && rhs_decl.device_handle == lhs_decl.device_handle;
    let should_upload = lhs_decl.residency == MirResidency::Gpu
        && !shares_the_device_buffer
        && rhs_place.projection.is_empty()
        && ctx.is_block(&lhs_ty.kind);

    if should_upload {
        // Emit upload BEFORE the assignment so the host bytes are transferred to device first.
        emit_gpu_upload(ctx, local, &rhs_place, expr)?;
    }

    ctx.push_statement(crate::mir::Statement {
        kind: slot.store().statement(
            Place::new(local),
            Rvalue::Use(Operand::Copy(rhs_place.clone())),
        ),
        span: expr.span,
    });
    ctx.emit_temp_drop(rhs_place.local, *rhs_watermark, expr.span);

    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                d.clone(),
                Rvalue::Use(Operand::Copy(Place::new(local))),
            ),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        Ok(Operand::Copy(Place::new(local)))
    }
}

fn handle_managed_nonplace_assign(
    ctx: &mut LoweringContext,
    slot: VariableSlot,
    rvalue: Rvalue,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let local = slot.local;
    ctx.push_statement(crate::mir::Statement {
        kind: slot.store().statement(Place::new(local), rvalue),
        span: expr.span,
    });

    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                d.clone(),
                Rvalue::Use(Operand::Copy(Place::new(local))),
            ),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        Ok(Operand::Copy(Place::new(local)))
    }
}

/// Lowers `target op= rhs` on the variable `variable` the identifier
/// `target` names, `rhs` lowered past its watermark: the operator's result
/// is stored back as a plain assignment's value is ([`define_variable`]),
/// the type checker recording the definition on the target.
fn assign_to_var_compound(
    ctx: &mut LoweringContext,
    (variable, target): (crate::mir::Local, &Expression),
    op: &crate::ast::operator::AssignmentOp,
    rhs: (Operand, usize),
    expr: &Expression,
) -> Result<(), LoweringError> {
    let lhs_op = Operand::Copy(Place::new(variable));
    let result_ty = ctx.body.local_decls[variable.0].ty.clone();
    let (combined, watermark) = combine_releasing_operand(ctx, &result_ty, op, lhs_op, rhs, expr)?;

    // `x op= y` stores what `x op y` yields, so the store is the plain one and
    // takes its reference counting: the target releases what it held and takes
    // the combined value, which is a fresh allocation when the operator was a
    // method call.
    if ctx.holds_counted(&result_ty.kind) {
        let store = |ctx: &mut LoweringContext, slot: VariableSlot, dest: Option<Place>| {
            assign_to_var_simple(ctx, slot, combined, expr, dest, &watermark)
        };
        define_variable(ctx, variable, (expr, target), None, store)?;
        return Ok(());
    }

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(variable), Rvalue::Use(combined)),
        span: expr.span,
    });

    Ok(())
}

/// The value of the assignment `expr`, whose store is made: `val`, the value
/// stored, read into `dest` when something reads it. `val` was evaluated
/// before the store, and a temporary lowering made for it past
/// `rhs_watermark` is released once read.
pub(super) fn finalize_assign_result(
    ctx: &mut LoweringContext,
    val: Operand,
    dest: Option<Place>,
    expr: &Expression,
    rhs_watermark: usize,
) -> Result<Operand, LoweringError> {
    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(val.clone())),
            span: expr.span,
        });
        if let Operand::Copy(place) | Operand::Move(place) = &val {
            ctx.emit_temp_drop(place.local, rhs_watermark, expr.span);
        }
        Ok(Operand::Copy(d))
    } else {
        Ok(val)
    }
}

fn assign_to_member(
    ctx: &mut LoweringContext,
    member_expr: &Expression,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(local) = field_binding_local(ctx, member_expr) {
        return assign_to_local(ctx, (local, member_expr), op, rhs, expr, dest);
    }
    if let ExpressionKind::Member(obj, prop) = &member_expr.node {
        if let Some((target, appended)) = field_append_target(ctx, member_expr, op, rhs) {
            return lower_field_append(ctx, target, &appended, expr, dest);
        }
        // A store through a field projection hands its reference to the object
        // being written, which releases it when that object dies — so the store
        // takes a reference of its own. Reading the right-hand side as a `Copy`
        // is what funds it: moving would leave the field and the source sharing
        // one reference that both release, and the field holding freed memory
        // as soon as the first release ran.
        let rhs_watermark = ctx.body.local_decls.len();
        let lowered = lower_operand(ctx, rhs)?;
        let rhs_ty = resolve_arg_type(ctx, rhs, &lowered);
        let val = lowered;
        let written = super::unshare::lower_written_entry_place(ctx, obj)?;
        let obj_operand = match &written {
            Some(written) => Operand::Copy(written.place.clone()),
            None => lower_expression(ctx, obj, None)?,
        };
        let obj_ty = ctx
            .recorded_type(obj.id)
            .ok_or_else(|| LoweringError::type_not_found(obj.id, obj.span))?;

        let TypeKind::Custom(type_name, _) = &obj_ty.kind else {
            return Err(LoweringError::unsupported_lhs(
                format!("Cannot assign to member of non-struct type: {:?}", obj_ty),
                expr.span,
            ));
        };
        let field_index =
            resolve_member_field_index(type_name, prop, ctx.type_checker.type_definitions());
        let Some(idx) = field_index else {
            return Err(LoweringError::unsupported_lhs(
                format!("Cannot assign to member of non-struct type: {:?}", obj_ty),
                expr.span,
            ));
        };
        let assigned = AssignedValue {
            operand: val,
            ty: rhs_ty,
            watermark: rhs_watermark,
        };
        let slot_ty = field_slot_type(ctx, &obj_ty, type_name, idx);
        let stored = store_into_field(
            ctx,
            assigned,
            FieldTarget {
                base: obj_operand,
                base_span: obj.span,
                elem: PlaceElem::Field(idx),
                slot_ty,
            },
            op,
            rhs,
            expr,
            dest,
        )?;
        if let Some(written) = written {
            written.finish(ctx, obj.span);
        }
        Ok(stored)
    } else {
        Err(LoweringError::unsupported_lhs(
            "Expected Member expression",
            expr.span,
        ))
    }
}

/// The field an assignment writes: the object holding it, the projection
/// reaching the field in that object's layout, and the type the field has in
/// that object.
struct FieldTarget {
    base: Operand,
    base_span: crate::error::syntax::Span,
    elem: PlaceElem,
    slot_ty: Option<Type>,
}

/// Store the right-hand value into the field, wrapping it first when the field
/// declares an optional and the value arrived bare. A plain store ending the
/// optional a payload binding it writes was matched out of takes the
/// optional's own reference ([`stored_rhs`]).
fn store_into_field(
    ctx: &mut LoweringContext,
    assigned: AssignedValue,
    target: FieldTarget,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let is_plain_write = matches!(op, crate::ast::operator::AssignmentOp::Assign);
    let mut assigned = assigned;
    if let Some(slot_ty) = target.slot_ty.as_ref().filter(|_| is_plain_write) {
        let value = (assigned.operand, assigned.watermark);
        let stored = stored_rhs(ctx, (expr, rhs), value, slot_ty, dest.as_ref());
        if stored.handed.is_some() {
            let target_place = field_place(ctx, target);
            let target = (target_place, VariableStore::Replace);
            return Ok(store_handed_payload(ctx, target, &stored, expr.span));
        }
        assigned.operand = stored.op;
    }
    let watermark = assigned.watermark;
    let val = wrap_value_for_field_slot(ctx, assigned, target.slot_ty.as_ref(), op, rhs.span);
    let slot_ty = target.slot_ty.clone();
    let target_place = field_place(ctx, target);

    let assigned = (val, watermark);
    dispatch_member_assign(
        ctx,
        &target_place,
        op,
        assigned,
        slot_ty.as_ref(),
        (expr, dest),
    )
}

/// The place of the field `target` names.
fn field_place(ctx: &mut LoweringContext, target: FieldTarget) -> Place {
    let mut place = ensure_place(ctx, target.base, target.base_span);
    place.projection.push(target.elem);
    place
}

/// Stores `val`, lowered past `watermark`, into the field at `target_place`
/// as `op` says, and answers the assignment's value into `dest`.
fn dispatch_member_assign(
    ctx: &mut LoweringContext,
    target_place: &Place,
    op: &crate::ast::operator::AssignmentOp,
    (val, watermark): (Operand, usize),
    slot_ty: Option<&Type>,
    (expr, dest): (&Expression, Option<Place>),
) -> AssignResult {
    match op {
        crate::ast::operator::AssignmentOp::Assign => {
            assign_to_member_simple(ctx, target_place, slot_ty, val.clone(), expr)?;
            finalize_assign_result(ctx, val, dest, expr, watermark)
        }
        crate::ast::operator::AssignmentOp::AssignAdd
        | crate::ast::operator::AssignmentOp::AssignSub
        | crate::ast::operator::AssignmentOp::AssignMul
        | crate::ast::operator::AssignmentOp::AssignDiv
        | crate::ast::operator::AssignmentOp::AssignMod
        | crate::ast::operator::AssignmentOp::AssignBitwiseAnd
        | crate::ast::operator::AssignmentOp::AssignBitwiseOr
        | crate::ast::operator::AssignmentOp::AssignBitwiseXor => {
            assign_to_member_compound(ctx, target_place, op, (val, watermark), slot_ty, expr)?;
            Ok(discarded_value(ctx, expr.span))
        }
    }
}

pub(crate) fn resolve_member_field_index(
    type_name: &str,
    prop: &Expression,
    type_defs: &std::collections::HashMap<String, crate::type_checker::context::TypeDefinition>,
) -> Option<usize> {
    match type_defs.get(type_name) {
        Some(crate::type_checker::context::TypeDefinition::Struct(def)) => {
            if let ExpressionKind::Identifier(field_name, _) = &prop.node {
                def.fields.iter().position(|(f, _, _)| f == field_name)
            } else {
                None
            }
        }
        Some(crate::type_checker::context::TypeDefinition::Class(def)) => {
            if let ExpressionKind::Identifier(field_name, _) = &prop.node {
                let all_fields =
                    crate::type_checker::context::collect_class_fields_all(def, type_defs);
                all_fields
                    .iter()
                    .position(|(n, _)| *n == field_name.as_str())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The position of the field `prop` names in a value of type `base_ty`: a
/// struct or class field by its name, or a tuple element by its position.
pub(crate) fn field_index(
    ctx: &LoweringContext,
    base_ty: &Type,
    prop: &Expression,
) -> Option<usize> {
    if let TypeKind::Custom(type_name, _) = &base_ty.kind {
        return resolve_member_field_index(type_name, prop, ctx.type_checker.type_definitions());
    }
    if let (TypeKind::Tuple(_), ExpressionKind::Literal(Literal::Integer(position))) =
        (&base_ty.kind, &prop.node)
    {
        return Some(super::member_expr::extract_integer_index(position));
    }
    None
}

/// The right-hand side of a member assignment, carried together with what the
/// type checker recorded for it and the local watermark taken before it was
/// lowered — which is what tells a temp made for it from a pre-existing local.
struct AssignedValue {
    operand: Operand,
    ty: Type,
    watermark: usize,
}

/// Wrap a bare value assigned into a field whose declaration is an optional.
///
/// The type checker lets a `T` stand where a `T?` is declared, and a field
/// declaration is such a slot. The store writes exactly the operand it is
/// handed, so a value left bare would put the raw payload in the field and the
/// next read would take that payload for the address of an optional. A compound
/// assignment is arithmetic on the field's own type and never stores the
/// right-hand side on its own, so it passes through untouched.
fn wrap_value_for_field_slot(
    ctx: &mut LoweringContext,
    assigned: AssignedValue,
    slot_ty: Option<&Type>,
    op: &crate::ast::operator::AssignmentOp,
    span: crate::error::syntax::Span,
) -> Operand {
    if !matches!(op, crate::ast::operator::AssignmentOp::Assign) {
        return assigned.operand;
    }
    let Some(slot_ty) = slot_ty else {
        return assigned.operand;
    };
    wrap_for_optional_slot(
        ctx,
        assigned.operand,
        assigned.ty,
        slot_ty,
        assigned.watermark,
        span,
    )
    .0
}

/// The type of the field an assignment writes, as the instance being written
/// through holds it.
///
/// The instance's own type arguments give the field the type its value
/// actually has — a bare spelling of the class a method body was lowered for
/// naming that body's instance — and that type is what decides whether the
/// store releases what it replaces and whether a bare value is wrapped for an
/// optional slot.
pub(super) fn field_slot_type(
    ctx: &LoweringContext,
    instance: &Type,
    type_name: &str,
    idx: usize,
) -> Option<Type> {
    let args = match &instance.kind {
        TypeKind::Custom(_, Some(args)) => Some(args.as_slice()),
        _ => None,
    };
    crate::mir::instantiation::field_type(
        ctx.body.rc_classifier.definitions(),
        ctx.body.generics.instance.as_ref(),
        type_name,
        args,
        idx,
    )
}

fn assign_to_member_simple(
    ctx: &mut LoweringContext,
    target_place: &Place,
    slot_ty: Option<&Type>,
    val: Operand,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let field_is_managed = slot_ty.is_some_and(|ty| ctx.holds_counted(&ty.kind));
    let rvalue = Rvalue::Use(val);
    push_place_store(
        ctx,
        target_place.clone(),
        rvalue,
        field_is_managed,
        expr.span,
    );
    Ok(())
}

/// The type of the temp holding a compound assignment's arithmetic result.
///
/// The field's own slot states it. The property expression that named the field
/// does not: the type checker records no type against that identifier, so
/// reading it yields the error type and the temp is laid out at the
/// pointer-width integer fallback — which truncates a `float` field's sum on its
/// way back into the field.
fn compound_field_result_type(slot_ty: Option<&Type>, span: crate::error::syntax::Span) -> Type {
    slot_ty
        .cloned()
        .unwrap_or_else(|| Type::new(TypeKind::Error, span))
}

fn assign_to_member_compound(
    ctx: &mut LoweringContext,
    target_place: &Place,
    op: &crate::ast::operator::AssignmentOp,
    rhs: (Operand, usize),
    slot_ty: Option<&Type>,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let lhs_op = Operand::Copy(target_place.clone());
    let result_ty = compound_field_result_type(slot_ty, expr.span);
    let (combined, watermark) = combine_releasing_operand(ctx, &result_ty, op, lhs_op, rhs, expr)?;

    // The store into the field is the plain one, for the reason the variable
    // target gives: a managed field releases what it held and takes the
    // combined value rather than copying it again.
    if ctx.holds_counted(&result_ty.kind) {
        assign_to_member_simple(ctx, target_place, slot_ty, combined.clone(), expr)?;
    } else {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(target_place.clone(), Rvalue::Use(combined.clone())),
            span: expr.span,
        });
    }

    // The store took its own reference, so the temp the combination landed in
    // has one left to give back — the same balance the element target keeps.
    if let Operand::Copy(place) | Operand::Move(place) = &combined {
        ctx.emit_temp_drop(place.local, watermark, expr.span);
    }

    Ok(())
}

/// The operand the store an assignment `expr` makes is handed for
/// the value it lowered to `val`: the matched optional's own reference in
/// place of the payload binding it stores ([`StoredValue::hand_over`]),
/// whose local ends moved once the store is made. Only an assignment whose
/// value is discarded hands over (`dest` is `None`, and the type checker
/// records the hand-over only for an assignment standing as a statement):
/// its value would otherwise read the reference the store took.
fn hand_over_stored_rhs(
    ctx: &mut LoweringContext,
    expr: &Expression,
    val: StoredValue,
    dest: Option<&Place>,
) -> StoreOperand {
    match &expr.node {
        ExpressionKind::Assignment(_, _, rhs) if dest.is_none() => {
            val.hand_over(ctx, rhs, expr.span)
        }
        _ => val.into_store_operand(ctx, expr.span),
    }
}

/// The operand a plain assignment `expr` writing `rhs`, lowered to `val`,
/// into a variable or a field of type `slot_ty` is handed
/// ([`hand_over_stored_rhs`]). When the store ends the optional a payload
/// binding it writes was matched out of, the value is converted to the
/// slot only once the hand-over is made; any other value is handed as it
/// was lowered, and the store converts it as before.
fn stored_rhs(
    ctx: &mut LoweringContext,
    (expr, rhs): (&Expression, &Expression),
    (val, watermark): (Operand, usize),
    slot_ty: &Type,
    dest: Option<&Place>,
) -> StoreOperand {
    let ty = resolve_arg_type(ctx, rhs, &val);
    let value = variable::argument_value(rhs);
    let stored = match ctx.type_checker.ended_scrutinee(value) {
        Some(_) => StoredValue::owing(val, ty, slot_ty.clone(), watermark),
        None => StoredValue::fitted(val, ty, watermark),
    };
    hand_over_stored_rhs(ctx, expr, stored, dest)
}

/// Writes into the variable or field `target` the matched payload's
/// reference a plain assignment took over ([`stored_rhs`]), ends the local
/// it took over, moved, and releases the temp it was wrapped in. `store`
/// says whether `target` holds a value the store releases. The
/// assignment's value is nothing, as no one reads it.
///
/// A store into the very optional the payload was matched out of (`p = r`
/// in `match p`) takes the payload out first, so the optional ends before
/// the store and the store binds it afresh: it holds nothing left to
/// release, and the value it is bound to is the one it keeps.
fn store_handed_payload(
    ctx: &mut LoweringContext,
    (target, store): (Place, VariableStore),
    stored: &StoreOperand,
    span: crate::error::syntax::Span,
) -> Operand {
    let value = Rvalue::Use(stored.op.clone());
    if target.projection.is_empty() && stored.handed == Some(target.local) {
        end_stored_payloads(ctx, [stored.handed], span);
        let kind = MirStatementKind::Assign(target, value);
        ctx.push_statement(crate::mir::Statement { kind, span });
    } else {
        let kind = store.statement(target, value);
        ctx.push_statement(crate::mir::Statement { kind, span });
        end_stored_payloads(ctx, [stored.handed], span);
    }
    stored.release_source(ctx, span);
    discarded_value(ctx, span)
}

/// The value of an assignment whose store took the reference its value
/// would read: nothing, as no one reads it.
fn discarded_value(ctx: &mut LoweringContext, span: crate::error::syntax::Span) -> Operand {
    let nothing = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    Operand::Copy(Place::new(nothing))
}

/// Store `val_op` under `key_op` in the map `obj_op` through
/// `miri_rt_map_set`. The map keeps both; the call passes them in the mode
/// the entry point's declaration states, which is what funds the references
/// it keeps.
pub(crate) fn emit_map_set_call(
    ctx: &mut LoweringContext,
    obj_op: Operand,
    key_op: Operand,
    val_op: Operand,
    expr: &Expression,
) -> Result<crate::mir::Local, LoweringError> {
    let func_op = ctx.declared_runtime_operand(rt::MAP_SET, expr.span)?;
    let dummy_dest = ctx.push_temp(Type::new(TypeKind::Void, expr.span), expr.span);
    let args = vec![obj_op, key_op, val_op];
    emit_call_terminator(
        ctx,
        func_op,
        args,
        Vec::new(),
        Vec::new(),
        Place::new(dummy_dest),
        expr.span,
    );
    Ok(dummy_dest)
}

/// Lower the receiver of an indexed assignment, taking an exclusive copy first
/// when the collection shares its buffer.
///
/// Writing through an index mutates in place, so without this a second binding
/// to the same collection sees the write. The equivalent `set` method goes
/// through the same receiver seam; `Array` is fixed-size and has no CoW
/// intrinsic, so a bare `Array` binding is left alone. The receiver is made
/// the write's own only once the index or key is lowered, right before the
/// store. The temp the receiver's path starts at, if any, is returned for the
/// caller to release once the write is done.
fn lower_index_assign_receiver<'e>(
    ctx: &mut LoweringContext,
    obj: &'e Expression,
    span: crate::error::syntax::Span,
) -> Result<(PendingReceiver<'e>, Option<TemporaryRoot>), LoweringError> {
    let obj_ty = ctx.recorded_type(obj.id);
    let cow = obj_ty.as_ref().and_then(|ty| {
        let cow = ty
            .kind
            .as_builtin_collection()
            .map(crate::mir::compiler_intrinsics::copy_on_write_of)?;
        Some((ty, cow))
    });
    lower_pending_receiver(ctx, obj, cow, span)
}

fn assign_to_index_map(
    ctx: &mut LoweringContext,
    obj: &Expression,
    obj_ty: &Type,
    idx: &Expression,
    val: StoredValue,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let (pending, receiver) = lower_index_assign_receiver(ctx, obj, expr.span)?;
    let key_watermark = ctx.body.local_decls.len();
    let (key_op, _) = lower_stored_value(ctx, idx, obj_ty, ELEMENT_SLOT)?;
    let key_src = key_op.place().map(|place| place.local);
    let obj_op = pending.make_own(ctx)?;
    let release_operands = |ctx: &mut LoweringContext| {
        if let Some(src) = key_src {
            ctx.emit_temp_drop(src, key_watermark, idx.span);
        }
        TemporaryRoot::release(receiver, ctx, expr.span);
    };
    store_entry(ctx, (obj_op, key_op), val, (expr, dest), release_operands)
}

/// Stores `val` under `key_op` in the map `map_op`, the right-hand side of the
/// assignment `expr`, then runs `release_operands` to give back what the
/// caller lowered the map and the key into, and answers the value the
/// assignment reads as into `dest`.
fn store_entry(
    ctx: &mut LoweringContext,
    (map_op, key_op): (Operand, Operand),
    val: StoredValue,
    (expr, dest): (&Expression, Option<Place>),
    release_operands: impl FnOnce(&mut LoweringContext),
) -> Result<Operand, LoweringError> {
    let stored = hand_over_stored_rhs(ctx, expr, val, dest.as_ref());
    let val = stored.op.clone();

    let set_result = emit_map_set_call(ctx, map_op, key_op, val.clone(), expr)?;
    end_stored_payloads(ctx, [stored.handed], expr.span);
    release_operands(ctx);
    if stored.handed.is_some() {
        stored.release_source(ctx, expr.span);
        return Ok(Operand::Copy(Place::new(set_result)));
    }

    finalize_assign_result(ctx, val, dest, expr, stored.watermark)
}

/// Lower `m[k] <op>= v`: read the entry, combine it, store the result.
///
/// A compound write is a read-modify-write, and its read half is the same
/// checked read `m[k]` performs — so a key the map does not hold reports that it
/// was not found rather than being quietly created. Storing the right-hand side
/// on its own, which is what dropping the operator amounted to, lost the old
/// value with no diagnostic; creating the entry instead would be the same class
/// of surprise one step further on.
///
/// The key is lowered once and used twice: read by the lookup, which only
/// borrows it, and handed to the store, which keeps it.
#[allow(clippy::too_many_arguments)]
fn compound_assign_to_index_map(
    ctx: &mut LoweringContext,
    obj: &Expression,
    obj_ty: &Type,
    idx: &Expression,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // The combined value is typed by the map's own value slot, not by whatever
    // the right-hand side happens to be, so combining an `int` into a float
    // value keeps the float.
    let value_ty = collection_slot_type(ctx, obj_ty, MAP_VALUE_SLOT)
        .unwrap_or_else(|| Type::new(TypeKind::Int, expr.span));

    // The path and the key run first, in the order they are written, then
    // the right-hand side; the old value is read after it, from the map the
    // path names then, as an indexed list's compound store reads it. The map
    // is made the write's own only once the value to store is combined, right
    // before the store, so no code — the right-hand side, an operator the
    // combination calls — runs between that check and the store.
    // TODO: every other target evaluates the right-hand side before its
    // indexes, so `m[bump(out k)] += k` adds the `k` the key's call left where
    // `xs[bump(out k)] += k` adds the one before it.
    let (pending, receiver) = lower_index_assign_receiver(ctx, obj, expr.span)?;
    let key_watermark = ctx.body.local_decls.len();
    let (key_op, _) = lower_stored_value(ctx, idx, obj_ty, ELEMENT_SLOT)?;
    let key_place = ensure_place(ctx, key_op, idx.span);

    let value_watermark = ctx.body.local_decls.len();
    let rhs_op = lower_operand(ctx, rhs)?;
    let map_read = pending.read(ctx);
    let old = emit_map_get_checked_call(
        ctx,
        map_read,
        Operand::Copy(key_place.clone()),
        &value_ty,
        expr.span,
    );
    let combined =
        combine_compound_operands(ctx, &value_ty, op, old, rhs_op, expr, value_watermark)?;
    let obj_op = pending.make_own(ctx)?;

    // The store keeps the key and the value, so the call funds a reference of
    // its own for each, the way the plain `m[k] = v` does. The key's temp and
    // the temp the combination landed in keep the references they already
    // held and give them back as they always would.
    let key_src = key_place.local;
    let stored_val = combined;
    emit_map_set_call(
        ctx,
        obj_op,
        Operand::Copy(key_place),
        stored_val.clone(),
        expr,
    )?;
    ctx.emit_temp_drop(key_src, key_watermark, idx.span);
    TemporaryRoot::release(receiver, ctx, expr.span);

    finalize_assign_result(ctx, stored_val, dest, expr, value_watermark)
}

/// Combines the target `lhs_op` of the compound assignment `expr` with its
/// right-hand side `rhs`, lowered past its watermark, into a value of
/// `result_ty` ([`combine_compound_operands`]), then releases the temp the
/// right-hand side was lowered into. `x op= y` stores what `x op y` yields,
/// and the written operator releases its operand once its call has read it,
/// so that temp is released before the store and the value the store
/// replaces after it. Answers the combined value and the mark the
/// combination's own temps begin at, past the target's path, which the
/// store still reads.
fn combine_releasing_operand(
    ctx: &mut LoweringContext,
    result_ty: &Type,
    op: &crate::ast::operator::AssignmentOp,
    lhs_op: Operand,
    (rhs, rhs_watermark): (Operand, usize),
    expr: &Expression,
) -> Result<(Operand, usize), LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let rhs_temp = rhs.place().map(|place| place.local);
    let combined = combine_compound_operands(ctx, result_ty, op, lhs_op, rhs, expr, watermark)?;
    if let Some(local) = rhs_temp {
        ctx.emit_temp_drop(local, rhs_watermark, expr.span);
    }
    Ok((combined, watermark))
}

/// The binary operator a compound assignment names.
fn compound_binary_op(
    op: &crate::ast::operator::AssignmentOp,
) -> Result<crate::ast::operator::BinaryOp, LoweringError> {
    op.binary_op().ok_or_else(|| {
        LoweringError::unsupported_lhs(
            "a plain assignment combines with nothing",
            crate::error::syntax::Span::new(0, 0),
        )
    })
}

/// The rvalue a compound assignment stores back into its target: `x op y` for
/// the `x` and `y` it combines.
///
/// A type that declares the operator as a trait method — a string's `concat`,
/// a user class's own — is combined by *calling* it, exactly as the written-out
/// operator is; only a type declaring none combines with a machine
/// instruction. Reading the two spellings differently is what made `s += t`
/// add two addresses while `s + t` concatenated, and it is why all four
/// compound targets (a variable, a field, an element, a map value) come
/// through here rather than building the operation themselves.
///
/// The method call hands over what it keeps as the written operator does:
/// the right-hand side as written, which a method keeping it consumes, and
/// the target as its receiver, which the type checker never leaves consumed,
/// since the store replaces it — a receiver the method keeps is handed a
/// copy the call funds.
///
/// `arg_watermark` is where the caller's own temps begin: a method call
/// releases the operand temps created at or after it, and leaves the target's
/// own binding — which is older — alone. A caller that lowered the right-hand
/// side itself passes the mark it took beforehand, so that temp is released
/// here rather than outliving the statement. A variable, field or element
/// target takes its mark past the right-hand side and the path its store
/// reads, and releases that temp through [`combine_releasing_operand`].
fn combine_compound_operands(
    ctx: &mut LoweringContext,
    slot_ty: &Type,
    op: &crate::ast::operator::AssignmentOp,
    lhs_op: Operand,
    rhs_op: Operand,
    expr: &Expression,
    arg_watermark: usize,
) -> Result<Operand, LoweringError> {
    let binary_op = compound_binary_op(op)?;
    let written = if let ExpressionKind::Assignment(lhs, _, rhs) = &expr.node {
        Some((lhs.expression(), rhs.as_ref()))
    } else {
        None
    };
    let operands = crate::mir::lowering::expression::binary_expr::OperatorOperands {
        lhs_op: lhs_op.clone(),
        rhs_op: rhs_op.clone(),
        written,
    };
    // A method call already leaves its result in a temp of the method's own
    // return type. Copying that into a second temp would take a reference the
    // first one never gives back, so the call's own result is the value.
    if let Some(result) =
        crate::mir::lowering::expression::binary_expr::try_lower_operator_trait_call(
            ctx,
            slot_ty,
            &binary_op,
            operands,
            expr.span,
            None,
            arg_watermark,
        )?
    {
        return Ok(result);
    }
    // A vector on the host is combined component by component, as the
    // written operator combines it.
    let rhs_ty = crate::mir::place_type::PlaceTypes::of(&ctx.body).operand_type(&rhs_op);
    if let Some(rhs_ty) = rhs_ty {
        let operands = ((slot_ty, &lhs_op), (&rhs_ty, &rhs_op));
        let vector = crate::mir::lowering::expression::binary_expr::lower_vector_arithmetic(
            ctx, &binary_op, operands, expr.span, None,
        )?;
        if let Some(result) = vector {
            return Ok(result);
        }
    }
    // A machine instruction has no result slot of its own. The temp it lands in
    // is typed by the target, because the operation's recorded type is the
    // pointer-width fallback and would truncate a float sum on its way back.
    let bin_op = crate::mir::lowering::expression::binary_expr::op_to_binop(&binary_op, expr.span)?;
    let temp = ctx.push_temp(slot_ty.clone(), expr.span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(temp),
            Rvalue::BinaryOp(bin_op, Box::new(lhs_op), Box::new(rhs_op)),
        ),
        span: expr.span,
    });
    Ok(Operand::Copy(Place::new(temp)))
}

/// Read `m[k]` the way an index read does, aborting when the key is absent.
pub(crate) fn emit_map_get_checked_call(
    ctx: &mut LoweringContext,
    obj_op: Operand,
    key_op: Operand,
    value_ty: &Type,
    span: crate::error::syntax::Span,
) -> Operand {
    let func_op = Operand::runtime(
        crate::mir::compiler_intrinsics::MAP_GET_CHECKED.callee(),
        span,
    );

    // The lookup hands back what the map still owns without raising its count,
    // so the temp holding it is a borrow: releasing it would take a reference
    // away from the entry the map is still holding.
    let temp = ctx.push_temp(value_ty.clone(), span);
    if ctx.holds_counted(&value_ty.kind)
        && (crate::mir::compiler_intrinsics::MAP_GET_CHECKED.effect()).hands_back_a_borrow()
    {
        ctx.mark_borrowed_temp(temp);
    }

    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(crate::mir::Terminator::new(
        crate::mir::TerminatorKind::Call {
            func: func_op,
            args: vec![obj_op, key_op],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(temp),
            target: Some(target_bb),
        },
        span,
    ));
    ctx.set_current_block(target_bb);
    Operand::Copy(Place::new(temp))
}

#[allow(clippy::too_many_arguments)]
fn assign_to_index_array(
    ctx: &mut LoweringContext,
    obj: &Expression,
    idx: &Expression,
    op: &crate::ast::operator::AssignmentOp,
    val: StoredValue,
    elem_ty: Option<&Type>,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // A receiver lowered outside a written path — an indexed read the path
    // could not be routed through — lowers to a retained copy of the inner
    // collection, held in a temp that exists only for this write; the temp is
    // released once the write is done. A receiver the program already had — a
    // binding, or a field of one — outlives the write and keeps its reference.
    let (pending, receiver) = lower_index_assign_receiver(ctx, obj, expr.span)?;

    let index_operand = lower_expression(ctx, idx, None)?;
    let index_operand = crate::mir::lowering::helpers::index_at_int(ctx, index_operand, idx);
    let index_local = normalize_index(ctx, index_operand, idx)?;
    let obj_operand = pending.make_own(ctx)?;
    let obj_place = ensure_place(ctx, obj_operand, obj.span);

    let mut target_place = obj_place;
    target_place.projection.push(PlaceElem::index(index_local));
    let element = ElementStore {
        place: target_place,
        ty: elem_ty,
        receiver,
    };
    store_into_element(ctx, element, op, val, expr, dest)
}

/// An element slot a store writes, made the program's own already: its
/// place, the element's type and the temp the path to it started at, if
/// any, released once the store is done.
struct ElementStore<'t> {
    place: Place,
    ty: Option<&'t Type>,
    receiver: Option<TemporaryRoot>,
}

/// Stores `val` into `element` — the value itself for `=`, combined with
/// the element for `op=` — and answers the assignment's value into `dest`.
fn store_into_element(
    ctx: &mut LoweringContext,
    element: ElementStore<'_>,
    op: &crate::ast::operator::AssignmentOp,
    val: StoredValue,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ElementStore {
        place: target_place,
        ty: elem_ty,
        receiver,
    } = element;
    let stored = match op {
        crate::ast::operator::AssignmentOp::Assign => {
            let stored = hand_over_stored_rhs(ctx, expr, val, dest.as_ref());
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(target_place, Rvalue::Use(stored.op.clone())),
                span: expr.span,
            });
            end_stored_payloads(ctx, [stored.handed], expr.span);
            stored
        }
        crate::ast::operator::AssignmentOp::AssignAdd
        | crate::ast::operator::AssignmentOp::AssignSub
        | crate::ast::operator::AssignmentOp::AssignMul
        | crate::ast::operator::AssignmentOp::AssignDiv
        | crate::ast::operator::AssignmentOp::AssignMod
        | crate::ast::operator::AssignmentOp::AssignBitwiseAnd
        | crate::ast::operator::AssignmentOp::AssignBitwiseOr
        | crate::ast::operator::AssignmentOp::AssignBitwiseXor => {
            let stored = val.into_store_operand(ctx, expr.span);
            let rhs = (stored.op, stored.watermark);
            assign_to_index_compound(ctx, &target_place, op, rhs, elem_ty, expr)?;
            TemporaryRoot::release(receiver, ctx, expr.span);
            return Ok(discarded_value(ctx, expr.span));
        }
    };
    let val = stored.op.clone();

    // The write is done, so the copy taken to reach through has nothing left to
    // do.
    TemporaryRoot::release(receiver, ctx, expr.span);
    if stored.handed.is_some() {
        stored.release_source(ctx, expr.span);
        return Ok(discarded_value(ctx, expr.span));
    }

    finalize_assign_result(ctx, val, dest, expr, stored.watermark)
}

fn normalize_index(
    ctx: &mut LoweringContext,
    index_operand: Operand,
    idx: &Expression,
) -> Result<crate::mir::Local, LoweringError> {
    match index_operand {
        Operand::Copy(p) | Operand::Move(p) if p.projection.is_empty() => Ok(p.local),
        _ => {
            let ty = ctx
                .recorded_type(idx.id)
                .unwrap_or_else(|| Type::new(TypeKind::Int, idx.span));
            let temp = ctx.push_temp(ty, idx.span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(index_operand)),
                span: idx.span,
            });
            Ok(temp)
        }
    }
}

fn assign_to_index_compound(
    ctx: &mut LoweringContext,
    target_place: &Place,
    op: &crate::ast::operator::AssignmentOp,
    rhs: (Operand, usize),
    elem_ty: Option<&Type>,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let lhs_op = Operand::Copy(target_place.clone());
    // The result is a value of the element's own type. Typing it `int`
    // regardless truncated a float element's sum on its way into the temp, and
    // the truncated value was what got stored back.
    let result_ty = compound_field_result_type(elem_ty, expr.span);
    let (combined, watermark) = combine_releasing_operand(ctx, &result_ty, op, lhs_op, rhs, expr)?;

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(target_place.clone(), Rvalue::Use(combined.clone())),
        span: expr.span,
    });

    // The store took its own reference to the combined value, so the temp that
    // held it has one left to give back. A machine result is not managed and
    // the release is skipped for it.
    if let Operand::Copy(place) | Operand::Move(place) = &combined {
        ctx.emit_temp_drop(place.local, watermark, expr.span);
    }

    Ok(())
}

pub(crate) fn emit_gpu_upload(
    ctx: &mut LoweringContext,
    gpu_local: crate::mir::Local,
    host_place: &Place,
    expr: &Expression,
) -> Result<(), LoweringError> {
    let Some(handle) = ctx.body.local_decls[gpu_local.0].device_handle else {
        return Err(LoweringError::unsupported_expression(
            "GPU-resident binding has no device handle",
            expr.span,
        ));
    };

    let handle_operand = Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: Type::new(TypeKind::Int, expr.span),
        literal: Literal::Integer(crate::ast::literal::IntegerLiteral::I64(handle.0 as i64)),
    }));

    let array_operand = Operand::Copy(host_place.clone());

    let func_op = Operand::runtime(crate::mir::compiler_intrinsics::UPLOAD.callee(), expr.span);

    let target_bb = ctx.new_basic_block();
    // The upload returns nothing: an upload the device cannot take ends the
    // program inside the runtime, so there is no failure to branch on here.
    let discarded = ctx.push_temp(Type::new(TypeKind::Void, expr.span), expr.span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![handle_operand, array_operand],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(discarded),
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);
    Ok(())
}

/// Lower an assignment. A resource binding the value names is moved into
/// the target, so its binding ends where the assignment stores it.
pub(crate) fn lower_assignment_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Assignment(lhs, op, rhs) = &expr.node else {
        unreachable!()
    };
    if is_self_assignment(lhs, op, rhs) {
        // `x = x` stores nothing new: the value is the variable's own.
        return lower_expression(ctx, rhs, dest);
    }
    let assigned = lower_assignment_store(ctx, expr, dest)?;
    crate::mir::lowering::variable::release_consumed_binding(ctx, rhs, expr.span)?;
    Ok(assigned)
}

/// Whether the assignment `lhs op rhs` is a plain `x = x`.
fn is_self_assignment(
    lhs: &crate::ast::expression::LeftHandSideExpression,
    op: &crate::ast::operator::AssignmentOp,
    rhs: &Expression,
) -> bool {
    let crate::ast::expression::LeftHandSideExpression::Identifier(target) = lhs else {
        return false;
    };
    let names = |expr: &Expression| match &expr.node {
        ExpressionKind::Identifier(name, _) => Some(name.clone()),
        _ => None,
    };
    matches!(op, crate::ast::operator::AssignmentOp::Assign)
        && names(target).is_some()
        && names(target) == names(rhs)
}

/// Lower the store an assignment makes into its target.
fn lower_assignment_store(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Assignment(lhs, op, rhs) = &expr.node else {
        unreachable!()
    };
    // TODO: the target's indexes and, for `op=`, its current value are read
    // after the value is evaluated; whether assignment follows left-to-right
    // like other operands is undecided.
    match &**lhs {
        crate::ast::expression::LeftHandSideExpression::Identifier(id_expr) => {
            assign_to_identifier(ctx, id_expr, op, rhs, expr, dest)
        }
        crate::ast::expression::LeftHandSideExpression::Member(member_expr) => {
            assign_to_member(ctx, member_expr, op, rhs, expr, dest)
        }
        crate::ast::expression::LeftHandSideExpression::Index(index_expr) => {
            if let ExpressionKind::Index(obj, idx) = &index_expr.node {
                let obj_ty = ctx.type_checker.get_type(obj.id).cloned();
                if let Some(obj_ty) = &obj_ty {
                    if obj_ty.kind.as_builtin_collection() == Some(BuiltinCollectionKind::Map) {
                        if !matches!(op, crate::ast::operator::AssignmentOp::Assign) {
                            return compound_assign_to_index_map(
                                ctx, obj, obj_ty, idx, op, rhs, expr, dest,
                            );
                        }
                        let val = lower_kept_value(ctx, rhs, obj_ty, MAP_VALUE_SLOT)?;
                        return assign_to_index_map(ctx, obj, obj_ty, idx, val, expr, dest);
                    }
                }
                let is_plain_write = matches!(op, crate::ast::operator::AssignmentOp::Assign);
                let val = match obj_ty.as_ref().filter(|_| is_plain_write) {
                    Some(obj_ty) => lower_kept_value(ctx, rhs, obj_ty, ELEMENT_SLOT)?,
                    None => {
                        let watermark = ctx.body.local_decls.len();
                        let op = lower_operand(ctx, rhs)?;
                        let ty = op.ty(&ctx.body).clone();
                        StoredValue::fitted(op, ty, watermark)
                    }
                };
                // A compound write combines into a value of the element's own
                // type, so the element type travels with the call the way a
                // field's declaring slot does.
                let elem_ty = obj_ty
                    .as_ref()
                    .and_then(|ty| collection_slot_type(ctx, ty, ELEMENT_SLOT));
                assign_to_index_array(ctx, obj, idx, op, val, elem_ty.as_ref(), expr, dest)
            } else {
                Err(LoweringError::unsupported_lhs(
                    "Expected Index expression",
                    expr.span,
                ))
            }
        }
    }
}
