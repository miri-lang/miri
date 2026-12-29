// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::implicit_methods::MEMBERSHIP_METHOD_NAME;
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind, EQUALS_METHOD_NAME};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::symbol::Symbol;
use crate::mir::{
    ArgMode, BinOp, Constant, Local, MathIntrinsic, Operand, Place, Rvalue,
    StatementKind as MirStatementKind, Terminator, TerminatorKind, UnOp,
};
use crate::runtime_fns::rt;

use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::dispatch::emit_call_terminator;
use crate::mir::lowering::dispatch::{conform_lookup_operand, conform_operand_to_slot};
use crate::mir::lowering::helpers::resolve_type;
use crate::mir::lowering::kept_parameters::{
    hand_over_kept_arguments, release_after_kept_call, KeptCall,
};
use crate::mir::lowering::loops::{
    lower_compared_range_membership, lower_range_membership, range_value_element, MembershipTypes,
};
use crate::mir::lowering::method_dispatch::{
    emit_slot_call_terminator, lend_restored_receiver, lower_method_call_with,
    operator_call_convention, operator_method_callee, resolve_inherited_method, restored_receiver,
    slot_callee, MethodArguments, SlotCall, SlotCallee,
};
use crate::mir::lowering::sequencing::lower_operand;
use crate::type_checker::context::{MethodInfo, TypeDefinition};
use crate::type_checker::{named_class, ValueOrdering};

use super::class_equality::{
    checks_operands_runtime_class, lower_class_equality_operator, ComparedOperands,
};

#[allow(clippy::too_many_arguments)]
fn try_lower_binary_trait_method(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    lhs_op: Operand,
    rhs_op: Operand,
    expr: &Expression,
    dest: Option<Place>,
    op: &crate::ast::operator::BinaryOp,
    arg_watermark: usize,
) -> Result<Option<Operand>, LoweringError> {
    let Some(receiver_ty) = binary_trait_receiver_type(ctx, lhs) else {
        return Ok(None);
    };
    let ExpressionKind::Binary(_, _, rhs) = &expr.node else {
        return Ok(None);
    };
    let operands = OperatorOperands {
        lhs_op,
        rhs_op,
        written: Some((lhs, rhs)),
    };
    let lowered = try_lower_operator_trait_call(
        ctx,
        &receiver_ty,
        op,
        operands,
        expr.span,
        dest,
        arg_watermark,
    )?;
    if lowered.is_some() {
        end_consumed_operands(ctx, (lhs, rhs), expr.span)?;
    }
    Ok(lowered)
}

/// End every binding the operator `lhs op rhs` consumed that the call did
/// not take over by `move`, where the operator consumed it, as a written
/// call ends its consumed arguments.
pub(super) fn end_consumed_operands(
    ctx: &mut LoweringContext,
    (lhs, rhs): (&Expression, &Expression),
    span: Span,
) -> Result<(), LoweringError> {
    let operands = std::slice::from_ref(rhs);
    for (_, local) in
        crate::mir::lowering::variable::consumed_operand_locals(ctx, Some(lhs), operands)?
    {
        crate::mir::lowering::variable::end_consumed_binding(ctx, local, span);
    }
    Ok(())
}

/// The two values an operator is applied to.
pub(crate) struct OperatorOperands<'e> {
    pub lhs_op: Operand,
    pub rhs_op: Operand,
    /// The operands as the program wrote them, the left one the call's
    /// receiver, whose bindings the call may consume — a compound
    /// assignment's target and value among them; `None` for a comparison the
    /// compiler makes on values already held — a parameter guard's, a
    /// pattern's, a range membership's, an ordering of aggregates — which
    /// calls only `equals` or `compare`. A container calls those on elements
    /// it only lends, so the type checker refuses either one keeping what it
    /// is handed where it is declared, and such a call hands over nothing.
    pub written: Option<(&'e Expression, &'e Expression)>,
}

/// Lower `op` as a call to the trait method the type of `receiver_ty` defines
/// for it, or None when the operator has no trait method or the type does not
/// define it.
///
/// Both spellings of an operator reach this: the binary expression an author
/// writes, and the comparison a parameter guard emits against the parameter.
/// Routing them through one function is what keeps a guard on a `String` from
/// comparing addresses while the same comparison in the body compares content.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_lower_operator_trait_call(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    op: &crate::ast::operator::BinaryOp,
    operands: OperatorOperands,
    span: Span,
    dest: Option<Place>,
    arg_watermark: usize,
) -> Result<Option<Operand>, LoweringError> {
    let Some(method) = binary_op_trait_method(op) else {
        return Ok(None);
    };
    lower_operator_method_call(
        ctx,
        receiver_ty,
        method,
        operands,
        span,
        dest,
        arg_watermark,
    )
}

/// `lhs.compare(rhs)` on values of `receiver_ty`, a type ordering through the
/// `compare` its `Comparable` implementation supplies, made the way `<`
/// written in the source makes it: the `int` it returns. A temp an operand
/// was lowered into at or above `arg_watermark` is released once the call
/// has read it.
pub(crate) fn lower_compare_value(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    (lhs_op, rhs_op): (Operand, Operand),
    span: Span,
    arg_watermark: usize,
) -> Result<Operand, LoweringError> {
    let operands = OperatorOperands {
        lhs_op,
        rhs_op,
        written: None,
    };
    let method = (
        crate::ast::implicit_methods::ORDERING_METHOD_NAME,
        TraitResult::AsReturned,
    );
    lower_operator_method_call(
        ctx,
        receiver_ty,
        method,
        operands,
        span,
        None,
        arg_watermark,
    )?
    .ok_or_else(|| unordered_operand(receiver_ty, span))
}

