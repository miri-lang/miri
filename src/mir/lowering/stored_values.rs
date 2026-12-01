// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value a store keeps in a collection's slot, when the store may take
//! over a matched payload's one reference.
//!
//! A bare value headed for an optional slot is wrapped as `Some(value)`
//! ([`wrap_for_optional_slot`]). Wrapping a payload binding's read as it is
//! lowered builds `Some(copy r)`, which RC insertion funds with a retain
//! while the optional the binding was matched out of keeps its own: two
//! holders. A store that ends the optional ([`TypeChecker::ended_scrutinee`])
//! is handed the optional's reference instead
//! ([`hand_over_stored_payload`]), but only once every other operand of the
//! store is lowered, since a sibling operand may still read the binding. So
//! the value's conversion to its slot waits for the hand-over and wraps the
//! reference the store takes over, `Some(move o.0)`, rather than a copy.
//!
//! A binding the store consumes (`l.push(t)` on a `List<Token?>`) is wrapped
//! the same way: `Some(move t)`, the binding ending, moved, after the store,
//! rather than `Some(copy t)` funded with a retain while `t` keeps its own
//! reference until the end of the call.
//!
//! [`TypeChecker::ended_scrutinee`]: crate::type_checker::TypeChecker::ended_scrutinee

use crate::ast::expression::Expression;
use crate::ast::Type;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{Local, Operand, Place};

use super::dispatch::{collection_slot_type, fit_to_slot};
use super::expression::literal_elements::spill_to_element_temp;
use super::helpers::{coercion_wraps_in_some, operand_value_type, resolve_arg_type};
use super::kept_parameters::hand_over_stored_payload;
use super::sequencing::lower_operand;
use super::variable::{self, ConsumedRead};
use super::LoweringContext;

/// A value lowered for the slot a collection's type argument declares, by a
/// store that may hand it a matched payload's reference ([`lower_kept_value`]).
pub(crate) struct StoredValue {
    op: Operand,
    ty: Type,
    /// The slot the value is still to be converted to, when the conversion
    /// waits for the hand-over; `None` once the value fits its slot.
    owed_slot: Option<Type>,
    /// The local count before the value was lowered, below which its
    /// conversion releases nothing.
    watermark: usize,
}

/// The operand a store is handed for a [`StoredValue`].
pub(crate) struct StoreOperand {
    pub(crate) op: Operand,
    /// The local the store takes over in place of a matched payload
    /// binding, which `end_stored_payloads` ends, moved, after the store.
    pub(crate) handed: Option<Local>,
    /// The local the stored value was read from, which the store releases
    /// once it keeps the value when the store's own lowering created it.
    pub(crate) source: Option<Local>,
    /// The local count before the value was lowered.
    pub(crate) watermark: usize,
}

impl StoredValue {
    /// A value lowered on its own, already of the type its slot stores.
    pub(crate) fn fitted(op: Operand, ty: Type, watermark: usize) -> Self {
        StoredValue {
            op,
            ty,
            owed_slot: None,
            watermark,
        }
    }

    /// A value lowered on its own whose conversion to `slot_ty`, the type of
    /// the variable or field a store writes it to, waits for the hand-over.
    pub(crate) fn owing(op: Operand, ty: Type, slot_ty: Type, watermark: usize) -> Self {
        StoredValue {
            op,
            ty,
            owed_slot: Some(slot_ty),
            watermark,
        }
    }

    /// The operand the store is handed, converted to its slot: the matched
    /// payload's one reference in place of the payload binding the value
    /// reads, when the store ends the optional it was matched out of; the
    /// reference of the binding the value reads, when the store consumes it
    /// into an optional slot ([`StoredValue::wrapped_binding`]); and the
    /// value's own read otherwise.
    pub(crate) fn hand_over(
        self,
        ctx: &mut LoweringContext,
        value: &Expression,
        span: Span,
    ) -> StoreOperand {
        let wrapped_binding = self.wrapped_binding(ctx, value);
        let StoredValue {
            mut op,
            ty,
            owed_slot,
            watermark,
        } = self;
        let read = op.place().map(|place| place.local);
        let handed = hand_over_stored_payload(ctx, value, &mut op, span).or_else(|| {
            wrapped_binding.map(|binding| hand_over_binding(ctx, value, binding, &mut op))
        });
        // A handed-over payload is counted, so a slot that does not wrap it
        // takes it as it is, and it ends with the store rather than as the
        // store's temp.
        let owed_slot =
            owed_slot.filter(|slot_ty| handed.is_none() || coercion_wraps_in_some(&ty, slot_ty));
        let Some(slot_ty) = owed_slot else {
            return StoreOperand {
                op,
                handed,
                source: read,
                watermark,
            };
        };
        // The wrap retains what it reads and releases a temp of the store's
        // own, so the handed-over reference moves into one first and the
        // wrap is the only holder left once the temp is released.
        if handed.is_some() {
            op = spill_to_element_temp(ctx, (op, ty.clone()), span);
        }
        let (op, _) = fit_to_slot(ctx, (op, ty), &slot_ty, watermark, span);
        StoreOperand {
            source: op.place().map(|place| place.local),
            op,
            handed,
            watermark,
        }
    }

    /// The operand a store that hands nothing over is handed: the value
    /// converted to its slot.
    pub(crate) fn into_store_operand(self, ctx: &mut LoweringContext, span: Span) -> StoreOperand {
        let StoredValue { op, watermark, .. } = self.fitted_now(ctx, span);
        StoreOperand {
            source: op.place().map(|place| place.local),
            op,
            handed: None,
            watermark,
        }
    }

