// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `==`, `!=` and `x.equals(y)` on class instances, and the `hash` a value
//! held at a class runs.
//!
//! A value held at a class may be an instance of any class below it, so the
//! comparison is chosen from the static types of both operands
//! ([`checks_runtime_class`]). Two values held at one class no class extends
//! are instances of that class, and its `equals` is called directly. Any
//! other pair compares the two runtime classes first, and only when they are
//! one runs the receiver's runtime class's `equals`: through its vtable slot
//! when a class below the receiver's overrides it, directly otherwise, as a
//! call written on the receiver reaches it ([`emit_held_receiver_method_call`]).
//!
//! `x.equals(y)` written on a class whose `equals` is the equality `==` runs
//! is exactly `x == y`; `super.equals(y)` names the base's body and is
//! called directly. A value held at a class other classes extend hashes by
//! its runtime class's `hash`, which needs no class check: two values `==`
//! calls equal are of one class already.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{Type, TypeKind, EQUALS_METHOD_NAME, HASH_METHOD_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::dispatch::emit_direct_call_drops;
use crate::mir::lowering::method_dispatch::{
    emit_held_receiver_method_call, HeldReceiverCall, MethodArguments,
};
use crate::mir::lowering::sequencing::lower_operand;
use crate::mir::lowering::variable::argument_value;
use crate::mir::place_type::PlaceTypes;
use crate::mir::{
    BasicBlock, Discriminant, Local, Operand, Place, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use crate::type_checker::class_equality::{
    class_equality_dispatch_of, ClassEquality, ClassEqualityDispatch,
};
use crate::type_checker::context::TypeDefinition;

use super::binary_expr::end_consumed_operands;
use super::structural_equality::{assign_bool, negated_unless_equal};

/// Whether `==` on two values held at `ty` compares their runtime classes
/// first: `ty` is a class other classes extend
/// ([`ClassEqualityDispatch::ByRuntimeClass`]).
pub(crate) fn compares_by_runtime_class(ctx: &LoweringContext, ty: &Type) -> bool {
    class_equality_dispatch_of(ty, ctx.type_checker.type_definitions())
        == ClassEqualityDispatch::ByRuntimeClass
}

/// Whether `==` or `equals` with a receiver held at `receiver_ty` and an
/// argument held at `argument_ty` compares the two runtime classes before it
/// runs an `equals`: every pair of class values but two held at one class no
/// class extends, and one held at a class that extends none, whose argument
/// can only be held at that class too. An argument whose type cannot be read
/// is compared.
pub(crate) fn checks_runtime_class(
    ctx: &LoweringContext,
    receiver_ty: &Type,
    argument_ty: Option<&Type>,
) -> bool {
    let TypeKind::Custom(receiver, _) = &receiver_ty.kind else {
        return false;
    };
    let Some(TypeDefinition::Class(class)) = ctx.type_checker.type_definitions().get(receiver)
    else {
        return false;
    };
    if compares_by_runtime_class(ctx, receiver_ty) {
        return true;
    }
    let is_one_class = argument_ty.is_some_and(
        |argument| matches!(&argument.kind, TypeKind::Custom(name, _) if name == receiver),
    );
    class.base_class.is_some() && !is_one_class
}

/// The argument of `obj.equals(argument)` written on a class whose `equals`
/// is the equality `==` runs, when the call compares the two runtime classes
/// as `obj == argument` does ([`checks_runtime_class`]); `None` for any other
/// call, which is lowered as the method call it is. `super.equals(..)` names
/// the base's body and is called directly.
pub(crate) fn runtime_class_equals_argument<'a>(
    ctx: &LoweringContext,
    obj: &Expression,
    (obj_ty, method_name): (&Type, &str),
    args: MethodArguments<'a>,
) -> Option<&'a Expression> {
    let [argument] = args.written else {
        return None;
    };
    let TypeKind::Custom(class, _) = &obj_ty.kind else {
        return None;
    };
    let is_equality = method_name == EQUALS_METHOD_NAME
        && args.lowered.is_empty()
        && !matches!(obj.node, ExpressionKind::Super)
        && ctx.type_checker.class_equality(class) != ClassEquality::Absent;
    if !is_equality {
        return None;
    }
    let argument_ty = ctx.recorded_type(argument_value(argument).id);
    checks_runtime_class(ctx, obj_ty, argument_ty.as_ref()).then_some(argument)
}

/// Whether `==` on a receiver held at `receiver_ty` and the operand `rhs`
/// compares the two runtime classes first ([`checks_runtime_class`]), the
/// operand's type read from where it is held.
pub(crate) fn checks_operands_runtime_class(
    ctx: &LoweringContext,
    receiver_ty: &Type,
    rhs: &Operand,
) -> bool {
    let argument_ty = operand_static_type(ctx, rhs);
    checks_runtime_class(ctx, receiver_ty, argument_ty.as_ref())
}

/// `receiver.equals(argument)` written on a value held at `receiver_ty`
/// that compares the two runtime classes first: the comparison
/// `receiver == argument` makes, with the operands lowered in written order
/// and every binding the comparison consumed ended after it.
pub(crate) fn lower_written_class_equals(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    (receiver, argument): (&Expression, &Expression),
    span: Span,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let arg_watermark = ctx.body.local_decls.len();
    let lhs_op = lower_operand(ctx, receiver)?;
    let rhs_op = lower_operand(ctx, argument_value(argument))?;
    let compared = ComparedOperands {
        operands: (lhs_op, rhs_op),
        dest,
        arg_watermark,
    };
    let verdict = lower_class_equality_operator(ctx, receiver_ty, compared, true, span)?;
    end_consumed_operands(ctx, (receiver, argument), span)?;
    Ok(verdict)
}