/// Lower a call to the method `method_name` the type of `receiver_ty`
/// defines, its result read as `result` says, or None when the type does not
/// define it.
#[allow(clippy::too_many_arguments)]
fn lower_operator_method_call(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    (method_name, result): (&'static str, TraitResult),
    operands: OperatorOperands,
    span: Span,
    dest: Option<Place>,
    arg_watermark: usize,
) -> Result<Option<Operand>, LoweringError> {
    let Some(class_name) = named_class(&receiver_ty.kind) else {
        return Ok(None);
    };
    let Some((owner, method)) = operator_method_body(ctx, class_name, method_name) else {
        return Ok(None);
    };
    if method_name == EQUALS_METHOD_NAME
        && checks_operands_runtime_class(ctx, receiver_ty, &operands.rhs_op)
    {
        let is_eq = is_equality_verdict(result, receiver_ty, span)?;
        let compared = ComparedOperands {
            operands: (operands.lhs_op, operands.rhs_op),
            dest,
            arg_watermark,
        };
        return lower_class_equality_operator(ctx, receiver_ty, compared, is_eq, span).map(Some);
    }
    let body = operator_body(ctx, receiver_ty, (class_name, &owner, method_name), &method);
    let call = BinTraitCall {
        operands,
        dest,
        arg_watermark,
    };
    emit_binary_trait_call(ctx, body, result, call, span).map(Some)
}

/// The body an operator calling `method_name`, declared by `owner` as
/// `method`, on a value held at `receiver_ty` of class `class_name` reaches,
/// as a written call of the method on such a value reaches it: through the
/// method's vtable slot when a class below the receiver's overrides it, so
/// the instance's own class answers, and the one body `owner` declares
/// otherwise.
fn operator_body(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    (class_name, owner, method_name): (&str, &str, &str),
    method: &MethodInfo,
) -> OperatorBody {
    let (symbol, return_ty) = operator_method_callee(ctx, receiver_ty, owner, method_name, method);
    if let Some(SlotCallee {
        slot,
        kept,
        arg_types,
    }) = slot_callee(ctx, receiver_ty, (class_name, method_name), method)
    {
        return OperatorBody {
            callee: OperatorCallee::Slot { slot, arg_types },
            return_ty,
            kept,
            restored_receiver: None,
        };
    }
    OperatorBody {
        callee: OperatorCallee::Direct(symbol),
        return_ty,
        kept: operator_call_convention(ctx, receiver_ty, (owner, method_name), method),
        restored_receiver: restored_receiver(ctx, method, receiver_ty, method_name),
    }
}

/// The type of the lhs when it can implement a binary operator trait (`String`
/// or a user `Custom` type), else None.
///
/// The type is read through the active instantiation substitution. A body
/// lowered for one instantiation of a generic class or function reuses the
/// types the type checker recorded once, against the generic parameter; read
/// raw, the operand's type is still that parameter, which names no class and so
/// leaves the operator comparing the two operands' addresses. Outside an
/// instantiated body the substitution is empty and this is the recorded type.
fn binary_trait_receiver_type(ctx: &LoweringContext, lhs: &Expression) -> Option<Type> {
    let receiver = ctx.recorded_type(lhs.id)?;
    named_class(&receiver.kind).is_some().then_some(receiver)
}

/// How the operator reads the value its trait method returned.
enum TraitResult {
    /// The method's result is the operator's result (`+`, `*`, `==`).
    AsReturned,
    /// The operator is the negation of the method's boolean result (`!=`).
    Negated,
    /// The operator compares the method's `int` result against zero, which is
    /// how one `compare` answers all four ordering operators.
    AgainstZero(BinOp),
}

/// The trait method a binary operator dispatches to, as the language names
/// it, and how the operator reads that method's result.
fn binary_op_trait_method(
    op: &crate::ast::operator::BinaryOp,
) -> Option<(&'static str, TraitResult)> {
    use crate::ast::implicit_methods::{operator_method, MethodResultReading};
    let method = operator_method(op)?;
    let result = match method.reading {
        MethodResultReading::AsReturned => TraitResult::AsReturned,
        MethodResultReading::Negated => TraitResult::Negated,
        MethodResultReading::BelowZero => TraitResult::AgainstZero(BinOp::Lt),
        MethodResultReading::AtMostZero => TraitResult::AgainstZero(BinOp::Le),
        MethodResultReading::AboveZero => TraitResult::AgainstZero(BinOp::Gt),
        MethodResultReading::AtLeastZero => TraitResult::AgainstZero(BinOp::Ge),
    };
    Some((method.name, result))
}

/// The symbol owner and declaration of the body answering `method_name` for
/// values of `class_name`, or None when the type has no such method.
///
/// An enum answers with its own method. A class answers with the body a
/// written call to the method reaches, in the order `resolve_method_source`
/// states: its own, the one a class it extends declares, or a default a trait
/// it implements supplies — named the way every other call to that body is.
pub(crate) fn operator_method_body(
    ctx: &LoweringContext,
    class_name: &str,
    method_name: &str,
) -> Option<(String, MethodInfo)> {
    let definitions = ctx.type_checker.type_definitions();
    match definitions.get(class_name) {
        Some(TypeDefinition::Class(_)) => {
            resolve_inherited_method(definitions, class_name, method_name)
        }
        Some(TypeDefinition::Enum(ed)) => ed
            .methods
            .get(method_name)
            .map(|method| (class_name.to_string(), method.clone())),
        Some(
            TypeDefinition::Struct(_)
            | TypeDefinition::Trait(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => None,
    }
}

/// How an operator reaches the body it calls.
enum OperatorCallee {
    /// The one body the symbol names.
    Direct(Symbol),
    /// Through a vtable slot, each parameter passed at its type.
    Slot { slot: usize, arg_types: Vec<Type> },
}

/// The body an operator calls: how it reaches it, what it returns, and the
/// positions it owns, in operand order with the receiver first.
struct OperatorBody {
    callee: OperatorCallee,
    return_ty: Type,
    kept: Vec<bool>,
    /// The receiver's type when the body restores its receiver.
    restored_receiver: Option<Type>,
}

/// The operands + bookkeeping for emitting a binary-operator trait call.
struct BinTraitCall<'e> {
    operands: OperatorOperands<'e>,
    dest: Option<Place>,
    arg_watermark: usize,
}

/// Emit `Class_method(lhs, rhs, alloc?)`, negating the boolean result for `!=`.
fn emit_binary_trait_call(
    ctx: &mut LoweringContext,
    body: OperatorBody,
    result: TraitResult,
    call: BinTraitCall<'_>,
    span: Span,
) -> Result<Operand, LoweringError> {
    let OperatorOperands {
        lhs_op,
        rhs_op,
        written,
    } = call.operands;
    let (args, arg_locals) = build_trait_call_args(ctx, lhs_op, rhs_op);
    let trait_call = TraitCall {
        callee: body.callee,
        args,
        arg_locals,
        kept: &body.kept,
        restored_receiver: body.restored_receiver.as_ref(),
        written,
        arg_watermark: call.arg_watermark,
    };
    let return_ty = body.return_ty;
    let adapt = match result {
        TraitResult::AsReturned => {
            return return_method_call(ctx, trait_call, return_ty, call.dest, span)
        }
        TraitResult::Negated => ResultAdaptation::Negate,
        TraitResult::AgainstZero(bin_op) => ResultAdaptation::CompareToZero(bin_op),
    };
    let adapted = AdaptedCall {
        return_ty,
        adapt,
        dest: call.dest,
    };
    return_adapted_method_call(ctx, trait_call, adapted, span)
}

/// The call an operator makes to the method answering it: the body, its
/// operands, the locals they read, the positions the body owns, and the
/// operands as written.
struct TraitCall<'k> {
    callee: OperatorCallee,
    args: Vec<Operand>,
    arg_locals: Vec<Local>,
    kept: &'k [bool],
    /// The receiver's type when the body restores its receiver
    /// ([`lend_restored_receiver`]).
    restored_receiver: Option<&'k Type>,
    written: Option<(&'k Expression, &'k Expression)>,
    arg_watermark: usize,
}

/// Emits `call` into `destination`, handing the body each operand at a
/// position it owns, as a written call hands its arguments
/// ([`hand_over_kept_arguments`]), then releases every temporary the call did
/// not take over and ends what it did.
fn emit_trait_call(
    ctx: &mut LoweringContext,
    call: TraitCall<'_>,
    destination: Place,
    span: Span,
) -> Result<(), LoweringError> {
    let TraitCall {
        callee,
        mut args,
        arg_locals,
        kept,
        restored_receiver,
        written,
        arg_watermark,
    } = call;
    let (receiver, written_args) = match written {
        Some((lhs, rhs)) => (Some(lhs), std::slice::from_ref(rhs)),
        None => (None, &[][..]),
    };
    let handover = KeptCall {
        span,
        receiver,
        kept,
        args: written_args,
        arg_watermark,
        destination: destination.local,
    };
    let mut arg_modes = Vec::new();
    let handed = hand_over_kept_arguments(ctx, &handover, &mut args, &mut arg_modes)?;
    let lent = match restored_receiver {
        Some(ty) => Some(lend_restored_receiver(
            ctx,
            ty,
            &mut args,
            &mut arg_modes,
            span,
        )?),
        None => None,
    };
    emit_operator_call_terminator(ctx, callee, (args, arg_modes), &destination, span);
    if let Some(lent) = lent {
        lent.finish(ctx, arg_watermark, span);
    }
    release_after_kept_call(ctx, &handover, &arg_locals, &handed, span);
    Ok(())
}

/// Ends the current block in the call to `callee` passing `args` as
/// `arg_modes` says, into `destination`, and continues where it returns.
fn emit_operator_call_terminator(
    ctx: &mut LoweringContext,
    callee: OperatorCallee,
    (args, arg_modes): (Vec<Operand>, Vec<ArgMode>),
    destination: &Place,
    span: Span,
) {
    match callee {
        OperatorCallee::Direct(symbol) => {
            let func = Operand::function(symbol, span);
            let destination = destination.clone();
            emit_call_terminator(ctx, func, args, arg_modes, Vec::new(), destination, span);
        }
        OperatorCallee::Slot { slot, arg_types } => {
            let call = SlotCall {
                slot,
                args,
                arg_modes,
                arg_types: &arg_types,
            };
            emit_slot_call_terminator(ctx, call, destination, span);
        }
    }
}

/// Build `[lhs, rhs, alloc?]` and the list of arg locals (for temp cleanup).
fn build_trait_call_args(
    ctx: &LoweringContext,
    lhs_op: Operand,
    rhs_op: Operand,
) -> (Vec<Operand>, Vec<Local>) {
    let mut call_args = vec![lhs_op, rhs_op];
    if let Some(al) = ctx.allocator_local() {
        call_args.push(Operand::Copy(Place::new(al)));
    }
    let arg_locals: Vec<Local> = call_args.iter().filter_map(operand_local).collect();
    (call_args, arg_locals)
}

/// The local backing a place operand, if any.
fn operand_local(op: &Operand) -> Option<Local> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => Some(p.local),
        _ => None,
    }
}

