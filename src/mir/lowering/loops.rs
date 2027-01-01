// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Loop and control-flow lowering — if, while, for, break, continue.

use std::rc::Rc;

use crate::ast::expression::Expression;
use crate::ast::statement::{IfStatementType, Statement};
use crate::ast::types::{ELEMENT_AT_METHOD_NAME, LENGTH_METHOD_NAME};
use crate::ast::{
    BinaryOp, BuiltinCollectionKind, ExpressionKind, RangeExpressionType, Type, TypeKind,
    VariableDeclaration, WhileStatementType,
};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::symbol::Symbol;
use crate::mir::{
    ArgMode, BinOp, Constant, Discriminant, Operand, Place, Rvalue, StatementKind, StorageClass,
    Terminator, TerminatorKind,
};

use super::context::LoopContext;
use super::expression::range_expr::{range_fields, written_inclusivity};
use super::integer_ranges::{
    copy_loop_downward, emit_advance, emit_pass_test, emit_rises, EndInclusion, RangeAdvance,
    RangeDirection, UpwardLoop,
};
use super::method_dispatch::{SlotCall, SlotCallee};
use super::stepped_range::{lower_for_over_stepped_range, lower_for_over_stepped_range_value};
use super::{lower_expression, lower_statement, LoweringContext};
use crate::type_checker::{IterationPlan, PositionalAccess, ValueStepping};

pub fn lower_break(ctx: &mut LoweringContext, span: &Span) -> Result<(), LoweringError> {
    let (target, scope_depth) = match ctx.loop_stack.last() {
        Some(lc) => (lc.break_target, lc.scope_depth),
        None => return Err(LoweringError::break_outside_loop(*span)),
    };
    // Emit StorageDead for all named locals introduced inside the loop body
    // (scopes opened after enter_loop was called). RC insertion converts these into
    // DecRef operations, ensuring managed locals (e.g. Strings from match branches)
    // are properly released when break exits the scope early.
    ctx.emit_break_cleanup(scope_depth, *span);
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, *span));
    Ok(())
}

pub fn lower_continue(ctx: &mut LoweringContext, span: &Span) -> Result<(), LoweringError> {
    let (target, scope_depth) = match ctx.loop_stack.last() {
        Some(lc) => (lc.continue_target, lc.scope_depth),
        None => return Err(LoweringError::continue_outside_loop(*span)),
    };
    // Same cleanup as break: emit StorageDead for in-loop-scope locals so that
    // managed values are DecRef'd before the next iteration overwrites them.
    ctx.emit_break_cleanup(scope_depth, *span);
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, *span));
    Ok(())
}

/// Lowers a `return` in a host `forall` body. It ends the pass for this
/// index, as the end of the body does, so it goes on to the next index the
/// way a `continue` of the pass's innermost loop does, from however deep in
/// the body it is written.
pub fn lower_pass_return(
    ctx: &mut LoweringContext,
    pass: &LoopContext,
    span: &Span,
) -> Result<(), LoweringError> {
    ctx.emit_break_cleanup(pass.scope_depth, *span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: pass.continue_target,
        },
        *span,
    ));
    Ok(())
}

pub fn lower_if(
    ctx: &mut LoweringContext,
    span: &Span,
    cond: &Expression,
    then_block: &Statement,
    else_block_opt: &Option<Box<Statement>>,
    if_type: &IfStatementType,
) -> Result<(), LoweringError> {
    let cond_op = lower_expression(ctx, cond, None)?;

    // Create blocks
    let then_bb = ctx.new_basic_block();
    let else_bb = ctx.new_basic_block();
    let join_bb = ctx.new_basic_block();

    let (target_val, other_target) = match if_type {
        IfStatementType::If => (1, else_bb),
        IfStatementType::Unless => (0, else_bb),
    };

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: cond_op,
            targets: vec![(Discriminant::from(target_val), then_bb)],
            otherwise: other_target,
        },
        *span,
    ));

    ctx.set_current_block(then_bb);
    lower_branch_into_join(ctx, Some(then_block), join_bb, *span)?;

    ctx.set_current_block(else_bb);
    lower_branch_into_join(ctx, else_block_opt.as_deref(), join_bb, *span)?;

    ctx.set_current_block(join_bb);
    Ok(())
}

/// Lower an optional branch statement and, if it didn't terminate itself,
/// `goto join_bb`.
///
/// The branch has a scope of its own, whether it is written as a block or on
/// its own line, so what it builds is released on the path that took it.
pub(super) fn lower_branch_into_join(
    ctx: &mut LoweringContext,
    stmt: Option<&Statement>,
    join_bb: crate::mir::BasicBlock,
    span: Span,
) -> Result<(), LoweringError> {
    if let Some(s) = stmt {
        ctx.push_scope();
        lower_statement(ctx, s)?;
        ctx.pop_scope(span);
    }
    if ctx.body.basic_blocks[ctx.current_block.0]
        .terminator
        .is_none()
    {
        ctx.set_terminator(Terminator::new(
            TerminatorKind::Goto { target: join_bb },
            span,
        ));
    }
    Ok(())
}

/// A block that only jumps back to `header`: the one back-edge of a loop.
///
/// Every `continue` and the fall-through end of the body branch here rather
/// than to the header directly, so the header has a single latch — the shape
/// a structured target (WGSL's `loop { ... continuing { ... } }`) requires.
/// A `for` loop's increment block plays the same role.
pub(super) fn new_latch_block(
    ctx: &mut LoweringContext,
    header: crate::mir::BasicBlock,
    span: Span,
) -> crate::mir::BasicBlock {
    let latch_bb = ctx.new_basic_block();
    ctx.body.basic_blocks[latch_bb.0].terminator = Some(Terminator::new(
        TerminatorKind::Goto { target: header },
        span,
    ));
    latch_bb
}

/// `operand`, a boolean, negated into a temporary.
fn negated(ctx: &mut LoweringContext, operand: Operand, span: Span) -> Operand {
    let temp = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            Place::new(temp),
            Rvalue::UnaryOp(crate::mir::UnOp::Not, Box::new(operand)),
        ),
        span,
    });
    Operand::Copy(Place::new(temp))
}

/// The boolean constant `value`.
fn bool_constant(value: bool, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Boolean, span),
        literal: crate::ast::literal::Literal::Boolean(value),
    }))
}

/// Lower a loop's condition, tested before or after every pass, to an operand
/// that is `true` when the loop runs another pass: when `cond` equals
/// `repeats_while`.
///
/// The condition has a scope of its own, which ends before the loop branches
/// on the answer. A temporary the condition has to keep until it is answered,
/// such as the object a field is read off (`while next().ready`), is handed to
/// that scope, so each test releases what it built. The scope around the loop
/// would release it once, after the last test had overwritten all the others.
fn lower_loop_condition(
    ctx: &mut LoweringContext,
    cond: &Expression,
    repeats_while: bool,
) -> Result<Operand, LoweringError> {
    ctx.push_scope();
    let answer = lower_expression(ctx, cond, None)?;
    let test = if repeats_while {
        read_out_of_its_holder(ctx, answer, cond.span)
    } else {
        negated(ctx, answer, cond.span)
    };
    ctx.pop_scope(cond.span);
    Ok(test)
}

/// `operand`, a boolean, as a value that outlives whatever holds it: a field
/// or an element is copied into a temporary, and anything else is returned as
/// it is.
fn read_out_of_its_holder(ctx: &mut LoweringContext, operand: Operand, span: Span) -> Operand {
    if operand
        .place()
        .is_none_or(|place| place.projection.is_empty())
    {
        return operand;
    }
    let temp = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    assign(ctx, temp, Rvalue::Use(operand), &span);
    Operand::Copy(Place::new(temp))
}

/// Lower `body` as what one pass of a loop runs, starting at the current
/// block and going on to `next`.
///
/// The pass has a scope of its own. A body written as a block opens one
/// anyway; a body written on the loop's own line does not, and what its
/// statement leaves to a scope would otherwise be released once, after the
/// loop, however many passes built it.
pub(super) fn lower_pass_body(
    ctx: &mut LoweringContext,
    body: &Statement,
    next: crate::mir::BasicBlock,
    span: &Span,
) -> Result<(), LoweringError> {
    lower_branch_into_join(ctx, Some(body), next, *span)
}

