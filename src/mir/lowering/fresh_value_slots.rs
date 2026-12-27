// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a branching value that lends a binding on one path and
//! builds a value of its own on another (`look(t if c else Token(6))`), as
//! the type checker records it
//! ([`crate::type_checker::TypeChecker::lends_beside_a_fresh_value`]).
//!
//! The temporary holding the whole value reads either, so it cannot both
//! borrow what it is lent and own what it is built. It borrows on every
//! path, and the value built lives in a slot declared beside it
//! ([`crate::mir::LocalDecl::holds_for`]), as a variable held by path keeps
//! its values of its own ([`super::held_by_path`]):
//!
//! - the slot's storage starts before the branches, holding nothing;
//! - a branch building a value stores it into the slot, and the temporary
//!   then borrows it: `slot = Token(6); value = copy slot`;
//! - a branch reading a binding is copied into the temporary as any borrow
//!   is, leaving the slot holding nothing on that path;
//! - a branch that branches again stores its own branches into the same
//!   temporary, each by the rule above;
//! - the slot ends where the temporary ends, right after the call it is
//!   handed to, releasing the value built on the path that built one. Drop
//!   elaboration follows the path that left it empty
//!   ([`crate::mir::drop_elaboration`]).
//!
//! So the binding keeps its one holder, and the value built is released
//! right after its last use, not at the end of the scope.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::Type;
use crate::error::syntax::Span;
use crate::mir::{Local, Place, StatementKind};
use crate::type_checker::TypeChecker;

use super::LoweringContext;

/// How one branch value is stored into the temporary holding a branching
/// value.
pub(crate) enum BranchStore {
    /// Into the temporary itself.
    Direct,
    /// Into the slot beside it, which the temporary then borrows.
    Slot(Local),
    /// A value that branches again, each of its branches stored into the
    /// same temporary.
    Nested,
}

/// The temporary of type `ty` holding the whole of `value`, a conditional or
/// a match, with the slot beside it for the value one path builds when
/// `value` is a resource lending a place beside it in the copy of the body
/// being lowered: a binding a branch hands to a method of an open type is
/// lent only at the copies whose method reads it.
pub(crate) fn branch_value_holder(
    ctx: &mut LoweringContext,
    ty: Type,
    value: &Expression,
) -> Local {
    let holder = ctx.push_temp(ty.clone(), value.span);
    let is_resource = ctx.type_checker.resource_types().holds(&ty.kind);
    let consumes_here = |leaf: &Expression| super::variable::is_consumed_here(ctx, leaf);
    if is_resource && (ctx.type_checker).lends_beside_a_fresh_value(value, consumes_here) {
        declare_fresh_value_slot(ctx, holder, ty, value.span);
    }
    holder
}

/// Declares the slot of type `ty` beside `holder`, its storage started
/// before the branches.
fn declare_fresh_value_slot(ctx: &mut LoweringContext, holder: Local, ty: Type, span: Span) {
    let slot = ctx.push_temp(ty, span);
    ctx.body.local_decls[slot.0].holds_for = Some(holder);
    ctx.push_statement(crate::mir::Statement {
        kind: StatementKind::StorageLive(Place::new(slot)),
        span,
    });
    ctx.fresh_value_slots.insert(holder, slot);
}

/// How the branch value `value`, any but a block, which lowering opens
/// first, is stored into `holder`.
pub(crate) fn branch_store(
    ctx: &LoweringContext,
    holder: Local,
    value: &Expression,
) -> BranchStore {
    let Some(&slot) = ctx.fresh_value_slots.get(&holder) else {
        return BranchStore::Direct;
    };
    if matches!(
        value.node,
        ExpressionKind::Conditional(..) | ExpressionKind::Match(..)
    ) {
        BranchStore::Nested
    } else if TypeChecker::builds_a_value(value) {
        BranchStore::Slot(slot)
    } else {
        BranchStore::Direct
    }
}

/// Ends the slot beside `holder`, when it has one, right after `holder`
/// ends.
pub(crate) fn end_fresh_value_slot(ctx: &mut LoweringContext, holder: Local, span: Span) {
    if let Some(&slot) = ctx.fresh_value_slots.get(&holder) {
        ctx.push_statement(crate::mir::Statement {
            kind: StatementKind::storage_dead(Place::new(slot)),
            span,
        });
    }
}