/// How the operator's result is computed from the value the trait method
/// returned, for the operators that do not return it unchanged.
enum ResultAdaptation {
    /// Logical negation of a boolean result.
    Negate,
    /// Comparison of an `int` result against zero.
    CompareToZero(BinOp),
}

/// The result handling for a trait call whose value the operator adapts.
struct AdaptedCall {
    return_ty: Type,
    adapt: ResultAdaptation,
    dest: Option<Place>,
}

/// Emit the trait call into a temp, then assign the operator's own result from
/// it: `not equals(...)` for `!=`, `compare(...) <op> 0` for the ordering
/// operators.
fn return_adapted_method_call(
    ctx: &mut LoweringContext,
    trait_call: TraitCall<'_>,
    call: AdaptedCall,
    span: Span,
) -> Result<Operand, LoweringError> {
    let method_temp = ctx.push_temp(call.return_ty.clone(), span);
    emit_trait_call(ctx, trait_call, Place::new(method_temp), span)?;

    // The adapted result is a boolean whatever the method returned, so the
    // holding temp is typed from the operator rather than from the method.
    let result_ty = match call.adapt {
        ResultAdaptation::Negate => call.return_ty,
        ResultAdaptation::CompareToZero(_) => Type::new(TypeKind::Boolean, span),
    };
    let (target, ret_op) = if let Some(d) = call.dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(result_ty, span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };
    let method_result = Operand::Copy(Place::new(method_temp));
    let rvalue = match call.adapt {
        ResultAdaptation::Negate => Rvalue::UnaryOp(UnOp::Not, Box::new(method_result)),
        ResultAdaptation::CompareToZero(bin_op) => Rvalue::BinaryOp(
            bin_op,
            Box::new(method_result),
            Box::new(zero_operand(span)),
        ),
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(target, rvalue),
        span,
    });
    Ok(ret_op)
}

/// The integer zero an ordering result is compared against.
pub(crate) fn zero_operand(span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Int, span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I64(0)),
    }))
}

/// Emit the trait call into `dest`, or a temp of the method's return type,
/// whose value is the operator's.
fn return_method_call(
    ctx: &mut LoweringContext,
    trait_call: TraitCall<'_>,
    return_ty: Type,
    dest: Option<Place>,
    span: Span,
) -> Result<Operand, LoweringError> {
    let (destination, ret_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(return_ty, span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };
    emit_trait_call(ctx, trait_call, destination, span)?;
    Ok(ret_op)
}

/// The runtime membership test for the collection `rhs`, read at the
/// instantiation a generic body is lowered for: a set's or a map's. `None` for
/// a list or an array, whose membership test is its own `contains` method.
fn runtime_contains_fn(ctx: &LoweringContext, rhs: &Expression) -> Option<&'static str> {
    let Some(TypeKind::Custom(name, _)) = ctx.recorded_type(rhs.id).map(|t| t.kind) else {
        return None;
    };
    match BuiltinCollectionKind::from_name(&name)? {
        BuiltinCollectionKind::Set => Some(rt::SET_CONTAINS),
        BuiltinCollectionKind::Map => Some(rt::MAP_CONTAINS_KEY),
        BuiltinCollectionKind::List | BuiltinCollectionKind::Array => None,
    }
}

/// Lowers `lhs in rhs` on a list, an array or a string as the call
/// `rhs.contains(lhs)`, through the method dispatch a written call takes, so
/// the elements are compared by the `equals` the instantiation answers.
///
/// The left side is evaluated first, as every operator's is, though the call
/// evaluates its receiver before its arguments: `lhs` is lowered here and
/// handed to the call already lowered, and a temporary it was lowered into is
/// released once the call has answered.
fn lower_sequence_membership(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let lhs_watermark = ctx.body.local_decls.len();
    let lhs_op = lower_operand(ctx, lhs)?;
    let method = Expression {
        id: expr.id,
        node: ExpressionKind::Identifier(MEMBERSHIP_METHOD_NAME.to_string(), None),
        span: expr.span,
    };
    let arguments = MethodArguments {
        written: std::slice::from_ref(lhs),
        lowered: std::slice::from_ref(&lhs_op),
    };
    let call = lower_method_call_with(ctx, (&expr.span, expr.id), rhs, &method, arguments, dest)?;
    let call = call.ok_or_else(|| {
        LoweringError::unsupported_expression(
            format!("`in` on a collection without a `{MEMBERSHIP_METHOD_NAME}` method"),
            expr.span,
        )
    })?;
    release_membership_operand(ctx, &lhs_op, lhs_watermark, expr.span);
    Ok(call)
}

/// Releases the temporary the left side of `in` was lowered into, once the
/// membership test has answered.
///
/// Every membership test borrows the value it looks for, so a value built for
/// the test (`f"k{i}" in seen`) is owned by nobody else and is released here.
/// A named binding or a place read in place is left to its owner.
pub(crate) fn release_membership_operand(
    ctx: &mut LoweringContext,
    op: &Operand,
    watermark: usize,
    span: Span,
) {
    if let Operand::Copy(place) | Operand::Move(place) = op {
        if place.projection.is_empty() {
            ctx.emit_temp_drop(place.local, watermark, span);
        }
    }
}

/// Lowers `lhs in rhs` on a range of numbers. The left side is evaluated
/// first and converted to the type it is compared with the bounds at — the
/// type holding both it and the range's element, as `>=` and `<` compare
/// them; the range then answers by its bounds.
fn lower_range_membership_expr(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    rhs: &Expression,
    element_ty: Type,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let lhs_op = lower_operand(ctx, lhs)?;
    let lhs_ty = ctx.resolved_type(lhs);
    let compared = crate::ast::types::common_numeric_type(&lhs_ty.kind, &element_ty.kind)
        .map_or_else(|| element_ty.clone(), |kind| Type::new(kind, expr.span));
    let (value, _) = conform_operand_to_slot(ctx, lhs_op, lhs_ty, &compared, expr.span);
    let types = MembershipTypes {
        element: element_ty,
        compared,
    };
    let holds = lower_range_membership(ctx, value, rhs, types, &expr.span)?;
    let held = Operand::Copy(Place::new(holds));
    let Some(d) = dest else {
        return Ok(held);
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(held)),
        span: expr.span,
    });
    Ok(Operand::Copy(d))
}