    /// The value converted to its slot now, when nothing it reads is handed
    /// over and so nothing waits.
    fn fitted_now(self, ctx: &mut LoweringContext, span: Span) -> StoredValue {
        let StoredValue {
            op,
            ty,
            owed_slot,
            watermark,
        } = self;
        let (op, ty) = match owed_slot {
            Some(slot_ty) => fit_to_slot(ctx, (op, ty), &slot_ty, watermark, span),
            None => (op, ty),
        };
        StoredValue::fitted(op, ty, watermark)
    }

    /// The binding of the body's own the value reads whole, when the store
    /// consumes it ([`variable::is_consumed_here`]) into an optional slot, and
    /// so wraps the binding's own reference, `Some(move t)`, rather than a copy
    /// of it beside the binding (`l.push(t)` on a `List<Token?>`).
    fn wrapped_binding(&self, ctx: &LoweringContext, value: &Expression) -> Option<Local> {
        let slot_ty = self.owed_slot.as_ref()?;
        if !coercion_wraps_in_some(&self.ty, slot_ty) {
            return None;
        }
        let Operand::Copy(place) = &self.op else {
            return None;
        };
        let binding = place.projection.is_empty().then_some(place.local)?;
        let pending = matches!(
            ctx.consumed_reads.get(&variable::argument_value(value).id),
            Some(ConsumedRead::Pending(read)) if *read == binding
        );
        (pending && variable::is_own_binding(ctx, binding)).then_some(binding)
    }

    /// Reads out, each into a temp of its own, the operands in `siblings` —
    /// the store's other operands, lowered already — that read the binding
    /// this value hands the store ([`StoredValue::wrapped_binding`]) or a
    /// place inside it, so each sees the binding's value as it was before the
    /// call (`m.set(t, t.id)`) rather than a place the store has moved out of.
    ///
    /// The temp takes the sibling's place, so whatever releases the sibling's
    /// operand once the store returns releases the temp: a map entry's other
    /// value as its [`StoreOperand::source`], and an index is a number.
    pub(crate) fn detach_siblings(
        &self,
        ctx: &mut LoweringContext,
        value: &Expression,
        siblings: &mut [&mut Operand],
        span: Span,
    ) {
        let Some(binding) = self.wrapped_binding(ctx, value) else {
            return;
        };
        for sibling in siblings.iter_mut() {
            if sibling.place().is_some_and(|place| place.local == binding) {
                let ty = operand_value_type(ctx, sibling);
                **sibling = spill_to_element_temp(ctx, ((*sibling).clone(), ty), span);
            }
        }
    }

    /// The operand this value was lowered to, which a sibling value's hand-over
    /// may have to read out first ([`StoredValue::detach_siblings`]).
    pub(crate) fn operand_mut(&mut self) -> &mut Operand {
        &mut self.op
    }
}

impl StoreOperand {
    /// Releases the temp the store read the value from once the store keeps
    /// it, when the store's own lowering created it: the `Some(..)` a
    /// handed-over payload was wrapped in, which no one reads after.
    pub(crate) fn release_source(&self, ctx: &mut LoweringContext, span: Span) {
        if let Some(source) = self.source {
            ctx.emit_temp_drop(source, self.watermark, span);
        }
    }
}

/// Lower a value a store keeps in the slot `collection_ty`'s `slot`-th type
/// argument declares, as [`lower_stored_value`] does, except that the
/// conversion of a payload binding matched out of an optional the store
/// ends, or of a binding the store consumes into an optional slot, waits for
/// [`StoredValue::hand_over`], which wraps the one reference the optional or
/// the binding held rather than a copy of it.
///
/// [`lower_stored_value`]: super::dispatch::lower_stored_value
pub(crate) fn lower_kept_value(
    ctx: &mut LoweringContext,
    value_arg: &Expression,
    collection_ty: &Type,
    slot: usize,
) -> Result<StoredValue, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let value = variable::argument_value(value_arg);
    let op = lower_operand(ctx, value_arg)?;
    let ty = resolve_arg_type(ctx, value_arg, &op);
    let Some(slot_ty) = collection_slot_type(ctx, collection_ty, slot) else {
        return Ok(StoredValue::fitted(op, ty, watermark));
    };
    let stored = StoredValue::owing(op, ty, slot_ty, watermark);
    let hands_over = ctx.type_checker.ended_scrutinee(value).is_some()
        || stored.wrapped_binding(ctx, value).is_some();
    if hands_over {
        return Ok(stored);
    }
    Ok(stored.fitted_now(ctx, value_arg.span))
}

/// Hands a store wrapping a value into an optional slot the reference of
/// `binding`, the binding the value reads and the store consumes
/// ([`StoredValue::wrapped_binding`]): `move binding` in place of the read,
/// so the `Some(..)` built around it is the binding's one holder. The
/// binding's read is ended here, and the store ends the binding, moved, after
/// it keeps the value ([`end_stored_payloads`]).
///
/// [`end_stored_payloads`]: super::kept_parameters::end_stored_payloads
fn hand_over_binding(
    ctx: &mut LoweringContext,
    value: &Expression,
    binding: Local,
    op: &mut Operand,
) -> Local {
    let value = variable::argument_value(value);
    ctx.consumed_reads.insert(value.id, ConsumedRead::Ended);
    *op = Operand::Move(Place::new(binding));
    binding
}
