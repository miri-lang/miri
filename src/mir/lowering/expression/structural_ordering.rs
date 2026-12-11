// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR-level lowering of the three-way comparison of two values of a type
//! that orders, at whatever depth a tuple nests it.
//!
//! The type checker says how a type orders (`TypeChecker::ordering_of`), and
//! this module follows that answer: a number or a `bool` is compared by the
//! machine, a string or a class through the `compare` its `Comparable`
//! implementation supplies, and a tuple element by element. Each answer is
//! `-1`, `0` or `1`. The four ordering operators, a tuple's derived
//! `compare`, range membership and the comparator a list sorts tuples by all
//! read this one answer, so they cannot disagree about which tuple sorts
//! first.

use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::{
    Discriminant, Local, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind,
    Terminator, TerminatorKind,
};
use crate::type_checker::ValueOrdering;

use super::binary_expr::{
    emit_machine_three_way, lower_compare_value, unordered_operand, zero_operand,
};
use super::structural_equality::{materialize_field, tuple_element_types};

/// Emit the three-way comparison of `lhs_op` and `rhs_op`, two values of
/// `ty`, into a fresh `int` local: `-1` when the left sorts first, `1` when
/// the right does, and `0` when neither does (a NaN ties with everything).
///
/// Neither operand is released: the caller owns them.
pub(crate) fn emit_three_way_ordering(
    ctx: &mut LoweringContext,
    ty: &Type,
    (lhs_op, rhs_op): (Operand, Operand),
    span: Span,
) -> Result<Local, LoweringError> {
    match ctx.type_checker.ordering_of(ty) {
        Some(ValueOrdering::Machine) => Ok(machine_order(ctx, (lhs_op, rhs_op), span)),
        Some(ValueOrdering::Method) => {
            // The call's watermark sits above both operands, so it releases
            // none of them.
            let watermark = ctx.body.local_decls.len();
            let compared = lower_compare_value(ctx, ty, (lhs_op, rhs_op), span, watermark)?;
            // A class's `compare` may answer any negative or positive number;
            // its sign is the order.
            Ok(machine_order(ctx, (compared, zero_operand(span)), span))
        }
        Some(ValueOrdering::Lexicographic) => {
            let TypeKind::Tuple(elements) = &ty.kind else {
                return Err(unordered_operand(ty, span));
            };
            let element_types = tuple_element_types(elements);
            emit_tuple_order(ctx, &element_types, (lhs_op, rhs_op), span)
        }
        Some(ValueOrdering::Deferred) | None => Err(unordered_operand(ty, span)),
    }
}

/// The machine's three-way comparison of two values of one type, in a fresh
/// `int` local.
fn machine_order(ctx: &mut LoweringContext, operands: (Operand, Operand), span: Span) -> Local {
    let order = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    emit_machine_three_way(ctx, operands, span, Some(Place::new(order)));
    order
}

/// Emit the order of two tuples whose elements have `element_types`: each
/// pair of elements is compared in turn, and the first pair that does not
/// tie is the answer. Later elements are read only when every earlier pair
/// tied, so a `compare` they would call runs only then.
fn emit_tuple_order(
    ctx: &mut LoweringContext,
    element_types: &[Type],
    (lhs_op, rhs_op): (Operand, Operand),
    span: Span,
) -> Result<Local, LoweringError> {
    let lhs_place = crate::mir::lowering::helpers::ensure_place(ctx, lhs_op, span);
    let rhs_place = crate::mir::lowering::helpers::ensure_place(ctx, rhs_op, span);
    let order = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    assign_int(ctx, order, zero_operand(span), span);
    let decided = ctx.new_basic_block();
    for (index, element_ty) in element_types.iter().enumerate() {
        let element_order =
            emit_element_order(ctx, (&lhs_place, &rhs_place), (index, element_ty), span)?;
        assign_int(ctx, order, Operand::Copy(Place::new(element_order)), span);
        let tied = ctx.new_basic_block();
        ctx.set_terminator(Terminator::new(
            TerminatorKind::SwitchInt {
                discr: Operand::Copy(Place::new(element_order)),
                targets: vec![(Discriminant::new(0), tied)],
                otherwise: decided,
            },
            span,
        ));
        ctx.set_current_block(tied);
    }
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: decided },
        span,
    ));
    ctx.set_current_block(decided);
    Ok(order)
}

/// The order of the elements at `index` of the two tuples at `lhs_place` and
/// `rhs_place`, each read at `element_ty`.
fn emit_element_order(
    ctx: &mut LoweringContext,
    (lhs_place, rhs_place): (&Place, &Place),
    (index, element_ty): (usize, &Type),
    span: Span,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let field = PlaceElem::Field(index);
    let lhs_element = materialize_field(ctx, lhs_place, field.clone(), element_ty, span);
    let rhs_element = materialize_field(ctx, rhs_place, field, element_ty, span);
    let order = emit_three_way_ordering(
        ctx,
        element_ty,
        (
            Operand::Copy(Place::new(lhs_element)),
            Operand::Copy(Place::new(rhs_element)),
        ),
        span,
    )?;
    // Each element read holds a reference of its own and is made only on the
    // path that reaches this element, so it is released here, on that path,
    // as an element `==` compares is.
    ctx.emit_temp_drop(lhs_element, watermark, span);
    ctx.emit_temp_drop(rhs_element, watermark, span);
    Ok(order)
}

/// Assign `value` to the `int` local `target`.
fn assign_int(ctx: &mut LoweringContext, target: Local, value: Operand, span: Span) {
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(target), Rvalue::Use(value)),
        span,
    });
}