/// Lowers `lhs in rhs` on a range of `element_ty`, by the ordering its
/// element type has: the machine's comparisons, or the `compare` its
/// `Comparable` implementation supplies.
fn lower_range_membership_by_ordering(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    rhs: &Expression,
    element_ty: Type,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    match ctx.type_checker.ordering_of(&element_ty) {
        Some(ValueOrdering::Machine) => {
            lower_range_membership_expr(ctx, lhs, rhs, element_ty, expr, dest)
        }
        Some(ValueOrdering::Method | ValueOrdering::Lexicographic) => {
            let holds = lower_compared_range_membership(ctx, lhs, rhs, element_ty, &expr.span)?;
            Ok(deliver_comparison(ctx, holds, dest, expr.span))
        }
        Some(ValueOrdering::Deferred) | None => Err(unordered_operand(&element_ty, expr.span)),
    }
}

/// `lhs op rhs` for the ordering operator `op` over a left operand of
/// `lhs_ty`, a type that orders through the `compare` its `Comparable`
/// implementation supplies: the call to that `compare`, made the way `<`
/// written in the source makes it, read against zero. A temp an operand was
/// lowered into at or above `arg_watermark` is released once the call has
/// read it. Any other type is an internal error: the range membership this
/// serves lowers a type the machine orders through its own comparisons.
///
/// The `compare` is called directly, and it is the one every runtime class
/// held at `lhs_ty` runs: a class below the one implementing `Comparable`
/// cannot declare its own (the type checker refuses it), so no class below
/// `lhs_ty` overrides it, and a written `a.compare(b)` names the same body.
// TODO: written `<` decides between the `compare` call and the machine
// comparison through `try_lower_binary_trait_method`, which asks whether the
// type names a class rather than how the type checker says it orders; both
// should key on `ordering_of`, so the two cannot disagree about a type.
pub(crate) fn lower_compare_call(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    (lhs_op, lhs_ty): (Operand, &Type),
    rhs_op: Operand,
    (span, arg_watermark): (Span, usize),
) -> Result<Operand, LoweringError> {
    match ctx.type_checker.ordering_of(lhs_ty) {
        Some(ValueOrdering::Method) => {
            let operands = OperatorOperands {
                lhs_op,
                rhs_op,
                written: None,
            };
            try_lower_operator_trait_call(ctx, lhs_ty, op, operands, span, None, arg_watermark)?
                .ok_or_else(|| unordered_operand(lhs_ty, span))
        }
        Some(ValueOrdering::Lexicographic) => {
            let order = super::structural_ordering::emit_three_way_ordering(
                ctx,
                lhs_ty,
                (lhs_op, rhs_op),
                span,
            )?;
            let verdict = read_against_zero(ctx, op, order, span)?;
            Ok(Operand::Copy(Place::new(verdict)))
        }
        Some(ValueOrdering::Machine | ValueOrdering::Deferred) | None => {
            Err(unordered_operand(lhs_ty, span))
        }
    }
}

/// Whether an `equals` call answering `result` is `==` (true) or `!=`
/// (false); an `equals` read against zero is a fault of the operator table,
/// which pairs `equals` only with those two.
fn is_equality_verdict(
    result: TraitResult,
    receiver_ty: &Type,
    span: Span,
) -> Result<bool, LoweringError> {
    match result {
        TraitResult::AsReturned => Ok(true),
        TraitResult::Negated => Ok(false),
        TraitResult::AgainstZero(op) => Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
            format!(
                "`{op:?}` on `{receiver_ty}` reached lowering as an `equals` read against zero"
            ),
            span,
        )),
    }
}

/// The internal error raised when lowering is asked to call `compare` on
/// values of `ty`, a type the type checker does not order through one.
pub(super) fn unordered_operand(ty: &Type, span: Span) -> LoweringError {
    LoweringError::internal(
        crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
        format!("values of `{ty}` reached lowering to be ordered, but `{ty}` has no ordering"),
        span,
    )
}

fn lower_in_operator(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    rhs: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if let Some(element_ty) = range_value_element(ctx, rhs) {
        return lower_range_membership_by_ordering(ctx, lhs, rhs, element_ty, expr, dest);
    }
    let Some(fn_name) = runtime_contains_fn(ctx, rhs) else {
        return lower_sequence_membership(ctx, lhs, rhs, expr, dest);
    };
    let lhs_watermark = ctx.body.local_decls.len();
    let lhs_op = lower_operand(ctx, lhs)?;
    let rhs_watermark = ctx.body.local_decls.len();
    let rhs_op = lower_operand(ctx, rhs)?;
    let looked_up = lhs_op.clone();

    let lhs_op = conform_lookup_operand(ctx, lhs_op, lhs, rhs);

    let result_ty = Type::new(TypeKind::Boolean, expr.span);
    let (destination, ret_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(result_ty, expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };

    let contains_fn = ctx.declared_runtime_operand(fn_name, expr.span)?;

    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: contains_fn,
            args: vec![rhs_op.clone(), lhs_op], // (collection, element)
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination,
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);
    // The lookup borrows the collection, so one built for the test — a set
    // literal — is released here, once it has answered.
    if let Operand::Copy(place) | Operand::Move(place) = &rhs_op {
        ctx.emit_temp_drop(place.local, rhs_watermark, expr.span);
    }
    release_membership_operand(ctx, &looked_up, lhs_watermark, expr.span);

    Ok(ret_op)
}

/// Map AST binary operators to MIR BinOp, or error if unsupported.
pub(crate) fn op_to_binop(
    op: &crate::ast::operator::BinaryOp,
    expr_span: crate::error::syntax::Span,
) -> Result<BinOp, LoweringError> {
    match op {
        crate::ast::operator::BinaryOp::Add => Ok(BinOp::Add),
        crate::ast::operator::BinaryOp::Sub => Ok(BinOp::Sub),
        crate::ast::operator::BinaryOp::Mul => Ok(BinOp::Mul),
        crate::ast::operator::BinaryOp::Div => Ok(BinOp::Div),
        crate::ast::operator::BinaryOp::Mod => Ok(BinOp::Rem),
        crate::ast::operator::BinaryOp::BitwiseAnd => Ok(BinOp::BitAnd),
        crate::ast::operator::BinaryOp::BitwiseOr => Ok(BinOp::BitOr),
        crate::ast::operator::BinaryOp::BitwiseXor => Ok(BinOp::BitXor),
        crate::ast::operator::BinaryOp::Equal => Ok(BinOp::Eq),
        crate::ast::operator::BinaryOp::NotEqual => Ok(BinOp::Ne),
        crate::ast::operator::BinaryOp::LessThan => Ok(BinOp::Lt),
        crate::ast::operator::BinaryOp::LessThanEqual => Ok(BinOp::Le),
        crate::ast::operator::BinaryOp::GreaterThan => Ok(BinOp::Gt),
        crate::ast::operator::BinaryOp::GreaterThanEqual => Ok(BinOp::Ge),
        _ => Err(LoweringError::unsupported_operator(
            format!("{:?}", op),
            expr_span,
        )),
    }
}