pub fn lower_while(
    ctx: &mut LoweringContext,
    span: &Span,
    cond: &Expression,
    body: &Statement,
    while_type: &WhileStatementType,
) -> Result<(), LoweringError> {
    // While/Until: Header (cond) -> Body -> Latch -> Header
    // DoWhile/DoUntil: Header (true) -> Body -> Cond -> Latch -> Header
    // Forever: Header (true) -> Body -> Latch -> Header

    match while_type {
        WhileStatementType::While | WhileStatementType::Until => {
            let header_bb = ctx.new_basic_block();
            let body_bb = ctx.new_basic_block();
            let exit_bb = ctx.new_basic_block();

            ctx.set_terminator(Terminator::new(
                TerminatorKind::Goto { target: header_bb },
                *span,
            ));

            ctx.set_current_block(header_bb);
            // Every loop header enters its body on `true`: an `until` tests
            // the negated condition, the shape a structured loop (`loop { if
            // (!test) { break; } ... }`) is built from on every backend.
            let repeats_while = *while_type == WhileStatementType::While;
            let test = lower_loop_condition(ctx, cond, repeats_while)?;

            ctx.set_terminator(Terminator::new(
                TerminatorKind::SwitchInt {
                    discr: test,
                    targets: vec![(Discriminant::bool_true(), body_bb)],
                    otherwise: exit_bb,
                },
                *span,
            ));

            let latch_bb = new_latch_block(ctx, header_bb, *span);
            ctx.enter_loop(exit_bb, latch_bb);
            ctx.set_current_block(body_bb);
            lower_pass_body(ctx, body, latch_bb, span)?;
            ctx.exit_loop();

            ctx.set_current_block(exit_bb);
        }
        WhileStatementType::DoWhile | WhileStatementType::DoUntil => {
            // The body runs first, under a header testing `true` like a
            // `forever`; the condition at the end either takes the latch back
            // to the header or leaves the loop.
            let header_bb = ctx.new_basic_block();
            let body_bb = ctx.new_basic_block();
            let cond_bb = ctx.new_basic_block();
            let exit_bb = ctx.new_basic_block();

            ctx.set_terminator(Terminator::new(
                TerminatorKind::Goto { target: header_bb },
                *span,
            ));
            ctx.set_current_block(header_bb);
            ctx.set_terminator(Terminator::new(
                TerminatorKind::SwitchInt {
                    discr: bool_constant(true, *span),
                    targets: vec![(Discriminant::bool_true(), body_bb)],
                    otherwise: exit_bb,
                },
                *span,
            ));
            let latch_bb = new_latch_block(ctx, header_bb, *span);

            ctx.enter_loop(exit_bb, cond_bb);
            ctx.set_current_block(body_bb);
            lower_pass_body(ctx, body, cond_bb, span)?;
            ctx.exit_loop();

            ctx.set_current_block(cond_bb);
            let repeats_while = *while_type == WhileStatementType::DoWhile;
            let repeat = lower_loop_condition(ctx, cond, repeats_while)?;

            ctx.set_terminator(Terminator::new(
                TerminatorKind::SwitchInt {
                    discr: repeat,
                    targets: vec![(Discriminant::bool_true(), latch_bb)],
                    otherwise: exit_bb,
                },
                *span,
            ));

            ctx.set_current_block(exit_bb);
        }
        WhileStatementType::Forever => {
            // A header testing `true` gives the loop the same shape as a
            // `while`: without it the body's first block is the back-edge
            // target, and a branch at the top of the body (`if k == i: break`)
            // reads as the loop's own exit test.
            let header_bb = ctx.new_basic_block();
            let body_bb = ctx.new_basic_block();
            let exit_bb = ctx.new_basic_block(); // Only reachable via break

            ctx.set_terminator(Terminator::new(
                TerminatorKind::Goto { target: header_bb },
                *span,
            ));
            ctx.set_current_block(header_bb);
            ctx.set_terminator(Terminator::new(
                TerminatorKind::SwitchInt {
                    discr: bool_constant(true, *span),
                    targets: vec![(Discriminant::bool_true(), body_bb)],
                    otherwise: exit_bb,
                },
                *span,
            ));

            let latch_bb = new_latch_block(ctx, header_bb, *span);
            ctx.enter_loop(exit_bb, latch_bb);
            ctx.set_current_block(body_bb);
            lower_pass_body(ctx, body, latch_bb, span)?;
            ctx.exit_loop();
            // exit_bb is potentially unreachable unless there's a break,
            // but we set it as current for subsequent statements.
            ctx.set_current_block(exit_bb);
        }
    }
    Ok(())
}

/// The variables a for-loop over an iterable binds.
pub(super) struct LoopBindings {
    /// The element each pass reads.
    pub element: crate::mir::Local,
    /// The index, or the iterator's `Entries` value, when the loop names a
    /// second variable.
    pub secondary: Option<crate::mir::Local>,
    /// Bindings holding a reference-counted value. Each pass reads a fresh
    /// reference into them, so each pass owns and releases them.
    pub per_pass: Vec<crate::mir::Local>,
    /// Names of the `per_pass` bindings, which no scope unbinds on its own.
    pub per_pass_names: Vec<String>,
}

/// Allocate the loop's element and, when declared, its second variable of
/// type `secondary_ty`, leaving their names unbound until
/// [`name_loop_variables`]: the iterable is evaluated in between, so a name
/// in it means the binding outside the loop even where a loop variable
/// shadows it.
///
/// The second variable is allocated first so an unmanaged one keeps the
/// local it has always had.
pub(super) fn allocate_loop_variables(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable_ty: &Option<Type>,
    secondary_ty: Option<Type>,
) -> LoopBindings {
    let elem_ty = resolve_loop_elem_type(ctx, span, iterable_ty);
    let mut per_pass = Vec::new();
    let mut per_pass_names = Vec::new();
    let mut allocate = |ctx: &mut LoweringContext, decl: &VariableDeclaration, ty: Type| {
        let is_managed = ctx.holds_counted(&ty.kind);
        let local = allocate_loop_variable(ctx, decl, ty, is_managed, span);
        if is_managed {
            per_pass.push(local);
            per_pass_names.push(decl.name.clone());
        }
        local
    };
    let secondary = decls
        .get(1)
        .zip(secondary_ty)
        .map(|(decl, ty)| allocate(ctx, decl, ty));
    let element = allocate(ctx, &decls[0], elem_ty);
    LoopBindings {
        element,
        secondary,
        per_pass,
        per_pass_names,
    }
}

/// Make the loop's names resolve to the variables
/// [`allocate_loop_variables`] gave them, once its iterable is evaluated.
pub(super) fn name_loop_variables(
    ctx: &mut LoweringContext,
    decls: &[VariableDeclaration],
    bindings: &LoopBindings,
) {
    if let Some((decl, local)) = decls.get(1).zip(bindings.secondary) {
        ctx.bind_local_name(decl.name.clone(), local);
    }
    ctx.bind_local_name(decls[0].name.clone(), bindings.element);
}

/// Resolve the element type produced by iterating the loop's iterable.
pub(super) fn resolve_loop_elem_type(
    ctx: &mut LoweringContext,
    span: &Span,
    iterable_ty: &Option<Type>,
) -> Type {
    let Some(ty) = iterable_ty else {
        return Type::new(TypeKind::Int, *span);
    };
    match &ty.kind {
        TypeKind::List(_) | TypeKind::Array(_, _) | TypeKind::Map(_, _) | TypeKind::Set(_) => {
            unreachable!("collection types are normalized to Custom before this point")
        }
        TypeKind::Tuple(elem_type_exprs) if !elem_type_exprs.is_empty() => {
            super::resolve_argument_type(ctx.type_checker, &elem_type_exprs[0])
        }
        TypeKind::Custom(name, Some(args))
            if (BuiltinCollectionKind::from_name(name).is_some()
                || name == crate::ast::types::TUPLE_TYPE_NAME)
                && !args.is_empty() =>
        {
            super::resolve_argument_type(ctx.type_checker, &args[0])
        }
        // A class implementing `Iterable<T>` yields `T`. Falling through to the
        // iterable's own type would give the loop variable the class's type, so a
        // managed element would be released through the wrong drop path while its
        // own allocation was never released.
        TypeKind::Custom(name, _)
            if BuiltinCollectionKind::from_name(name).is_none()
                && name != crate::ast::types::TUPLE_TYPE_NAME =>
        {
            ctx.type_checker
                .iterable_element_type(ty)
                .unwrap_or_else(|| ty.clone())
        }
        _ => ty.clone(),
    }
}