/// The two operands of a class comparison, where its verdict lands, and the
/// first local their lowering made: a temporary at or past it is the
/// comparison's own, released once it has read it.
pub(crate) struct ComparedOperands {
    pub operands: (Operand, Operand),
    pub dest: Option<Place>,
    pub arg_watermark: usize,
}

/// The static type of the value `operand` reads, at the body's
/// instantiation; `None` where it cannot be read.
fn operand_static_type(ctx: &LoweringContext, operand: &Operand) -> Option<Type> {
    let ty = PlaceTypes::of(&ctx.body).operand_type(operand)?;
    Some(crate::mir::lowering::apply_generic_sub(
        &ty,
        &ctx.generic_subs,
    ))
}

/// `lhs == rhs`, or `!=` when `is_eq` is false, on a receiver held at
/// `receiver_ty`, comparing the two runtime classes first
/// ([`emit_class_equality`]), landing in `compared.dest` when it names a
/// place. The operands are lent to the comparison, and every temporary they
/// were lowered into is released once it has read them.
pub(crate) fn lower_class_equality_operator(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    compared: ComparedOperands,
    is_eq: bool,
    span: Span,
) -> Result<Operand, LoweringError> {
    let (lhs_op, rhs_op) = compared.operands;
    let arg_locals: Vec<Local> = [&lhs_op, &rhs_op]
        .into_iter()
        .filter_map(|operand| operand.place().map(|place| place.local))
        .collect();
    let verdict = emit_class_equality(ctx, span, receiver_ty, (lhs_op, rhs_op), is_eq)?;
    emit_direct_call_drops(ctx, &arg_locals, compared.arg_watermark, &[verdict], span);
    let Some(dest) = compared.dest else {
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

/// `lhs == rhs`, or `!=` when `is_eq` is false, with `lhs` held at
/// `receiver_ty`: false when the two are instances of different runtime
/// classes, else the verdict of the receiver's runtime class's `equals`,
/// reached as a call written on the receiver reaches it.
///
/// ```text
/// same = same_class(lhs, rhs)
/// switch same -> [true: verdict = equals(lhs, rhs)] [false: verdict = false]
/// ```
///
/// Both operands are lent to the call: the caller keeps and releases its own.
pub(crate) fn emit_class_equality(
    ctx: &mut LoweringContext,
    span: Span,
    receiver_ty: &Type,
    (lhs_op, rhs_op): (Operand, Operand),
    is_eq: bool,
) -> Result<Local, LoweringError> {
    let lhs = compared_instance(&lhs_op, receiver_ty, span)?;
    let rhs = compared_instance(&rhs_op, receiver_ty, span)?;
    let verdict = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let final_bb = branch_on_same_class(ctx, (&lhs, &rhs), verdict, span);
    let call = HeldReceiverCall {
        receiver_ty,
        method_name: EQUALS_METHOD_NAME,
        args: vec![Operand::Copy(lhs), Operand::Copy(rhs)],
        written_receiver: None,
    };
    emit_held_receiver_method_call(ctx, call, &Place::new(verdict), span)?;
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: final_bb },
        span,
    ));
    ctx.set_current_block(final_bb);
    Ok(negated_unless_equal(ctx, verdict, is_eq, span))
}

/// Emits `same = same_class(lhs, rhs)` and a switch on it. The false edge
/// writes `false` into `verdict` and goes to the block returned, where the
/// comparison ends; the true edge is left the current block, for the caller
/// to run the `equals` in before it goes there too.
fn branch_on_same_class(
    ctx: &mut LoweringContext,
    (lhs, rhs): (&Place, &Place),
    verdict: Local,
    span: Span,
) -> BasicBlock {
    let same = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(
            Place::new(same),
            Rvalue::SameClass(lhs.clone(), rhs.clone()),
        ),
        span,
    });
    let (call_bb, differ_bb, final_bb) = (
        ctx.new_basic_block(),
        ctx.new_basic_block(),
        ctx.new_basic_block(),
    );
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(same)),
            targets: vec![(Discriminant::bool_true(), call_bb)],
            otherwise: differ_bb,
        },
        span,
    ));
    ctx.set_current_block(differ_bb);
    assign_bool(ctx, verdict, false, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: final_bb },
        span,
    ));
    ctx.set_current_block(call_bb);
    final_bb
}

/// The place holding the class instance `operand` reads, which a runtime
/// class comparison reads the class word of.
fn compared_instance(
    operand: &Operand,
    receiver_ty: &Type,
    span: Span,
) -> Result<Place, LoweringError> {
    operand.place().cloned().ok_or_else(|| {
        LoweringError::internal(
            DiagnosticCode::CgInternalCodegenError,
            format!("`==` on `{receiver_ty}` compares an operand held in no place: {operand}"),
            span,
        )
    })
}

/// The hash of `value`, held at `receiver_ty`, a class other classes
/// extend: the `hash` of its runtime class, reached as a call written on the
/// value reaches it, as `==` on it reaches the runtime class's `equals`. The
/// runtime class is not mixed in: two values `==` calls equal are of one
/// class already.
///
/// The value is lent to the call: the caller keeps and releases its own.
pub(crate) fn emit_runtime_class_hash(
    ctx: &mut LoweringContext,
    span: Span,
    receiver_ty: &Type,
    value: Operand,
) -> Result<Local, LoweringError> {
    let hash = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    let call = HeldReceiverCall {
        receiver_ty,
        method_name: HASH_METHOD_NAME,
        args: vec![value],
        written_receiver: None,
    };
    emit_held_receiver_method_call(ctx, call, &Place::new(hash), span)?;
    Ok(hash)
}