/// Determine result type for a binary operation.
///
/// An arithmetic result is typed through the active instantiation substitution,
/// as `binary_trait_receiver_type` reads its receiver. The type checker records
/// the type of `a + b` in a generic body once, against the parameter; read raw
/// inside a body instantiated at `float`, the temp holding the result is still
/// typed at the parameter, which codegen resolves to the pointer-width integer
/// fallback. The float sum is then truncated on its way into the temp, and a
/// second operation reading that temp mixes widths and fails the backend
/// verifier. Outside an instantiated body the substitution is empty and this is
/// the resolved type unchanged.
fn binary_result_type(
    ctx: &LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    expr: &Expression,
) -> Type {
    match op {
        crate::ast::operator::BinaryOp::Equal
        | crate::ast::operator::BinaryOp::NotEqual
        | crate::ast::operator::BinaryOp::LessThan
        | crate::ast::operator::BinaryOp::LessThanEqual
        | crate::ast::operator::BinaryOp::GreaterThan
        | crate::ast::operator::BinaryOp::GreaterThanEqual => {
            Type::new(TypeKind::Boolean, expr.span)
        }
        _ => super::super::apply_generic_sub(
            &resolve_type(ctx.type_checker, expr),
            &ctx.generic_subs,
        ),
    }
}

pub(crate) fn lower_binary_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Binary(lhs, op, rhs) = &expr.node else {
        unreachable!()
    };

    if matches!(op, crate::ast::operator::BinaryOp::In) {
        return lower_in_operator(ctx, lhs, rhs, expr, dest);
    }

    let arg_watermark = ctx.body.local_decls.len();
    let lhs_op = lower_operand(ctx, lhs)?;
    let rhs_op = lower_operand(ctx, rhs)?;

    // Operator traits cover `+` (concat) and `*` (repeat) as well as `==`/`!=`,
    // so this dispatch must stay ahead of — and outside — the equality-only
    // structural path. A user-defined `equals` also wins over derived
    // structural comparison, which is what lets a type whose shape cannot be
    // compared structurally still define equality for itself.
    if let Some(result) = try_lower_binary_trait_method(
        ctx,
        lhs,
        lhs_op.clone(),
        rhs_op.clone(),
        expr,
        dest.clone(),
        op,
        arg_watermark,
    )? {
        return Ok(result);
    }

    if is_equality_operator(op) {
        // Read with the instantiation's substitution: inside a monomorphized
        // body the operand was recorded as the bare parameter `T`, which names
        // no struct, enum or option, so the raw type would compare a struct or
        // an optional string by the word it is passed in.
        let structural = ctx
            .recorded_type(lhs.id)
            .is_some_and(|ty| is_structural_equality_type(ctx, &ty.kind));
        if structural {
            return lower_structural_equality(ctx, lhs_op, rhs_op, expr, dest, op, arg_watermark);
        }
    }

    if let Some(tuple) = ordered_tuple_operand(ctx, op, lhs) {
        let operands = (&tuple, (lhs_op, rhs_op));
        return lower_lexicographic_ordering(ctx, op, operands, (expr.span, arg_watermark), dest);
    }

    if let Some(result) = try_lower_vector_scalar_op(
        ctx,
        op,
        (lhs, &lhs_op),
        (rhs, &rhs_op),
        expr,
        dest.clone(),
        arg_watermark,
    )? {
        return Ok(result);
    }

    if reaches_machine_op_unchecked(ctx, op, lhs, rhs) {
        return Ok(emit_unchecked_operator_trap(ctx, op, expr, dest));
    }

    let (lhs_op, rhs_op) = at_one_number_type(ctx, (lhs, lhs_op), (rhs, rhs_op), expr.span);
    emit_binary_op(ctx, op, lhs_op, rhs_op, expr, dest, arg_watermark)
}

/// The two operands of a number operator, each converted to the type that
/// holds every value of both when they are numbers of different types, so the
/// instruction computes at that type: `u32 + i32` adds at `i64`, and `i8 < u8`
/// compares at `i16`. Operands of one type, or of no common type, are left as
/// they are.
fn at_one_number_type(
    ctx: &mut LoweringContext,
    (lhs, lhs_op): (&Expression, Operand),
    (rhs, rhs_op): (&Expression, Operand),
    span: crate::error::syntax::Span,
) -> (Operand, Operand) {
    let (Some(lhs_ty), Some(rhs_ty)) = (ctx.recorded_type(lhs.id), ctx.recorded_type(rhs.id))
    else {
        return (lhs_op, rhs_op);
    };
    if lhs_ty.kind == rhs_ty.kind {
        return (lhs_op, rhs_op);
    }
    // A literal beside a type parameter takes the type the instantiation binds
    // it to, as the site judged it; the checker settled every other literal
    // already. Any other pair computes at the type that holds both.
    let written_at_parameter = |expr: &Expression| {
        ctx.type_checker
            .get_type(expr.id)
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Generic(..)))
    };
    let common = if is_number_literal(lhs) && written_at_parameter(rhs) {
        Some(rhs_ty.kind.clone())
    } else if is_number_literal(rhs) && written_at_parameter(lhs) {
        Some(lhs_ty.kind.clone())
    } else {
        crate::ast::types::common_numeric_type(&lhs_ty.kind, &rhs_ty.kind)
    };
    let same_family = crate::ast::types::common_numeric_type(&lhs_ty.kind, &rhs_ty.kind).is_some();
    let Some(common) = common.filter(|_| same_family) else {
        return (lhs_op, rhs_op);
    };
    // An operand of the same signedness as a common type it is narrower than
    // is widened by the instruction itself; only a sign change, or a common
    // type wider than both, needs the conversion spelled out.
    let signed = crate::ast::types::is_signed_number;
    let one_signedness = signed(&lhs_ty.kind) == signed(&rhs_ty.kind);
    if one_signedness && (lhs_ty.kind == common || rhs_ty.kind == common) {
        return (lhs_op, rhs_op);
    }
    let mut convert = |operand: Operand, ty: &Type| {
        if ty.kind == common {
            return operand;
        }
        let target = Type::new(common.clone(), span);
        let converted = ctx.push_temp(target.clone(), span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(converted),
                Rvalue::Cast(Box::new(operand), target),
            ),
            span,
        });
        Operand::Copy(Place::new(converted))
    };
    let lhs_op = convert(lhs_op, &lhs_ty);
    let rhs_op = convert(rhs_op, &rhs_ty);
    (lhs_op, rhs_op)
}

/// Whether `lhs op rhs` would reach a machine instruction on a value that is
/// not a machine value: a string, a collection, or an instance of a class,
/// struct or trait, none of which answered the operator with a method.
///
/// The type checker decides which operators a type supports, and a program it
/// accepts never gets here. A body it never judged at this instantiation does
/// — the pipeline lowers every method of a generic class at each instance and
/// withholds afterwards the ones nothing checked there — and so would any site
/// the checker failed to record. On the host, the instruction would read the
/// operand's address as a number; the operation is lowered as a trap instead.
/// An open type parameter, an alias and an enum are left to the instruction:
/// the first stands for whatever the instantiation binds, and the others may
/// be machine values.
///
/// An `Atomic<T>` is a marker for a device buffer's element, which host code
/// never holds, so any operator on one in host code — equality included — is
/// a body nothing checked: a collection method compiled at an
/// `Array<Atomic<u32>, N>` instance.
fn reaches_machine_op_unchecked(
    ctx: &LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    lhs: &Expression,
    rhs: &Expression,
) -> bool {
    if ctx.body.execution_model != crate::mir::ExecutionModel::Cpu {
        return false;
    }
    [lhs, rhs].into_iter().any(|operand| {
        ctx.recorded_type(operand.id).is_some_and(|ty| {
            is_device_marker(&ty.kind)
                || (!is_equality_operator(op) && is_never_a_machine_value(ctx, &ty.kind))
        })
    })
}