/// Allocate a loop variable, a temp for a managed type and a user local for
/// a primitive, without binding its name.
fn allocate_loop_variable(
    ctx: &mut LoweringContext,
    decl: &VariableDeclaration,
    elem_ty: Type,
    elem_is_managed: bool,
    span: &Span,
) -> crate::mir::Local {
    if elem_is_managed {
        let local = ctx.push_temp(elem_ty, *span);
        if !ctx.is_release {
            ctx.body.local_decls[local.0].name = Some(Rc::from(decl.name.as_str()));
        }
        ctx.body.local_decls[local.0].is_user_variable = true;
        local
    } else {
        ctx.alloc_local(decl.name.clone(), elem_ty, *span)
    }
}

/// The bodies a `for` loop over a class walked by position calls.
struct IterableMethods {
    length: PositionalMethod,
    element_at: PositionalMethod,
}

/// A body a `for` loop walking a class by position calls, with the
/// positions it owns, in operand order with the receiver first.
struct PositionalMethod {
    callee: PositionalCallee,
    kept: Vec<bool>,
    /// The receiver's type when the body restores its receiver.
    restored_receiver: Option<Type>,
}

/// How a `for` loop walking a class by position reaches a body it calls.
enum PositionalCallee {
    /// The one body the symbol names.
    Direct(Symbol),
    /// Through a vtable slot, each parameter passed at its type.
    Slot { slot: usize, arg_types: Vec<Type> },
}

/// The bodies a `for` loop walking `access` calls, or `None` when the
/// language indexes the iterable itself.
///
/// Each is the body a written call to the method reaches: for an
/// instantiation of a generic class, the one compiled at its type arguments.
/// The shared body sees its element only as a type parameter, and so hands it
/// over as one value word whatever its real width.
fn resolve_iterable_methods(
    ctx: &mut LoweringContext,
    iterable_id: usize,
    access: &PositionalAccess,
) -> Option<IterableMethods> {
    let class_name = match access {
        PositionalAccess::Methods { class } => class,
        PositionalAccess::Language => return None,
    };
    let receiver_ty = ctx.recorded_type(iterable_id)?;
    Some(IterableMethods {
        length: iterable_method_symbol(ctx, &receiver_ty, class_name, LENGTH_METHOD_NAME),
        element_at: iterable_method_symbol(ctx, &receiver_ty, class_name, ELEMENT_AT_METHOD_NAME),
    })
}

/// The body a `for` loop over a `receiver_ty` value of class `class_name`
/// calls for `method_name`, with the positions it owns, reached as a written
/// call of the method on such a value reaches it: through the method's
/// vtable slot when a class below the receiver's overrides it
/// ([`slot_callee`]), so the instance's own class answers.
///
/// Otherwise the call names one body. A class that inherits the method gets
/// no copy of it: the body belongs to the nearest ancestor that declares it,
/// which [`operator_method_callee`] names at the type arguments the `extends`
/// chain gives it. A class that declares or overrides the method answers for
/// itself, so each method is resolved separately — an override of one does
/// not move another.
///
/// [`slot_callee`]: super::method_dispatch::slot_callee
fn iterable_method_symbol(
    ctx: &mut LoweringContext,
    receiver_ty: &Type,
    class_name: &str,
    method_name: &str,
) -> PositionalMethod {
    let declared = crate::type_checker::context::class_method_declaration(
        class_name,
        method_name,
        ctx.type_checker.type_definitions(),
    )
    .map(|(owner, method)| (owner.to_string(), method.clone()));
    let Some((owner, method)) = declared else {
        let symbol = Symbol::method(class_name, &[], method_name, &[]);
        return PositionalMethod {
            callee: PositionalCallee::Direct(symbol),
            kept: Vec::new(),
            restored_receiver: None,
        };
    };
    let called = (class_name, method_name);
    if let Some(SlotCallee {
        slot,
        kept,
        arg_types,
    }) = super::method_dispatch::slot_callee(ctx, receiver_ty, called, &method)
    {
        return PositionalMethod {
            callee: PositionalCallee::Slot { slot, arg_types },
            kept,
            restored_receiver: None,
        };
    }
    let (symbol, _) = super::method_dispatch::operator_method_callee(
        ctx,
        receiver_ty,
        &owner,
        method_name,
        &method,
    );
    let callee = (owner.as_str(), method_name);
    let kept = super::method_dispatch::operator_call_convention(ctx, receiver_ty, callee, &method);
    let restored_receiver =
        super::method_dispatch::restored_receiver(ctx, &method, receiver_ty, method_name);
    PositionalMethod {
        callee: PositionalCallee::Direct(symbol),
        kept,
        restored_receiver,
    }
}

/// Calls `method` with `args` into `destination`. The loop holds every
/// operand it passes, so an operand at a position the body owns is handed
/// over as a funded copy, the loop keeping its own.
fn emit_positional_call(
    ctx: &mut LoweringContext,
    method: &PositionalMethod,
    mut args: Vec<Operand>,
    destination: crate::mir::Local,
    span: &Span,
) -> Result<(), LoweringError> {
    // A class method body, which takes the implicit allocator.
    if let Some(allocator) = ctx.allocator_local() {
        args.push(Operand::Copy(Place::new(allocator)));
    }
    let handover = super::kept_parameters::KeptCall {
        span: *span,
        receiver: None,
        kept: &method.kept,
        args: &[],
        arg_watermark: ctx.body.local_decls.len(),
        destination,
    };
    let mut arg_modes = Vec::new();
    let handed = super::kept_parameters::hand_over_kept_arguments(
        ctx,
        &handover,
        &mut args,
        &mut arg_modes,
    )?;
    let lent = match &method.restored_receiver {
        Some(ty) => Some(super::method_dispatch::lend_restored_receiver(
            ctx,
            ty,
            &mut args,
            &mut arg_modes,
            *span,
        )?),
        None => None,
    };
    let place = Place::new(destination);
    emit_positional_terminator(ctx, &method.callee, (args, arg_modes), place, *span);
    if let Some(lent) = lent {
        lent.finish(ctx, handover.arg_watermark, *span);
    }
    super::kept_parameters::end_handed_over(ctx, &handed, *span);
    Ok(())
}

/// Ends the current block in the call to `callee` passing `args` as
/// `arg_modes` says, into `destination`, and continues where it returns.
fn emit_positional_terminator(
    ctx: &mut LoweringContext,
    callee: &PositionalCallee,
    (args, arg_modes): (Vec<Operand>, Vec<ArgMode>),
    destination: Place,
    span: Span,
) {
    match callee {
        PositionalCallee::Direct(symbol) => {
            let func = Operand::function(symbol.clone(), span);
            let handles = Vec::new();
            super::dispatch::emit_call_terminator(
                ctx,
                func,
                args,
                arg_modes,
                handles,
                destination,
                span,
            );
        }
        PositionalCallee::Slot { slot, arg_types } => {
            let call = SlotCall {
                slot: *slot,
                args,
                arg_modes,
                arg_types,
            };
            super::method_dispatch::emit_slot_call_terminator(ctx, call, &destination, span);
        }
    }
}

/// Emit length check and loop header condition.
/// Compute the iterable's length into `len_temp`: a `{Class}_length` runtime
/// call for collection classes, else a direct `Rvalue::Len`.
fn emit_loop_length(
    ctx: &mut LoweringContext,
    len_temp: crate::mir::Local,
    list_local: crate::mir::Local,
    iterable: Option<&IterableMethods>,
    span: &Span,
) -> Result<(), LoweringError> {
    let Some(methods) = iterable else {
        ctx.push_statement(crate::mir::Statement {
            kind: StatementKind::Assign(Place::new(len_temp), Rvalue::Len(Place::new(list_local))),
            span: *span,
        });
        return Ok(());
    };
    let args = vec![Operand::Copy(Place::new(list_local))];
    emit_positional_call(ctx, &methods.length, args, len_temp, span)
}

#[allow(clippy::too_many_arguments)]
fn emit_loop_header(
    ctx: &mut LoweringContext,
    list_local: crate::mir::Local,
    iterable: Option<&IterableMethods>,
    idx_var: crate::mir::Local,
    idx_ty: &Type,
    body_bb: crate::mir::BasicBlock,
    exit_bb: crate::mir::BasicBlock,
    span: &Span,
) -> Result<(), LoweringError> {
    let len_temp = ctx.push_temp(idx_ty.clone(), *span);
    emit_loop_length(ctx, len_temp, list_local, iterable, span)?;
    branch_while_below(ctx, (idx_var, len_temp), (body_bb, exit_bb), span);
    Ok(())
}

