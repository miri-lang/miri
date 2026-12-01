// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The optional an operand wraps a binding in when the call or constructor
//! it is handed to consumes the binding.
//!
//! A bare `T` handed to a parameter, field or element declared `T?` is
//! wrapped as `Some(..)`. Wrapping the binding's read as soon as it is
//! lowered builds `Some(copy a)`, which reference counting funds with a
//! retain while the binding keeps its own reference until the call returns.
//! With nothing between the two, that retain and the binding's release
//! cancel; a later operand reading the binding (`keep(a, a.val)`) sits
//! between them, and the value has two holders for the call.
//!
//! So the wrap of a binding the site consumes waits until every operand of
//! the site is lowered ([`OwedWraps::owe`]). Each operand reading the
//! binding is then read out into a temp of its own, so it sees the value from
//! before the call, and the wrap takes the binding's own reference,
//! `Some(move a)`, the binding ending, moved, where it hands it over
//! ([`OwedWraps::settle`]). This is the deferral a collection store makes for
//! a binding it consumes into an optional slot (`StoredValue::hand_over`).

use crate::ast::expression::Expression;
use crate::ast::Type;
use crate::error::syntax::Span;
use crate::mir::{EndCause, Local, Operand, Place, Statement, StatementKind};

use super::expression::literal_elements::spill_to_element_temp;
use super::helpers::{coercion_wraps_in_some, operand_value_type, wrap_for_optional_slot};
use super::variable::{self, ConsumedRead};
use super::LoweringContext;

/// The wraps a call or constructor owes the bindings it consumes into
/// optional operands, settled once all its operands are lowered.
#[derive(Default)]
pub(crate) struct OwedWraps(Vec<OwedWrap>);

/// One binding an operand wraps by `move` once its siblings are lowered.
struct OwedWrap {
    /// Where the operand sits among the operands [`OwedWraps::settle`] is
    /// handed.
    position: usize,
    binding: Local,
    /// The id of the expression consuming the binding, whose read the wrap
    /// ends.
    read_id: usize,
    /// The optional type the operand is passed at.
    target: Type,
    /// The local count before the operand was lowered.
    watermark: usize,
    span: Span,
}

impl OwedWraps {
    /// Records that the operand `op`, the lowered `value` at `position`,
    /// owes its wrap into `target`, when it reads whole a binding of the
    /// body's own that the site consumes and the wrap adds an optional layer.
    /// Answers whether it did; the operand is then left in place, the
    /// binding's bare read, until [`OwedWraps::settle`] replaces it.
    pub(crate) fn owe(
        &mut self,
        ctx: &LoweringContext,
        (position, op, value): (usize, &Operand, &Expression),
        target: &Type,
        watermark: usize,
    ) -> bool {
        let Some(binding) = consumed_binding(ctx, op, value) else {
            return false;
        };
        let binding_ty = variable::canonical_declared_type(
            ctx.type_checker,
            &ctx.body.local_decls[binding.0].ty,
        );
        if !coercion_wraps_in_some(&binding_ty, target) {
            return false;
        }
        self.0.push(OwedWrap {
            position,
            binding,
            read_id: variable::argument_value(value).id,
            target: target.clone(),
            watermark,
            span: value.span,
        });
        true
    }

    /// Wraps each binding owed a wrap by `move`, replacing its operand among
    /// `operands`, once every other operand there that reads the binding or a
    /// place inside it is read out into a temp of its own. A position with no
    /// operand yet is skipped.
    pub(crate) fn settle(self, ctx: &mut LoweringContext, mut operands: Vec<Option<&mut Operand>>) {
        for wrap in self.0 {
            detach_readers(ctx, &mut operands, &wrap);
            if let Some(Some(operand)) = operands.get_mut(wrap.position) {
                **operand = wrap.wrap_by_move(ctx);
            }
        }
    }
}

impl OwedWrap {
    /// `Some(move binding)` in a temp of the operand's optional type: the
    /// binding's reference moves into a temp of its own the wrap reads and
    /// releases, so the optional is its one holder, and the binding ends,
    /// moved, its consumed read ended with it.
    fn wrap_by_move(self, ctx: &mut LoweringContext) -> Operand {
        let OwedWrap {
            binding,
            read_id,
            target,
            watermark,
            span,
            ..
        } = self;
        let binding_ty = ctx.body.local_decls[binding.0].ty.clone();
        let moved = Operand::Move(Place::new(binding));
        let held = spill_to_element_temp(ctx, (moved, binding_ty.clone()), span);
        ctx.push_statement(Statement {
            kind: StatementKind::StorageDead(Place::new(binding), EndCause::Moved),
            span,
        });
        ctx.consumed_reads.insert(read_id, ConsumedRead::Ended);
        let (wrapped, _) = wrap_for_optional_slot(ctx, held, binding_ty, &target, watermark, span);
        wrapped
    }
}

/// The binding of the body's own `op` reads whole, when `value`, the
/// expression it was lowered from, is the site's consumed read of it that no
/// site has ended yet.
fn consumed_binding(ctx: &LoweringContext, op: &Operand, value: &Expression) -> Option<Local> {
    let Operand::Copy(place) = op else {
        return None;
    };
    let binding = place.projection.is_empty().then_some(place.local)?;
    variable::is_pending_own_read(ctx, value, binding).then_some(binding)
}

/// Reads out, each into a temp of its own, the operands among `operands`
/// other than the wrap's own that read its binding or a place inside it, so
/// each sees the binding's value from before the call rather than a binding
/// the wrap has moved out of.
fn detach_readers(
    ctx: &mut LoweringContext,
    operands: &mut [Option<&mut Operand>],
    wrap: &OwedWrap,
) {
    for (position, operand) in operands.iter_mut().enumerate() {
        let Some(operand) = operand else {
            continue;
        };
        let reads_binding = operand
            .place()
            .is_some_and(|place| place.local == wrap.binding);
        if position != wrap.position && reads_binding {
            let ty = operand_value_type(ctx, operand);
            **operand = spill_to_element_temp(ctx, ((**operand).clone(), ty), wrap.span);
        }
    }
}