/// Whether `kind` is `Atomic<T>`, which only device code holds.
pub(super) fn is_device_marker(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Custom(name, _) if name == crate::ast::types::ATOMIC_TYPE_NAME)
}

/// Whether a value of `kind` is always a reference to a heap object, never a
/// number an instruction can operate on.
fn is_never_a_machine_value(ctx: &LoweringContext, kind: &TypeKind) -> bool {
    use crate::type_checker::context::TypeDefinition;
    match kind {
        TypeKind::String
        | TypeKind::List(_)
        | TypeKind::Array(..)
        | TypeKind::Map(..)
        | TypeKind::Set(_)
        | TypeKind::Tuple(_)
        | TypeKind::Function(_)
        | TypeKind::Result(..)
        | TypeKind::Future(_) => true,
        TypeKind::Custom(name, _) => {
            crate::ast::types::vec_type_dim(kind).is_none()
                && matches!(
                    ctx.type_checker.type_definitions().get(name),
                    Some(
                        TypeDefinition::Class(_)
                            | TypeDefinition::Struct(_)
                            | TypeDefinition::Trait(_)
                    )
                )
        }
        _ => false,
    }
}

/// Lower an operator the type checker never judged at these operand types as
/// the trap a method withheld at an unchecked instance reports. The call
/// never returns, so nothing writes the result: the rest of the body, which
/// names it, is never reached.
fn emit_unchecked_operator_trap(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    expr: &Expression,
    dest: Option<Place>,
) -> Operand {
    let span = expr.span;
    crate::mir::lowering::emit_diverging_intrinsic(
        ctx,
        &crate::mir::compiler_intrinsics::METHOD_NOT_CHECKED_PANIC,
        Vec::new(),
        span,
    );
    let result_ty = binary_result_type(ctx, op, expr);
    Operand::Copy(dest.unwrap_or_else(|| Place::new(ctx.push_temp(result_ty, span))))
}

/// Lower an arithmetic operator on a compiler-known vector as the operator on
/// each component, where [`lower_vector_arithmetic`] does: `v * 2.0` and
/// `2 * v`, or `a + b` between two vectors of one type, which the type checker
/// accepted only at one shape.
fn try_lower_vector_scalar_op(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    (lhs, lhs_op): (&Expression, &Operand),
    (rhs, rhs_op): (&Expression, &Operand),
    expr: &Expression,
    dest: Option<Place>,
    operand_watermark: usize,
) -> Result<Option<Operand>, LoweringError> {
    let (Some(lhs_ty), Some(rhs_ty)) = (ctx.recorded_type(lhs.id), ctx.recorded_type(rhs.id))
    else {
        return Ok(None);
    };
    let operands = ((&lhs_ty, lhs_op), (&rhs_ty, rhs_op));
    let Some(result) = lower_vector_arithmetic(ctx, op, operands, expr.span, dest)? else {
        return Ok(None);
    };
    // As for any operator: an operand this expression built is dead once read.
    for local in [lhs_op, rhs_op].into_iter().filter_map(operand_local) {
        ctx.emit_temp_drop(local, operand_watermark, expr.span);
    }
    Ok(Some(result))
}

/// Where one operand of a vector operator reads each component from.
pub(super) enum ComponentSource {
    /// A vector, whose component at the same index each component reads.
    Vector(Place),
    /// A scalar converted once to the component type, which every component
    /// reads.
    Broadcast(Place),
}

impl ComponentSource {
    /// The operand component `index` of the result reads from this side.
    pub(super) fn component(&self, index: usize) -> Operand {
        match self {
            Self::Vector(vector) => {
                let mut field = vector.clone();
                field.projection.push(crate::mir::PlaceElem::Field(index));
                Operand::Copy(field)
            }
            Self::Broadcast(scalar) => Operand::Copy(scalar.clone()),
        }
    }
}

/// The source the operand `op`, of type `ty`, gives each component of a
/// vector of `component_ty`s: a vector reads its own components, and a
/// scalar is converted once to the component type — `v * 2` with a
/// `Vec3<f32>` scales by `2.0`.
pub(super) fn component_source(
    ctx: &mut LoweringContext,
    (ty, op): (&Type, &Operand),
    component_ty: &Type,
    span: crate::error::syntax::Span,
) -> ComponentSource {
    if crate::ast::types::vec_type_dim(&ty.kind).is_some() {
        return ComponentSource::Vector(crate::mir::lowering::helpers::ensure_place(
            ctx,
            op.clone(),
            span,
        ));
    }
    let scalar = Place::new(ctx.push_temp(component_ty.clone(), span));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            scalar.clone(),
            Rvalue::Cast(Box::new(op.clone()), component_ty.clone()),
        ),
        span,
    });
    ComponentSource::Broadcast(scalar)
}

/// Lower `lhs op rhs`, an arithmetic operator with a compiler-known vector on
/// either side, as the operator on each component, into `dest` or a fresh
/// temp of the vector's type: in host code, and in device code for a vector
/// of integers. `None` for a float vector in device code, for any other
/// operator, and when neither operand is a vector.
///
/// On the host a vector is held as its bytes, so each component is read where
/// the vector is held, combined into a scalar temp and gathered into the
/// result: nothing is allocated. In device code a component is computed as a
/// scalar of its type is, so an integer component that overflows or divides
/// by zero raises the fault the scalar raises, where WGSL's whole-vector
/// operator would wrap or answer the dividend. A float vector keeps the whole
/// operator, which WGSL broadcasts and combines natively. The compound
/// assignments come here as the written operator does, so `v += w` and
/// `v = v + w` lower alike.
pub(crate) fn lower_vector_arithmetic(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    (lhs, rhs): ((&Type, &Operand), (&Type, &Operand)),
    span: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    use crate::ast::operator::BinaryOp;
    if !matches!(
        op,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
    ) {
        return Ok(None);
    }
    let lhs_dim = crate::ast::types::vec_type_dim(&lhs.0.kind);
    let (vector_ty, dim) = match (lhs_dim, crate::ast::types::vec_type_dim(&rhs.0.kind)) {
        (Some(dim), _) => (lhs.0.clone(), dim),
        (None, Some(dim)) => (rhs.0.clone(), dim),
        (None, None) => return Ok(None),
    };
    let Some(component_ty) = componentwise_component_type(ctx, &vector_ty) else {
        return Ok(None);
    };
    let bin_op = op_to_binop(op, span)?;
    let left = component_source(ctx, lhs, &component_ty, span);
    let right = component_source(ctx, rhs, &component_ty, span);
    let components = combined_components(ctx, bin_op, (&left, &right), (&component_ty, dim), span);
    Ok(Some(gathered_vector(
        ctx, vector_ty, components, span, dest,
    )))
}

/// The component type of `vector_ty`, a compiler-known vector, when an
/// operator on it is lowered component by component in the body being
/// lowered: always in host code, which holds a vector as its bytes, and in
/// device code for a vector of integers, whose components go through the
/// checked helpers a scalar uses. `None` for a float vector in device code,
/// which WGSL computes whole.
pub(crate) fn componentwise_component_type(
    ctx: &LoweringContext,
    vector_ty: &Type,
) -> Option<Type> {
    let component_ty = vector_component_type(vector_ty)?;
    let on_host = ctx.body.execution_model == crate::mir::ExecutionModel::Cpu;
    (on_host || crate::ast::types::is_integer(&component_ty.kind)).then_some(component_ty)
}