/// End the loop's header with a branch to `body_bb` while `index` is below
/// `length`, else to `exit_bb`.
pub(super) fn branch_while_below(
    ctx: &mut LoweringContext,
    (index, length): (crate::mir::Local, crate::mir::Local),
    (body_bb, exit_bb): (crate::mir::BasicBlock, crate::mir::BasicBlock),
    span: &Span,
) {
    let cond_temp = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            Place::new(cond_temp),
            Rvalue::BinaryOp(
                BinOp::Lt,
                Box::new(Operand::Copy(Place::new(index))),
                Box::new(Operand::Copy(Place::new(length))),
            ),
        ),
        span: *span,
    });

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(cond_temp)),
            targets: vec![(Discriminant::bool_true(), body_bb)],
            otherwise: exit_bb,
        },
        *span,
    ));
}

/// Emit element load and secondary variable assignment within loop body.
/// Emit element load from collection within loop body.
fn emit_element_at_call(
    ctx: &mut LoweringContext,
    loop_var: crate::mir::Local,
    list_local: crate::mir::Local,
    idx_var: crate::mir::Local,
    element_at: &PositionalMethod,
    span: &Span,
) -> Result<(), LoweringError> {
    let args = vec![
        Operand::Copy(Place::new(list_local)),
        Operand::Copy(Place::new(idx_var)),
    ];
    emit_positional_call(ctx, element_at, args, loop_var, span)
}

/// Copy the pass's index into the loop's second variable.
pub(super) fn emit_secondary_loop_var(
    ctx: &mut LoweringContext,
    idx_local: crate::mir::Local,
    idx_var: crate::mir::Local,
    span: &Span,
) {
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            Place::new(idx_local),
            Rvalue::Use(Operand::Copy(Place::new(idx_var))),
        ),
        span: *span,
    });
}

/// Load the pass's element, and its index when bound.
fn emit_loop_body_element_load(
    ctx: &mut LoweringContext,
    bindings: &LoopBindings,
    list_local: crate::mir::Local,
    idx_var: crate::mir::Local,
    iterable: Option<&IterableMethods>,
    span: &Span,
) -> Result<(), LoweringError> {
    let loop_var = bindings.element;
    if let Some(methods) = iterable {
        emit_element_at_call(
            ctx,
            loop_var,
            list_local,
            idx_var,
            &methods.element_at,
            span,
        )?;
    } else {
        let mut indexed_place = Place::new(list_local);
        indexed_place
            .projection
            .push(crate::mir::PlaceElem::index(idx_var));
        ctx.push_statement(crate::mir::Statement {
            kind: StatementKind::Assign(
                Place::new(loop_var),
                Rvalue::Use(Operand::Copy(indexed_place)),
            ),
            span: *span,
        });
    }

    if let Some(secondary) = bindings.secondary {
        emit_secondary_loop_var(ctx, secondary, idx_var, span);
    }
    Ok(())
}

/// Lower one pass of the loop: load its bindings, then run the body.
///
/// The pass opens a scope of its own, inside the loop, that owns every managed
/// binding. Falling off the end of the body releases them through that scope,
/// and `break`, `continue` and `return` release them through the same scope's
/// early-exit cleanup, so each reference a pass reads is released exactly once
/// whichever way the pass ends.
fn lower_loop_pass(
    ctx: &mut LoweringContext,
    bindings: &LoopBindings,
    list_local: crate::mir::Local,
    idx_var: crate::mir::Local,
    iterable: Option<&IterableMethods>,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    for &local in &bindings.per_pass {
        ctx.push_statement(crate::mir::Statement {
            kind: StatementKind::StorageLive(Place::new(local)),
            span: *span,
        });
        ctx.register_scope_temp(local);
    }
    emit_loop_body_element_load(ctx, bindings, list_local, idx_var, iterable, span)?;
    lower_statement(ctx, body)?;
    ctx.pop_scope(*span);
    Ok(())
}

/// Emit the index increment and the jump back to the loop header.
pub(super) fn emit_loop_increment(
    ctx: &mut LoweringContext,
    idx_var: crate::mir::Local,
    idx_ty: &Type,
    header_bb: crate::mir::BasicBlock,
    span: &Span,
) {
    let one_lit = crate::ast::literal::IntegerLiteral::from_type_kind(&idx_ty.kind, 1)
        .unwrap_or(crate::ast::literal::IntegerLiteral::I64(1));
    let one = Operand::Constant(Box::new(Constant {
        span: *span,
        ty: idx_ty.clone(),
        literal: crate::ast::literal::Literal::Integer(one_lit),
    }));
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(
            Place::new(idx_var),
            Rvalue::BinaryOp(
                BinOp::Add,
                Box::new(Operand::Copy(Place::new(idx_var))),
                Box::new(one),
            ),
        ),
        span: *span,
    });

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: header_bb },
        *span,
    ));
}

/// Lower `for x in c` over a value the type checker's iteration plan walks
/// by position or through its iterator.
///
/// The plan is the one the checker settled for the `for` statement; the
/// types it names are written in a generic body's own parameters, so they are
/// read at the active instantiation.
fn lower_for_over_iterable(
    ctx: &mut LoweringContext,
    walked: (usize, &Expression),
    decls: &[VariableDeclaration],
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    let (statement, iterable) = walked;
    let plan = ctx
        .type_checker
        .recorded_iteration_plan(statement)
        .cloned()
        .ok_or_else(|| {
            LoweringError::internal(
                crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
                "a `for` loop over a collection reached lowering with no iteration plan"
                    .to_string(),
                *span,
            )
        })?;
    match plan {
        IterationPlan::Protocol(walk) => {
            let parts = (decls, iterable, body);
            if super::written_loop::lower_for_over_entry_slots(ctx, statement, parts, span)? {
                return Ok(());
            }
            let loop_parts = super::iterator_loop::IteratorLoop {
                decls,
                iterable,
                walk,
                body,
            };
            super::iterator_loop::lower_for_through_iterator(ctx, loop_parts, span)
        }
        IterationPlan::Indexed(access) => {
            let parts = (decls, iterable, body);
            if super::written_loop::lower_for_over_element_slots(ctx, statement, parts, span)? {
                return Ok(());
            }
            lower_for_by_position(ctx, span, decls, iterable, &access, body)
        }
    }
}

/// Lower `for x in c` over a sequence read by position: from index 0 while
/// the index is below its length, reading each element in place or through
/// the class's `element_at`.
fn lower_for_by_position(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    iterable: &Expression,
    access: &PositionalAccess,
    body: &Statement,
) -> Result<(), LoweringError> {
    ctx.push_scope();

    let iterable_ty = ctx.recorded_type(iterable.id);
    let index_ty = Type::new(TypeKind::Int, *span);
    let bindings = allocate_loop_variables(ctx, span, decls, &iterable_ty, Some(index_ty));
    let list_local = lower_loop_iterable(ctx, iterable, iterable_ty, span)?;
    name_loop_variables(ctx, decls, &bindings);

    let idx_ty = Type::new(TypeKind::Int, *span);
    let idx_var = start_index(ctx, &idx_ty, span);

    let header_bb = ctx.new_basic_block();
    let body_bb = ctx.new_basic_block();
    let increment_bb = ctx.new_basic_block();
    let exit_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: header_bb },
        *span,
    ));

    let iterable_methods = resolve_iterable_methods(ctx, iterable.id, access);

    ctx.set_current_block(header_bb);
    emit_loop_header(
        ctx,
        list_local,
        iterable_methods.as_ref(),
        idx_var,
        &idx_ty,
        body_bb,
        exit_bb,
        span,
    )?;

    ctx.enter_loop(exit_bb, increment_bb);
    ctx.set_current_block(body_bb);
    lower_loop_pass(
        ctx,
        &bindings,
        list_local,
        idx_var,
        iterable_methods.as_ref(),
        body,
        span,
    )?;
    lower_branch_into_join(ctx, None, increment_bb, *span)?;
    ctx.exit_loop();

    ctx.set_current_block(increment_bb);
    emit_loop_increment(ctx, idx_var, &idx_ty, header_bb, span);

    ctx.set_current_block(exit_bb);
    for name in &bindings.per_pass_names {
        ctx.unbind_name(name);
    }
    ctx.pop_scope(*span);
    Ok(())
}

