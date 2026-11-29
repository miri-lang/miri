// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a resource variable held by path: one that borrows a value
//! read out of a place on some paths and holds a value of its own on others
//! (`var y = l[0]`, then, in a nested block, `y = Handle(9)`), as the type
//! checker records it ([`crate::type_checker::TypeChecker::holds_by_path`]).
//!
//! After the nested block the name reaches either value, so one local cannot
//! both borrow and own. The variable stays a borrow on every path, and the
//! values of its own live in a slot declared beside it
//! ([`crate::mir::LocalDecl::holds_for`]):
//!
//! - a value of its own is stored into the slot, releasing what the slot
//!   held, and the variable then borrows it: `slot = v; y = copy slot`;
//! - a borrowed value is copied into the variable as any borrow is, and the
//!   slot's value is released there, the store replacing it:
//!   `y = copy l[1]; StorageDead(slot); StorageLive(slot)`;
//! - a site consuming the variable (`y.drop()`, a keeper, a store) consumes
//!   the slot, which the type checker admits only where the variable holds a
//!   value of its own on every path;
//! - the slot ends where the variable's scope ends, releasing the value it
//!   still holds. A path that never stored into it leaves it holding nothing,
//!   which drop elaboration follows ([`crate::mir::drop_elaboration`]).
//!
//! So each value has one holder: the element its list, the value of its own
//! the slot.

use crate::ast::expression::Expression;
use crate::ast::statement::VariableDeclaration;
use crate::error::syntax::Span;
use crate::mir::{Local, Operand, Place, Rvalue, Statement, StatementKind};

use super::LoweringContext;

/// Declares the slot `variable`, declared by `decl`, keeps its values of its
/// own in, when the type checker records it as held by path.
pub(crate) fn declare_owner_slot(
    ctx: &mut LoweringContext,
    variable: Local,
    decl: &VariableDeclaration,
    span: Span,
) {
    if !ctx.type_checker.holds_by_path(decl.name_span) {
        return;
    }
    let ty = ctx.body.local_decls[variable.0].ty.clone();
    let slot = ctx.alloc_local(format!("{}$own", decl.name), ty, span);
    let slot_decl = &mut ctx.body.local_decls[slot.0];
    slot_decl.is_user_variable = false;
    slot_decl.holds_for = Some(variable);
    ctx.owner_slots.insert(variable, slot);
}

/// The local a definition of `variable` stores `value` into: its owner slot
/// for a value of its own, the variable itself for a borrow or for a
/// variable not held by path.
pub(crate) fn store_target(ctx: &LoweringContext, variable: Local, value: &Expression) -> Local {
    match ctx.owner_slots.get(&variable) {
        Some(&slot) if !ctx.type_checker.defines_a_borrow(value) => slot,
        Some(_) | None => variable,
    }
}

/// The local a site consuming `variable` takes: its owner slot when it is
/// held by path, which holds the value the variable reads.
pub(crate) fn consumed_local(ctx: &LoweringContext, variable: Local) -> Local {
    ctx.owner_slots.get(&variable).copied().unwrap_or(variable)
}

/// Completes a definition of `variable` that stored into `target`
/// ([`store_target`]): the variable borrows a value stored in its slot, and
/// a borrow stored into the variable itself releases what the slot held. A
/// first definition, by the declaration, finds the slot holding nothing.
pub(crate) fn complete_definition(
    ctx: &mut LoweringContext,
    (variable, target): (Local, Local),
    first: bool,
    span: Span,
) {
    let Some(&slot) = ctx.owner_slots.get(&variable) else {
        return;
    };
    if target == slot {
        let read = Rvalue::Use(Operand::Copy(Place::new(slot)));
        let kind = if first {
            StatementKind::Assign(Place::new(variable), read)
        } else {
            StatementKind::Reassign(Place::new(variable), read)
        };
        ctx.push_statement(Statement { kind, span });
    } else if !first {
        ctx.push_statement(Statement {
            kind: StatementKind::storage_dead(Place::new(slot)),
            span,
        });
        ctx.push_statement(Statement {
            kind: StatementKind::StorageLive(Place::new(slot)),
            span,
        });
    }
}