/// The vector of `vector_ty` gathered from `components`, written into `dest`
/// or a fresh temp of that type.
pub(crate) fn gathered_vector(
    ctx: &mut LoweringContext,
    vector_ty: Type,
    components: Vec<Operand>,
    span: Span,
    dest: Option<Place>,
) -> Operand {
    let target = dest.unwrap_or_else(|| Place::new(ctx.push_temp(vector_ty.clone(), span)));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::Aggregate(crate::mir::AggregateKind::Struct(vector_ty), components),
        ),
        span,
    });
    Operand::Copy(target)
}

/// The `dim` components of `left bin_op right`, each a temp of
/// `component_ty` holding the operator applied to the two sides' components
/// at its index.
pub(super) fn combined_components(
    ctx: &mut LoweringContext,
    bin_op: BinOp,
    (left, right): (&ComponentSource, &ComponentSource),
    (component_ty, dim): (&Type, u8),
    span: crate::error::syntax::Span,
) -> Vec<Operand> {
    (0..usize::from(dim))
        .map(|index| {
            let component = Place::new(ctx.push_temp(component_ty.clone(), span));
            let (l, r) = (left.component(index), right.component(index));
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    component.clone(),
                    Rvalue::BinaryOp(bin_op, Box::new(l), Box::new(r)),
                ),
                span,
            });
            Operand::Copy(component)
        })
        .collect()
}

/// The component type a compiler-known vector type is written with.
pub(super) fn vector_component_type(vector_ty: &Type) -> Option<Type> {
    let TypeKind::Custom(_, Some(args)) = &vector_ty.kind else {
        return None;
    };
    match &args.first()?.node {
        TypeArgKind::Type(component, _) => Some(component.as_ref().clone()),
        _ => None,
    }
}

/// True when the operator is `==` or `!=`.
fn is_equality_operator(op: &crate::ast::operator::BinaryOp) -> bool {
    matches!(
        op,
        crate::ast::operator::BinaryOp::Equal | crate::ast::operator::BinaryOp::NotEqual
    )
}

/// True when `==` on a value of `kind` compares it member by member, as the
/// type checker answers it.
fn is_structural_equality_type(ctx: &LoweringContext, kind: &TypeKind) -> bool {
    ctx.type_checker.compares_member_by_member(kind)
}

/// The two sides of a comparison of optionals, both at one optional type, and
/// that type.
///
/// A bare value compared with an optional stands for the optional holding it
/// (`w == 3` is `w == Some(3)`), and the absent value spelled at its
/// placeholder type stands for the absent value of the optional it meets: each
/// is brought to the other side's type, which is the one compared at.
fn conform_compared_optionals(
    ctx: &mut LoweringContext,
    (lhs_op, lhs_ty): (Operand, Type),
    (rhs_op, rhs): (Operand, &Expression),
    watermark: usize,
    span: crate::error::syntax::Span,
) -> (Operand, Operand, Type) {
    let rhs_ty = ctx
        .recorded_type(rhs.id)
        .map(|ty| crate::mir::lowering::variable::canonical_declared_type(ctx.type_checker, &ty))
        .unwrap_or_else(|| crate::mir::lowering::helpers::operand_value_type(ctx, &rhs_op));
    let lhs_ty = crate::mir::lowering::variable::canonical_declared_type(ctx.type_checker, &lhs_ty);
    let is_optional = |ty: &Type| matches!(ty.kind, TypeKind::Option(_));
    let is_placeholder = |ty: &Type| crate::mir::option_layout::is_absent_placeholder(&ty.kind);
    if is_placeholder(&lhs_ty) && is_optional(&rhs_ty) && !is_placeholder(&rhs_ty) {
        let lhs_op = read_absent_into(ctx, lhs_op, &rhs_ty, watermark, span);
        return (lhs_op, rhs_op, rhs_ty);
    }
    if !is_optional(&lhs_ty) || is_placeholder(&lhs_ty) {
        return (lhs_op, rhs_op, lhs_ty);
    }
    let rhs_op = if is_placeholder(&rhs_ty) {
        read_absent_into(ctx, rhs_op, &lhs_ty, watermark, span)
    } else {
        let (wrapped, _) = crate::mir::lowering::helpers::wrap_for_optional_slot(
            ctx, rhs_op, rhs_ty, &lhs_ty, watermark, span,
        );
        wrapped
    };
    (lhs_op, rhs_op, lhs_ty)
}

/// The absent value `op`, spelled at its placeholder type, read into a temp
/// of the optional type `ty` it is compared as, and released where it is read
/// when the expression being lowered built it.
fn read_absent_into(
    ctx: &mut LoweringContext,
    op: Operand,
    ty: &Type,
    watermark: usize,
    span: crate::error::syntax::Span,
) -> Operand {
    let temp = ctx.push_temp(ty.clone(), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(op.clone())),
        span,
    });
    if let Operand::Copy(place) = &op {
        ctx.emit_temp_drop(place.local, watermark, span);
    }
    Operand::Copy(Place::new(temp))
}

/// Lower structural equality for enums, Result, and structs.
fn lower_structural_equality(
    ctx: &mut LoweringContext,
    lhs_op: Operand,
    rhs_op: Operand,
    expr: &Expression,
    dest: Option<Place>,
    op: &crate::ast::operator::BinaryOp,
    arg_watermark: usize,
) -> Result<Operand, LoweringError> {
    let is_eq = matches!(op, crate::ast::operator::BinaryOp::Equal);

    let ExpressionKind::Binary(lhs, _, rhs) = &expr.node else {
        return Err(LoweringError::unsupported_expression(
            "structural equality: invalid binary expression structure".to_string(),
            expr.span,
        ));
    };

    // The recorded type is written once against the enclosing body's own
    // parameters, so inside a monomorphized body an `Option<Tagged<T>>` still
    // names `T`. The payload comparison and the payload release both key off
    // this type: read raw, the release reaches the class's shared drop, which
    // sees a bare parameter where the instantiation has a managed field.
    let Some(lhs_ty) = ctx.recorded_type(lhs.id) else {
        return Err(LoweringError::unsupported_expression(
            "structural equality: cannot determine type".to_string(),
            expr.span,
        ));
    };

    // A `None` written on either side makes the comparison a presence test:
    // the type checker admits it without asking the payload for equality.
    let compares_with_none = [Some(lhs_ty.clone()), ctx.recorded_type(rhs.id)]
        .iter()
        .flatten()
        .any(|ty| crate::mir::option_layout::is_absent_placeholder(&ty.kind));
    let (lhs_op, rhs_op, lhs_ty) = conform_compared_optionals(
        ctx,
        (lhs_op, lhs_ty),
        (rhs_op, rhs),
        arg_watermark,
        expr.span,
    );
    let comparison_result = if compares_with_none {
        crate::mir::lowering::expression::structural_equality::emit_presence_comparison(
            ctx,
            expr.span,
            lhs_op.clone(),
            rhs_op.clone(),
            is_eq,
        )?
    } else {
        crate::mir::lowering::expression::structural_equality::emit_structural_equality(
            ctx,
            expr.span,
            &lhs_ty.kind,
            lhs_op.clone(),
            rhs_op.clone(),
            is_eq,
        )?
    };
    release_compared_operands(
        ctx,
        [&lhs_op, &rhs_op],
        comparison_result,
        arg_watermark,
        expr.span,
    );

    Ok(deliver_comparison(ctx, comparison_result, dest, expr.span))
}

/// The comparison verdict in `result`, written into `dest` when the caller
/// named one.
fn deliver_comparison(
    ctx: &mut LoweringContext,
    result: Local,
    dest: Option<Place>,
    span: crate::error::syntax::Span,
) -> Operand {
    let Some(target) = dest else {
        return Operand::Copy(Place::new(result));
    };
    if target.local != result {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                target.clone(),
                Rvalue::Use(Operand::Copy(Place::new(result))),
            ),
            span,
        });
    }
    Operand::Copy(target)
}