/// A new index temp of type `idx_ty`, set to 0.
pub(super) fn start_index(
    ctx: &mut LoweringContext,
    idx_ty: &Type,
    span: &Span,
) -> crate::mir::Local {
    let idx_var = ctx.push_temp(idx_ty.clone(), *span);
    set_to_zero(ctx, idx_var, idx_ty, span);
    idx_var
}

/// Sets the index local `index`, of type `idx_ty`, to 0.
pub(super) fn set_to_zero(
    ctx: &mut LoweringContext,
    index: crate::mir::Local,
    idx_ty: &Type,
    span: &Span,
) {
    let zero_lit = crate::ast::literal::IntegerLiteral::from_type_kind(&idx_ty.kind, 0)
        .unwrap_or(crate::ast::literal::IntegerLiteral::I64(0));
    let zero = Operand::Constant(Box::new(Constant {
        span: *span,
        ty: idx_ty.clone(),
        literal: crate::ast::literal::Literal::Integer(zero_lit),
    }));
    assign(ctx, index, Rvalue::Use(zero), span);
}

/// Evaluate the loop's iterable into a temp the loop's scope owns, so the
/// reference is released when the loop ends — including by a `return` from
/// inside it. A buffer a kernel binds is iterated where it lives instead.
pub(super) fn lower_loop_iterable(
    ctx: &mut LoweringContext,
    iterable: &Expression,
    iterable_ty: Option<Type>,
    span: &Span,
) -> Result<crate::mir::Local, LoweringError> {
    if let Some(buffer) = bound_buffer(ctx, iterable) {
        return Ok(buffer);
    }
    let list_ty = iterable_ty.unwrap_or_else(|| Type::new(TypeKind::Void, *span));
    let list_local = ctx.push_temp(list_ty, *span);
    lower_expression(ctx, iterable, Some(Place::new(list_local)))?;
    if !ctx.borrowed_temps.contains(&list_local) && !ctx.is_owned_by_a_scope(list_local) {
        ctx.register_scope_temp(list_local);
    }
    Ok(list_local)
}

/// The buffer a device body's `iterable` names, when it names one the kernel
/// binds: device code reads a buffer in device storage in place and never
/// copies it whole, so the loop reads its elements there.
fn bound_buffer(ctx: &LoweringContext, iterable: &Expression) -> Option<crate::mir::Local> {
    let ExpressionKind::Identifier(name, _) = &iterable.node else {
        return None;
    };
    let local = match ctx.resolve_name(name)? {
        super::context::NameBinding::Local(local) => *local,
        super::context::NameBinding::ElementSlot(_) => return None,
    };
    let storage = ctx.body.local_decls.get(local.0)?.storage_class;
    let is_bound = matches!(
        storage,
        StorageClass::GpuGlobal | StorageClass::StorageBuffer
    );
    (ctx.body.is_gpu() && is_bound).then_some(local)
}

pub fn lower_for(
    ctx: &mut LoweringContext,
    (statement, span): (usize, &Span),
    decls: &[VariableDeclaration],
    iterable: &Expression,
    body: &Statement,
) -> Result<(), LoweringError> {
    // Support for: for i in start..end (range) AND for i in [items] (list)

    // Check for IterableObject (e.g., for i in [1,2,3] parsed as Range with IterableObject type)
    if let ExpressionKind::Range(iterable_expr, _, RangeExpressionType::IterableObject) =
        &iterable.node
    {
        if let Some(element_ty) = range_value_element(ctx, iterable_expr) {
            return lower_for_over_range_value(ctx, span, decls, iterable_expr, element_ty, body);
        }
        // The iterable is in the start position, delegate to list/array handling
        return lower_for_over_iterable(ctx, (statement, iterable_expr), decls, body, span);
    }

    // Also handle direct List expressions
    if let ExpressionKind::List(_) = &iterable.node {
        return lower_for_over_iterable(ctx, (statement, iterable), decls, body, span);
    }

    // Also handle direct Array expressions
    if let ExpressionKind::Array(_, _) = &iterable.node {
        return lower_for_over_iterable(ctx, (statement, iterable), decls, body, span);
    }

    let ExpressionKind::Range(start, end_opt, range_type) = &iterable.node else {
        return Err(LoweringError::unsupported_expression(
            "For loop only supports Range or List iterables".to_string(),
            *span,
        ));
    };
    let Some(end) = end_opt.as_ref() else {
        return Err(LoweringError::unsupported_expression(
            "Range iteration requires an upper bound".to_string(),
            *span,
        ));
    };
    let element_ty = ctx.recorded_type(start.id).ok_or_else(|| {
        LoweringError::internal(
            crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
            "a range in a `for` header reached lowering with no recorded element type".to_string(),
            *span,
        )
    })?;
    let range = WrittenRange {
        start,
        end,
        kind: range_type,
    };
    match ctx.type_checker.range_step(&element_ty) {
        Ok(ValueStepping::Machine) => {
            lower_for_over_written_range(ctx, span, &decls[0], range, element_ty, body)
        }
        Ok(ValueStepping::Method) => {
            lower_for_over_stepped_range(ctx, span, &decls[0], range, element_ty, body)
        }
        Ok(ValueStepping::Deferred) | Err(_) => Err(unsteppable_element(&element_ty, *span)),
    }
}

/// The blocks one pass of a range loop runs between: the body, the step that
/// follows it, where `continue` also goes, and the exit `break` takes.
pub(super) struct PassBlocks {
    pub body: crate::mir::BasicBlock,
    pub step: crate::mir::BasicBlock,
    pub exit: crate::mir::BasicBlock,
}

/// Lower `body` as one pass of a range loop: it starts at `blocks.body`,
/// `break` leaves to `blocks.exit`, and `continue` and the end of the pass go
/// to `blocks.step`.
pub(super) fn lower_range_pass(
    ctx: &mut LoweringContext,
    body: &Statement,
    blocks: &PassBlocks,
    span: &Span,
) -> Result<(), LoweringError> {
    ctx.enter_loop(blocks.exit, blocks.step);
    ctx.set_current_block(blocks.body);
    lower_pass_body(ctx, body, blocks.step, span)?;
    ctx.exit_loop();
    Ok(())
}

/// A range written in a `for` loop's header: its two bounds and whether it
/// includes its end.
pub(super) struct WrittenRange<'a> {
    pub start: &'a Expression,
    pub end: &'a Expression,
    pub kind: &'a RangeExpressionType,
}

/// The internal error raised when lowering is asked to step through a range of
/// `element` values, which the type checker refuses to step.
fn unsteppable_element(element: &Type, span: Span) -> LoweringError {
    LoweringError::internal(
        crate::diagnostics::DiagnosticCode::CgInternalCodegenError,
        format!("a range of `{element}` reached lowering to be stepped, but it cannot be stepped"),
        span,
    )
}

/// Lower `for i in start..end` over integers, which the machine steps by one
/// toward the end, up or down as the bounds say.
///
/// The start and then the end are evaluated before the loop variable is
/// bound, so a bound may read a name the variable shadows.
fn lower_for_over_written_range(
    ctx: &mut LoweringContext,
    span: &Span,
    decl: &VariableDeclaration,
    range: WrittenRange,
    loop_var_ty: Type,
    body: &Statement,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    let loop_var = ctx.alloc_local(decl.name.clone(), loop_var_ty.clone(), *span);
    let start_op = super::sequencing::lower_operand(ctx, range.start)?;
    assign(ctx, loop_var, Rvalue::Use(start_op), span);
    let end_local = range_end_once(ctx, range.end, span)?;
    ctx.bind_local_name(decl.name.clone(), loop_var);
    let inclusion = EndInclusion::of_written(range.kind)
        .ok_or_else(|| LoweringError::unsupported_range_type(*span))?;
    let integer_loop = IntegerRangeLoop {
        var: loop_var,
        var_ty: loop_var_ty,
        end: end_local,
        inclusion,
        inclusive_end: (*range.kind == RangeExpressionType::Inclusive).then_some(end_local),
        direction: RangeDirection::of_written(ctx, range.start, range.end),
    };
    lower_integer_range_loop(ctx, integer_loop, body, span)?;
    ctx.pop_scope(*span);
    Ok(())
}

/// A `for` loop over a range of integers whose variable already holds the
/// start and whose end is evaluated: how its passes test and step.
struct IntegerRangeLoop {
    var: crate::mir::Local,
    var_ty: Type,
    end: crate::mir::Local,
    inclusion: EndInclusion,
    /// The end the step leaves at before stepping; `None` when the range
    /// never reaches its end inside a pass.
    inclusive_end: Option<crate::mir::Local>,
    direction: RangeDirection,
}

