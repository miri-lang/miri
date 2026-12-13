// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::error::lowering::LoweringError;
use crate::mir::{Discriminant, Operand, Place, Terminator, TerminatorKind};

use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::expression::lower_expression;

pub(crate) fn lower_conditional_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Conditional(then_expr, cond_expr, else_expr_opt, if_type) = &expr.node
    else {
        unreachable!()
    };
    // Inline if/unless expression: `value if condition else other`
    // then_expr is returned if condition is true (or false for unless)

    // Use dest if provided (DPS), otherwise create a temp
    let result_local = if let Some(ref dest_place) = dest {
        dest_place.local
    } else {
        let result_ty = ctx.resolved_type(expr);
        crate::mir::lowering::fresh_value_slots::branch_value_holder(ctx, result_ty, expr)
    };

    // Evaluate condition first
    let cond_op = lower_expression(ctx, cond_expr, None)?;

    let then_bb = ctx.new_basic_block();
    let else_bb = ctx.new_basic_block();
    let join_bb = ctx.new_basic_block();

    emit_conditional_switch(ctx, cond_op, if_type, then_bb, else_bb, cond_expr.span);

    ctx.set_current_block(then_bb);
    emit_conditional_branch_value(ctx, then_expr, result_local)?;
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: join_bb },
        then_expr.span,
    ));

    ctx.set_current_block(else_bb);
    if let Some(else_expr) = else_expr_opt {
        emit_conditional_branch_value(ctx, else_expr, result_local)?;
    }
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: join_bb },
        expr.span,
    ));

    ctx.set_current_block(join_bb);
    Ok(Operand::Copy(Place::new(result_local)))
}

/// Emit the `SwitchInt` selecting the then/else block. For `unless` the
/// true/false targets are swapped.
fn emit_conditional_switch(
    ctx: &mut LoweringContext,
    cond_op: Operand,
    if_type: &crate::ast::statement::IfStatementType,
    then_bb: crate::mir::BasicBlock,
    else_bb: crate::mir::BasicBlock,
    cond_span: crate::error::syntax::Span,
) {
    let (true_target, false_target) = match if_type {
        crate::ast::statement::IfStatementType::If => (then_bb, else_bb),
        crate::ast::statement::IfStatementType::Unless => (else_bb, then_bb),
    };
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: cond_op,
            targets: vec![(Discriminant::bool_true(), true_target)],
            otherwise: false_target,
        },
        cond_span,
    ));
}

/// Lower a conditional branch value into `result_local`, as a store of the
/// branch's value alone would write it
/// ([`crate::mir::lowering::variable::store_branch_value`]). Does not emit
/// the branch's terminator.
pub(super) fn emit_conditional_branch_value(
    ctx: &mut LoweringContext,
    branch_expr: &Expression,
    result_local: crate::mir::Local,
) -> Result<(), LoweringError> {
    crate::mir::lowering::variable::store_branch_value(
        ctx,
        result_local,
        branch_expr,
        branch_expr.span,
    )
}