/// Lowers the three-way comparison of `lhs` and `rhs`, two values of a type
/// that orders: `-1` when `lhs` sorts first, `1` when `rhs` does and `0`
/// otherwise. A type the machine orders is compared as
/// [`emit_machine_three_way`] says; a tuple element by element
/// ([`super::structural_ordering`]).
pub(crate) fn lower_three_way_comparison(
    ctx: &mut LoweringContext,
    lhs: &Expression,
    rhs: &Expression,
    span: Span,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let arg_watermark = ctx.body.local_decls.len();
    let lhs_op = lower_operand(ctx, lhs)?;
    let rhs_op = lower_operand(ctx, rhs)?;
    if let Some(tuple_ty) = lexicographic_operand_type(ctx, lhs) {
        let operands = (lhs_op, rhs_op);
        let order = super::structural_ordering::emit_three_way_ordering(
            ctx,
            &tuple_ty,
            operands.clone(),
            span,
        )?;
        release_compared_operands(ctx, [&operands.0, &operands.1], order, arg_watermark, span);
        return Ok(deliver_comparison(ctx, order, dest, span));
    }
    let (lhs_op, rhs_op) = at_one_number_type(ctx, (lhs, lhs_op), (rhs, rhs_op), span);
    Ok(emit_machine_three_way(ctx, (lhs_op, rhs_op), span, dest))
}

/// The three-way comparison of `lhs` and `rhs`, two values of one type the
/// machine orders: `(lhs > rhs) - (lhs < rhs)`, into `dest` or a fresh `int`
/// temp. An unordered pair — a NaN on either side — is `0`.
pub(crate) fn emit_machine_three_way(
    ctx: &mut LoweringContext,
    (lhs_op, rhs_op): (Operand, Operand),
    span: Span,
    dest: Option<Place>,
) -> Operand {
    let int_ty = Type::new(TypeKind::Int, span);
    let ordered_as_int = |ctx: &mut LoweringContext, op: BinOp| {
        let ordered = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(ordered),
                Rvalue::BinaryOp(op, Box::new(lhs_op.clone()), Box::new(rhs_op.clone())),
            ),
            span,
        });
        let as_int = ctx.push_temp(int_ty.clone(), span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(as_int),
                Rvalue::Cast(Box::new(Operand::Copy(Place::new(ordered))), int_ty.clone()),
            ),
            span,
        });
        Operand::Copy(Place::new(as_int))
    };
    let above = ordered_as_int(ctx, BinOp::Gt);
    let below = ordered_as_int(ctx, BinOp::Lt);
    let target = match dest {
        Some(place) => place,
        None => Place::new(ctx.push_temp(int_ty.clone(), span)),
    };
    // Two flags in `0..=1` subtract to `-1..=1`, which always fits, so the
    // difference is the compiler's own arithmetic: it wraps rather than
    // checks, and a device kernel that only compares records no overflow.
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::MathIntrinsic(MathIntrinsic::WrappingSub, vec![above, below]),
        ),
        span,
    });
    Operand::Copy(target)
}

/// The type of `operand`, read through the instantiation substitution, when
/// it is a type ordered element by element: a tuple whose elements order.
fn lexicographic_operand_type(ctx: &LoweringContext, operand: &Expression) -> Option<Type> {
    ctx.recorded_type(operand.id)
        .filter(|ty| ctx.type_checker.ordering_of(ty) == Some(ValueOrdering::Lexicographic))
}

/// The type of `lhs` when `op` is an ordering operator and `lhs` a tuple
/// ordered element by element.
fn ordered_tuple_operand(
    ctx: &LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    lhs: &Expression,
) -> Option<Type> {
    if !crate::type_checker::is_ordering_op(op) {
        return None;
    }
    lexicographic_operand_type(ctx, lhs)
}

/// `lhs op rhs` for the ordering operator `op` over two tuples of `tuple_ty`:
/// their three-way comparison read against zero.
fn lower_lexicographic_ordering(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    (tuple_ty, operands): (&Type, (Operand, Operand)),
    (span, arg_watermark): (Span, usize),
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let order =
        super::structural_ordering::emit_three_way_ordering(ctx, tuple_ty, operands.clone(), span)?;
    release_compared_operands(ctx, [&operands.0, &operands.1], order, arg_watermark, span);
    let verdict = read_against_zero(ctx, op, order, span)?;
    Ok(deliver_comparison(ctx, verdict, dest, span))
}

/// Release each of `operands` lowered into a temp at or above
/// `arg_watermark`, once the comparison whose answer is `answer` has read it.
///
/// The comparison branches but converges before it answers, so the current
/// block dominates every one of its exits and each release runs once on
/// every path.
fn release_compared_operands(
    ctx: &mut LoweringContext,
    operands: [&Operand; 2],
    answer: Local,
    arg_watermark: usize,
    span: Span,
) {
    for local in operands.into_iter().filter_map(operand_local) {
        if local != answer {
            ctx.emit_temp_drop(local, arg_watermark, span);
        }
    }
}

/// The boolean `order op 0`, which is how a three-way answer `order` reads
/// as the ordering operator `op`.
pub(crate) fn read_against_zero(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    order: Local,
    span: Span,
) -> Result<Local, LoweringError> {
    let bin_op = op_to_binop(op, span)?;
    let verdict = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(verdict),
            Rvalue::BinaryOp(
                bin_op,
                Box::new(Operand::Copy(Place::new(order))),
                Box::new(zero_operand(span)),
            ),
        ),
        span,
    });
    Ok(verdict)
}

/// Emit a plain `BinaryOp` rvalue into `dest` (or a fresh temp).
fn emit_binary_op(
    ctx: &mut LoweringContext,
    op: &crate::ast::operator::BinaryOp,
    lhs_op: Operand,
    rhs_op: Operand,
    expr: &Expression,
    dest: Option<Place>,
    operand_watermark: usize,
) -> Result<Operand, LoweringError> {
    let bin_op = op_to_binop(op, expr.span)?;
    let result_ty = binary_result_type(ctx, op, expr);

    let (target, ret_op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(result_ty, expr.span);
        (Place::new(temp), Operand::Copy(Place::new(temp)))
    };

    let operand_locals: Vec<Local> = [&lhs_op, &rhs_op]
        .iter()
        .filter_map(|o| operand_local(o))
        .collect();

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target,
            Rvalue::BinaryOp(bin_op, Box::new(lhs_op), Box::new(rhs_op)),
        ),
        span: expr.span,
    });

    // The result is a fresh scalar, never an alias of either side, so an operand
    // this expression produced is dead the moment the operation has read it.
    // `emit_temp_drop` leaves alone anything older than the watermark, anything a
    // name or a scope already owns, and anything unmanaged — which is every
    // operand of the arithmetic and comparison this path usually lowers.
    for local in operand_locals {
        ctx.emit_temp_drop(local, operand_watermark, expr.span);
    }
    Ok(ret_op)
}

/// Whether `expr` is a number written in the source: a literal, or one under
/// a sign.
fn is_number_literal(expr: &Expression) -> bool {
    match &expr.node {
        ExpressionKind::Literal(crate::ast::literal::Literal::Integer(_))
        | ExpressionKind::Literal(crate::ast::literal::Literal::Float(_)) => true,
        ExpressionKind::Unary(
            crate::ast::operator::UnaryOp::Negate | crate::ast::operator::UnaryOp::Plus,
            operand,
        ) => is_number_literal(operand),
        _ => false,
    }
}