/// Lower the loop `integer_loop` with `body` as each pass, leaving the
/// current block at its exit.
///
/// A direction known here builds that direction's loop alone. Otherwise the
/// start and the end are compared once, the loop going up is built, and a
/// copy of it going down is appended ([`copy_loop_downward`]); the comparison
/// picks the copy that runs.
fn lower_integer_range_loop(
    ctx: &mut LoweringContext,
    integer_loop: IntegerRangeLoop,
    body: &Statement,
    span: &Span,
) -> Result<(), LoweringError> {
    let IntegerRangeLoop { var, end, .. } = integer_loop;
    let pre_header = ctx.current_block;
    let rises = (integer_loop.direction == RangeDirection::ByValues)
        .then(|| emit_rises(ctx, (var, end), span));
    let advance = match integer_loop.direction {
        RangeDirection::Down => RangeAdvance::Down,
        RangeDirection::Up | RangeDirection::ByValues => RangeAdvance::Up,
    };
    let first_pass_local = ctx.body.local_decls.len();
    let header_bb = ctx.new_basic_block();
    let blocks = PassBlocks {
        body: ctx.new_basic_block(),
        step: ctx.new_basic_block(),
        exit: ctx.new_basic_block(),
    };
    if rises.is_none() {
        goto(ctx, header_bb, span);
    }

    // The header runs a pass while the variable has not passed the end.
    ctx.set_current_block(header_bb);
    let keep_going = emit_pass_test(ctx, advance, integer_loop.inclusion, (var, end), span);
    let keep_going = Operand::Copy(Place::new(keep_going));
    switch_on(ctx, keep_going, (blocks.body, blocks.exit), span);

    // `continue` goes to the step.
    lower_range_pass(ctx, body, &blocks, span)?;

    ctx.set_current_block(blocks.step);
    let step = RangeStep {
        loop_var: var,
        loop_var_ty: integer_loop.var_ty,
        advance,
        inclusive_end: integer_loop.inclusive_end,
        header_bb,
        exit_bb: blocks.exit,
    };
    emit_range_step(ctx, step, span);
    ctx.set_current_block(blocks.exit);
    let Some(rises) = rises else {
        return Ok(());
    };
    let upward = UpwardLoop {
        header: header_bb,
        exit: blocks.exit,
        var,
        end,
        first_pass_local,
        span: *span,
    };
    let down_entry = copy_loop_downward(ctx, &upward);
    ctx.set_current_block(pre_header);
    let rises = Operand::Copy(Place::new(rises));
    switch_on(ctx, rises, (header_bb, down_entry), span);
    ctx.set_current_block(blocks.exit);
    Ok(())
}

/// The end of a `for` or `forall` range, evaluated once before the first
/// iteration into a temporary of its own, which every test of the loop reads.
///
/// The end is a value the range yields once, like any operand, so a call
/// written there runs once and the body writing a binding the end names
/// changes no later test. It is copied even when it is a binding already,
/// since the body may write that binding.
pub(super) fn range_end_once(
    ctx: &mut LoweringContext,
    end: &Expression,
    span: &Span,
) -> Result<crate::mir::Local, LoweringError> {
    let end_op = super::sequencing::lower_operand(ctx, end)?;
    let end_ty = ctx
        .recorded_type(end.id)
        .unwrap_or_else(|| Type::new(TypeKind::Int, *span));
    let end_local = ctx.push_temp(end_ty, *span);
    assign(ctx, end_local, Rvalue::Use(end_op), span);
    Ok(end_local)
}

/// The element type of `iterable` when it is a range value — a range bound to
/// a name, passed in or returned, rather than written in the loop header.
pub(crate) fn range_value_element(ctx: &LoweringContext, iterable: &Expression) -> Option<Type> {
    let ty = ctx.recorded_type(iterable.id)?;
    let element = crate::ast::types::range_element_expression(&ty.kind)?;
    Some(ctx.resolved_argument_type(element))
}

/// Lower `for x in r` over a range value `r`, stepping as its element type
/// steps: the machine adds one to an integer, and any other `Steppable` type
/// gives its own `successor`.
fn lower_for_over_range_value(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    range_value: &Expression,
    element_ty: Type,
    body: &Statement,
) -> Result<(), LoweringError> {
    match ctx.type_checker.range_step(&element_ty) {
        Ok(ValueStepping::Machine) => {
            lower_for_over_integer_range_value(ctx, span, decls, range_value, element_ty, body)
        }
        Ok(ValueStepping::Method) => {
            let decl = &decls[0];
            lower_for_over_stepped_range_value(ctx, span, decl, range_value, element_ty, body)
        }
        Ok(ValueStepping::Deferred) | Err(_) => Err(unsteppable_element(&element_ty, *span)),
    }
}

/// Lower `for i in r` over a range value `r` of integers, which the machine
/// steps by one toward the end, up or down as the fields say.
///
/// A range value holds its start, its end and whether the end is included, so
/// the loop reads all three from it once, compares the start with the end,
/// and runs from the start while the variable has not passed the end, or is
/// at an included one. Each pass leaves at the end before stepping, as a
/// range written in the header does.
fn lower_for_over_integer_range_value(
    ctx: &mut LoweringContext,
    span: &Span,
    decls: &[VariableDeclaration],
    range_value: &Expression,
    element_ty: Type,
    body: &Statement,
) -> Result<(), LoweringError> {
    ctx.push_scope();
    let bounds = range_value_bounds(ctx, range_value, element_ty.clone(), span)?;
    let loop_var = ctx.push_local(decls[0].name.clone(), element_ty.clone(), *span);
    assign(ctx, loop_var, Rvalue::Use(bounds.start.clone()), span);
    let integer_loop = IntegerRangeLoop {
        var: loop_var,
        var_ty: element_ty,
        end: bounds.end,
        inclusion: EndInclusion::Flag(bounds.inclusive),
        // An exclusive range never reaches its end inside a pass, so leaving
        // at the end is right for both kinds.
        inclusive_end: Some(bounds.end),
        direction: RangeDirection::ByValues,
    };
    lower_integer_range_loop(ctx, integer_loop, body, span)?;
    ctx.pop_scope(*span);
    Ok(())
}

/// The parts of a range value a loop reads once: its start, and the locals
/// holding its end and whether the end is included.
struct RangeValueBounds {
    start: Operand,
    end: crate::mir::Local,
    inclusive: crate::mir::Local,
}

/// Evaluate `range_value` into a temp the loop's scope owns, typed as the
/// `Range<T>` it was recorded at, and read its end and inclusive flag into
/// locals of their own, each from the field the declaration places it in.
fn range_value_bounds(
    ctx: &mut LoweringContext,
    range_value: &Expression,
    element_ty: Type,
    span: &Span,
) -> Result<RangeValueBounds, LoweringError> {
    let parts = range_value_parts(ctx, range_value, span)?;
    let end = ctx.push_temp(element_ty, *span);
    assign(ctx, end, Rvalue::Use(parts.end), span);
    let inclusive = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    assign(ctx, inclusive, Rvalue::Use(parts.inclusive), span);
    Ok(RangeValueBounds {
        start: parts.start,
        end,
        inclusive,
    })
}

/// The three fields of a range value, each read in place from the temp the
/// value was evaluated into.
pub(super) struct RangeValueParts {
    pub start: Operand,
    pub end: Operand,
    pub inclusive: Operand,
}

/// Evaluate `range_value` into a temp the enclosing scope owns, typed as the
/// `Range<T>` it was recorded at, and name its fields in the places the
/// declaration puts them.
pub(super) fn range_value_parts(
    ctx: &mut LoweringContext,
    range_value: &Expression,
    span: &Span,
) -> Result<RangeValueParts, LoweringError> {
    let fields = range_fields(ctx, *span)?;
    let range_ty = ctx.resolved_type(range_value);
    let parts = ctx.push_temp(range_ty, *span);
    lower_expression(ctx, range_value, Some(Place::new(parts)))?;
    if !ctx.borrowed_temps.contains(&parts) && !ctx.is_owned_by_a_scope(parts) {
        ctx.register_scope_temp(parts);
    }
    let part = |index| {
        Operand::Copy(Place {
            local: parts,
            projection: vec![crate::mir::PlaceElem::Field(index)],
        })
    };
    Ok(RangeValueParts {
        start: part(fields.start),
        end: part(fields.end),
        inclusive: part(fields.inclusive),
    })
}

