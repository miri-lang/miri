// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of `fields_equal` and `fields_hash`, the bodies of the `equals`
//! and `hash` a class implementing `Equatable` or `Hashable` writes none of.
//!
//! A call is lowered where the trait's default is compiled for one class, so
//! its arguments are that class's instances; each field is read where the
//! instance lays it out and compared or hashed at its own type, as `==` and
//! `hash()` compare and hash it anywhere else.

use super::structural_equality::emit_class_fields_equality;
use super::structural_hash::emit_class_fields_hash;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::field_intrinsic::FieldIntrinsic;
use crate::ast::types::Type;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::sequencing::lower_operand;
use crate::mir::{Operand, Place, Rvalue, Statement, StatementKind};
use crate::type_checker::CalleeKind;

/// The field intrinsic a call to `callee` lowers to: the name must resolve,
/// where it is written, to a declaration made `intrinsic` and carrying one of
/// the names [`FieldIntrinsic`] lists.
pub(crate) fn field_intrinsic_callee(
    ctx: &LoweringContext<'_>,
    callee: &Expression,
) -> Option<FieldIntrinsic> {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return None;
    };
    (ctx.callee_kind(callee) == CalleeKind::Intrinsic)
        .then(|| {
            FieldIntrinsic::from_name(ctx.type_checker.intrinsic_name(callee.id).unwrap_or(name))
        })
        .flatten()
}

/// Lower a call to a field intrinsic into `dest`, or a fresh temporary.
pub(crate) fn lower_field_intrinsic(
    ctx: &mut LoweringContext,
    expr: &Expression,
    intrinsic: FieldIntrinsic,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let span = expr.span;
    let (class_ty, operands) = lowered_arguments(ctx, args, span)?;
    let verdict = match (intrinsic, operands.as_slice()) {
        (FieldIntrinsic::FieldsEqual, [left, right]) => {
            emit_class_fields_equality(ctx, span, &class_ty, (left.clone(), right.clone()))?
        }
        (FieldIntrinsic::FieldsHash, [value]) => {
            emit_class_fields_hash(ctx, span, &class_ty, value.clone())?
        }
        (FieldIntrinsic::FieldsEqual | FieldIntrinsic::FieldsHash, _) => {
            return Err(LoweringError::unsupported_expression(
                format!("a field intrinsic called with {} arguments", operands.len()),
                span,
            ))
        }
    };
    let Some(dest) = dest else {
        return Ok(Operand::Copy(Place::new(verdict)));
    };
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(
            dest.clone(),
            Rvalue::Use(Operand::Copy(Place::new(verdict))),
        ),
        span,
    });
    Ok(Operand::Copy(dest))
}

/// The class the call's body is compiled for, and each argument lowered in
/// the order it is written.
fn lowered_arguments(
    ctx: &mut LoweringContext,
    args: &[Expression],
    span: Span,
) -> Result<(Type, Vec<Operand>), LoweringError> {
    let Some(class_ty) = ctx.self_type.clone() else {
        return Err(LoweringError::unsupported_expression(
            "a field intrinsic is called only from a class's equals or hash".to_string(),
            span,
        ));
    };
    let operands = args
        .iter()
        .map(|arg| lower_operand(ctx, arg))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((class_ty, operands))
}