/// A new boolean local holding `left op right`.
fn compare_locals(
    ctx: &mut LoweringContext,
    op: BinOp,
    left: crate::mir::Local,
    right: crate::mir::Local,
    span: &Span,
) -> crate::mir::Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    let rvalue = Rvalue::BinaryOp(
        op,
        Box::new(Operand::Copy(Place::new(left))),
        Box::new(Operand::Copy(Place::new(right))),
    );
    assign(ctx, result, rvalue, span);
    result
}

/// The types a range membership test reads: the range's element type, and
/// the type the value and the bounds are compared at, the type holding both
/// that `>=` and `<` compare them at.
pub(crate) struct MembershipTypes {
    pub element: Type,
    pub compared: Type,
}

/// Lower `value in range_value` for a range of numbers into a boolean local.
///
/// A value is in a range when the range's `for` would visit it. A range
/// whose start is not above its end holds what is at or above the start and
/// below the end, or at an included end; one whose start is above its end
/// holds what is at or below the start and above the end, or at an included
/// end. Where both bounds are constants the direction is known here;
/// otherwise both answers are computed and the ends' order picks one. Every
/// comparison is one the value's type makes at the type it is compared at.
/// `value` is already lowered, before the range, and already of the compared
/// type. A range written as syntax (`x in a..b`) is never built: its bounds
/// are evaluated in order and compared against directly, the same on every
/// target.
pub(crate) fn lower_range_membership(
    ctx: &mut LoweringContext,
    value: Operand,
    range_value: &Expression,
    types: MembershipTypes,
    span: &Span,
) -> Result<crate::mir::Local, LoweringError> {
    let MembershipTypes { element, compared } = types;
    let value_local = ctx.push_temp(compared.clone(), *span);
    assign(ctx, value_local, Rvalue::Use(value), span);
    let (ends, inclusion, direction) = match written_range_parts(range_value) {
        Some((start_expr, end_expr, kind)) => {
            let inclusion = EndInclusion::of_written(kind)
                .ok_or_else(|| LoweringError::unsupported_range_type(*span))?;
            let start = lower_range_bound(ctx, start_expr, &compared)?;
            let end = lower_range_bound(ctx, end_expr, &compared)?;
            let direction = RangeDirection::of_written(ctx, start_expr, end_expr);
            ((start, end), inclusion, direction)
        }
        None => {
            let bounds = range_value_bounds(ctx, range_value, element.clone(), span)?;
            let start = converted_local(ctx, bounds.start, (&element, &compared), span);
            let end = Operand::Copy(Place::new(bounds.end));
            let end = converted_local(ctx, end, (&element, &compared), span);
            let inclusion = EndInclusion::Flag(bounds.inclusive);
            ((start, end), inclusion, RangeDirection::ByValues)
        }
    };
    let within = |ctx: &mut LoweringContext, down: bool| {
        within_span(ctx, value_local, ends, inclusion, down, span)
    };
    Ok(match direction {
        RangeDirection::Up => within(ctx, false),
        RangeDirection::Down => within(ctx, true),
        RangeDirection::ByValues => {
            let rising = within(ctx, false);
            let falling = within(ctx, true);
            let down = compare_locals(ctx, BinOp::Gt, ends.0, ends.1, span);
            let up = negated(ctx, Operand::Copy(Place::new(down)), *span);
            let up = assigned_local(ctx, up, span);
            let rising = compare_locals(ctx, BinOp::BitAnd, rising, up, span);
            let falling = compare_locals(ctx, BinOp::BitAnd, falling, down, span);
            compare_locals(ctx, BinOp::BitOr, rising, falling, span)
        }
    })
}

/// The local holding whether `value` lies between `start` and `end` going up
/// (`down` false: at or above the start, below the end) or going down (at or
/// below the start, above the end), at the end too when `inclusion` says so.
fn within_span(
    ctx: &mut LoweringContext,
    value: crate::mir::Local,
    (start, end): (crate::mir::Local, crate::mir::Local),
    inclusion: EndInclusion,
    down: bool,
    span: &Span,
) -> crate::mir::Local {
    let (from_start, short_of_end, past_end) = if down {
        (BinOp::Le, BinOp::Gt, BinOp::Ge)
    } else {
        (BinOp::Ge, BinOp::Lt, BinOp::Le)
    };
    let from_start = compare_locals(ctx, from_start, value, start, span);
    let before_end = match inclusion {
        EndInclusion::Excluded => compare_locals(ctx, short_of_end, value, end, span),
        EndInclusion::Included => compare_locals(ctx, past_end, value, end, span),
        EndInclusion::Flag(flag) => {
            let short = compare_locals(ctx, short_of_end, value, end, span);
            let at_end = compare_locals(ctx, BinOp::Eq, value, end, span);
            let at_included_end = compare_locals(ctx, BinOp::BitAnd, at_end, flag, span);
            compare_locals(ctx, BinOp::BitOr, short, at_included_end, span)
        }
    };
    compare_locals(ctx, BinOp::BitAnd, from_start, before_end, span)
}

/// A local holding `operand`: the local it reads whole, or a new one.
fn assigned_local(ctx: &mut LoweringContext, operand: Operand, span: &Span) -> crate::mir::Local {
    if let Operand::Copy(place) = &operand {
        if place.projection.is_empty() {
            return place.local;
        }
    }
    let local = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    assign(ctx, local, Rvalue::Use(operand), span);
    local
}

/// `op`, of the type `from`, read into a new local of the type `to`.
fn converted_local(
    ctx: &mut LoweringContext,
    op: Operand,
    (from, to): (&Type, &Type),
    span: &Span,
) -> crate::mir::Local {
    let (op, _) = super::dispatch::conform_operand_to_slot(ctx, op, from.clone(), to, *span);
    let local = ctx.push_temp(to.clone(), *span);
    assign(ctx, local, Rvalue::Use(op), span);
    local
}

/// Lower `value in range_value` over a range of `element`, a type that orders
/// through its `compare`, into a boolean local.
///
/// A value is in a range when the range's `for` would visit it, whichever way
/// the range runs. The value and each bound are evaluated once, left to
/// right. Then the ends are compared, `end < start` asked of the end, to learn
/// which way the range runs. Going up the test is `start <= value`, asked of
/// the start, then `value < end`, or `value <= end` when the end is included,
/// asked of the value; going down it is `start >= value`, then `value > end`,
/// or `value >= end`. The end is not compared with the value when the start
/// already rules the value out. A bound or a value built for the test is
/// released once every answer is in.
pub(crate) fn lower_compared_range_membership(
    ctx: &mut LoweringContext,
    value: &Expression,
    range_value: &Expression,
    element: Type,
    span: &Span,
) -> Result<crate::mir::Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let value_op = super::sequencing::lower_operand(ctx, value)?;
    let bounds = compared_bounds(ctx, range_value, span)?;
    let test = MembershipTest {
        value: (value_op, ctx.resolved_type(value)),
        holds: ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span),
        join: ctx.new_basic_block(),
        // The operands above stay alive across both comparisons, so neither
        // call may release them: each call's watermark sits above them.
        watermark: ctx.body.local_decls.len(),
        span: *span,
    };
    let falling = super::expression::binary_expr::lower_compare_call(
        ctx,
        &BinaryOp::LessThan,
        (bounds.end.clone(), &element),
        bounds.start.clone(),
        (*span, test.watermark),
    )?;
    let (down, up) = (ctx.new_basic_block(), ctx.new_basic_block());
    switch_on(ctx, falling, (down, up), span);
    for (block, direction) in [(up, Heading::Up), (down, Heading::Down)] {
        ctx.set_current_block(block);
        lower_directed_membership(ctx, &test, (&bounds, &element), direction)?;
    }
    ctx.set_current_block(test.join);
    for operand in [&test.value.0, &bounds.start, &bounds.end] {
        super::expression::binary_expr::release_membership_operand(ctx, operand, watermark, *span);
    }
    Ok(test.holds)
}

/// The bounds a membership test asks the element type's `compare` about,
/// each evaluated once, and how the test reads the end.
struct ComparedBounds {
    start: Operand,
    end: Operand,
    end_test: EndTest,
}

/// How a membership test compares the value with the end of the range.
pub(super) enum EndTest {
    /// A written range says whether it includes its end.
    Written(bool),
    /// A range value holds whether it does in this boolean local.
    Flag(crate::mir::Local),
}

/// What one range membership test carries from its first comparison to its
/// last: the value and its type, the local holding the answer, the block
/// every path ends in, and the watermark the comparisons release above.
struct MembershipTest {
    value: (Operand, Type),
    holds: crate::mir::Local,
    join: crate::mir::BasicBlock,
    watermark: usize,
    span: Span,
}

/// Evaluate the bounds of `range_value`: the two written expressions in
/// order, or the range value whose fields are read in place.
fn compared_bounds(
    ctx: &mut LoweringContext,
    range_value: &Expression,
    span: &Span,
) -> Result<ComparedBounds, LoweringError> {
    if let Some((start, end, kind)) = written_range_parts(range_value) {
        if let Some(inclusive) = written_inclusivity(kind) {
            let start = super::sequencing::lower_operand(ctx, start)?;
            let end = super::sequencing::lower_operand(ctx, end)?;
            return Ok(ComparedBounds {
                start,
                end,
                end_test: EndTest::Written(inclusive),
            });
        }
    }
    let parts = range_value_parts(ctx, range_value, span)?;
    let inclusive = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
    assign(ctx, inclusive, Rvalue::Use(parts.inclusive), span);
    Ok(ComparedBounds {
        start: parts.start,
        end: parts.end,
        end_test: EndTest::Flag(inclusive),
    })
}

/// Which way a membership test reads its range, once the ends' order is
/// known.
#[derive(Clone, Copy)]
enum Heading {
    /// The start is not after the end.
    Up,
    /// The start is after the end.
    Down,
}

/// Test the value against a range running `direction`: the start first, and
/// the end only when the start lets the value in. Going up, the value is in
/// when the start is at or before it and it is before the end (or at an
/// included end); going down, when the start is at or after it and it is
/// after the end (or at an included end).
fn lower_directed_membership(
    ctx: &mut LoweringContext,
    test: &MembershipTest,
    (bounds, element): (&ComparedBounds, &Type),
    direction: Heading,
) -> Result<(), LoweringError> {
    let span = test.span;
    let toward_value = match direction {
        Heading::Up => BinaryOp::LessThanEqual,
        Heading::Down => BinaryOp::GreaterThanEqual,
    };
    let from_start = super::expression::binary_expr::lower_compare_call(
        ctx,
        &toward_value,
        (bounds.start.clone(), element),
        test.value.0.clone(),
        (span, test.watermark),
    )?;
    let (at_end, outside) = (ctx.new_basic_block(), ctx.new_basic_block());
    switch_on(ctx, from_start, (at_end, outside), &span);
    ctx.set_current_block(outside);
    hold(ctx, test, false_operand(span));
    ctx.set_current_block(at_end);
    lower_end_test(ctx, test, bounds, direction)
}

/// Compare the value with the end the way `bounds` says, in the direction
/// the range runs, and hold the answer.
fn lower_end_test(
    ctx: &mut LoweringContext,
    test: &MembershipTest,
    bounds: &ComparedBounds,
    direction: Heading,
) -> Result<(), LoweringError> {
    let (short_of_end, through_end) = match direction {
        Heading::Up => (BinaryOp::LessThan, BinaryOp::LessThanEqual),
        Heading::Down => (BinaryOp::GreaterThan, BinaryOp::GreaterThanEqual),
    };
    let inclusive = match bounds.end_test {
        EndTest::Written(true) => return hold_ordering(ctx, test, through_end, bounds.end.clone()),
        EndTest::Written(false) => {
            return hold_ordering(ctx, test, short_of_end, bounds.end.clone())
        }
        EndTest::Flag(inclusive) => inclusive,
    };
    let at_most = ctx.new_basic_block();
    let below = ctx.new_basic_block();
    let flag = Operand::Copy(Place::new(inclusive));
    switch_on(ctx, flag, (at_most, below), &test.span);
    ctx.set_current_block(at_most);
    hold_ordering(ctx, test, through_end, bounds.end.clone())?;
    ctx.set_current_block(below);
    hold_ordering(ctx, test, short_of_end, bounds.end.clone())
}

/// Hold `value op end` as the answer of the membership test.
fn hold_ordering(
    ctx: &mut LoweringContext,
    test: &MembershipTest,
    op: BinaryOp,
    end: Operand,
) -> Result<(), LoweringError> {
    let (value, value_ty) = &test.value;
    let answer = super::expression::binary_expr::lower_compare_call(
        ctx,
        &op,
        (value.clone(), value_ty),
        end,
        (test.span, test.watermark),
    )?;
    hold(ctx, test, answer);
    Ok(())
}

/// The boolean `false`, the answer for a value below the start.
fn false_operand(span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::Boolean, span),
        literal: crate::ast::literal::Literal::Boolean(false),
    }))
}

/// Write `answer` into the test's answer local and go to its join.
fn hold(ctx: &mut LoweringContext, test: &MembershipTest, answer: Operand) {
    assign(ctx, test.holds, Rvalue::Use(answer), &test.span);
    goto(ctx, test.join, &test.span);
}

/// End the current block by going to `when_true` when `discr` holds and to
/// `otherwise` when it does not.
pub(super) fn switch_on(
    ctx: &mut LoweringContext,
    discr: Operand,
    (when_true, otherwise): (crate::mir::BasicBlock, crate::mir::BasicBlock),
    span: &Span,
) {
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr,
            targets: vec![(Discriminant::bool_true(), when_true)],
            otherwise,
        },
        *span,
    ));
}

/// The start, the end and the kind of `range_value` when it is range syntax
/// with both bounds written; `None` for a range value.
fn written_range_parts(
    range_value: &Expression,
) -> Option<(&Expression, &Expression, &RangeExpressionType)> {
    let ExpressionKind::Range(start, Some(end), kind) = &range_value.node else {
        return None;
    };
    Some((start, end, kind))
}

/// A bound of range syntax read, the moment it is evaluated, into a local of
/// the type membership compares at. Testing membership in range syntax
/// compares against its bounds directly, so it builds no range value: a
/// kernel has no layout for one.
fn lower_range_bound(
    ctx: &mut LoweringContext,
    bound: &Expression,
    compared: &Type,
) -> Result<crate::mir::Local, LoweringError> {
    let op = super::sequencing::lower_operand(ctx, bound)?;
    let op_ty = ctx.resolved_type(bound);
    Ok(converted_local(ctx, op, (&op_ty, compared), &bound.span))
}

/// Append `local = rvalue` to the current block.
pub(super) fn assign(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    rvalue: Rvalue,
    span: &Span,
) {
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::Assign(Place::new(local), rvalue),
        span: *span,
    });
}

/// End the current block with a jump to `target`.
pub(super) fn goto(ctx: &mut LoweringContext, target: crate::mir::BasicBlock, span: &Span) {
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, *span));
}

/// The step at the end of one pass of a range loop.
pub(crate) struct RangeStep {
    pub loop_var: crate::mir::Local,
    pub loop_var_ty: Type,
    /// Which way the variable moves.
    pub advance: RangeAdvance,
    /// The local holding the end of an inclusive range; `None` for an
    /// exclusive one.
    pub inclusive_end: Option<crate::mir::Local>,
    pub header_bb: crate::mir::BasicBlock,
    pub exit_bb: crate::mir::BasicBlock,
}

/// Move a range loop's variable one value toward its end and go back to its
/// header.
///
/// An inclusive range leaves once the variable has reached its end, before
/// stepping: the end may be its type's maximum or minimum, and one past it
/// does not exist. An exclusive range never steps past an end it has not
/// reached, so it steps directly.
pub(crate) fn emit_range_step(ctx: &mut LoweringContext, step: RangeStep, span: &Span) {
    if let Some(end) = step.inclusive_end {
        let at_end = ctx.push_temp(Type::new(TypeKind::Boolean, *span), *span);
        ctx.push_statement(crate::mir::Statement {
            kind: StatementKind::Assign(
                Place::new(at_end),
                Rvalue::BinaryOp(
                    BinOp::Eq,
                    Box::new(Operand::Copy(Place::new(step.loop_var))),
                    Box::new(Operand::Copy(Place::new(end))),
                ),
            ),
            span: *span,
        });
        let advance_bb = ctx.new_basic_block();
        ctx.set_terminator(Terminator::new(
            TerminatorKind::SwitchInt {
                discr: Operand::Copy(Place::new(at_end)),
                targets: vec![(Discriminant::bool_true(), step.exit_bb)],
                otherwise: advance_bb,
            },
            *span,
        ));
        ctx.set_current_block(advance_bb);
    }
    emit_advance(ctx, step.advance, step.loop_var, &step.loop_var_ty, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: step.header_bb,
        },
        *span,
    ));
}
