// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a `match` that binds slots of its subject as places: a name
//! written `var` in the payload of a variant (`Some(var cur)`,
//! `Shape.Circle(var r)`) or in an element of a tuple or a payload of a
//! variant that payload holds (`Some((var a, b))`), over a value held in a
//! `var`, an `out` parameter or a field or an element of one.
//!
//! Such a match holds no copy of its subject. A copy would hold a second
//! reference to the payload, so every write through `cur` would find the
//! payload shared and copy it first, landing in the copy. The match lowers
//! the path to the subject once, each index on it held in a temp
//! (`unshare.rs` `lower_matched_path`), switches on the subject read
//! through that path, and binds each `var` name to its slot, with no local
//! of its own ([`super::super::context::NameBinding::ElementSlot`]): the
//! payload of an optional is its field 0, element `i` of a tuple its field
//! `i`, and payload field `k` of a variant `V` the typed place `.<V>k`
//! (`PlaceElem::VariantField`), each a projection of the slot it sits in.
//! A mention of a slot reads it where it stands; a write through it makes
//! every value on the path the program's own first, outermost first, the
//! payload included, so a value another name shares is copied once and that
//! name keeps what it held; an enum held as a counted block is copied as
//! the variant its arm matched. An `out` argument through a slot hands the callee the slot's
//! address (`out_places.rs`). A recursive insert therefore descends without
//! copying a node: each level makes its node unique once, where it was
//! already unique, and hands the child slot down.
//!
//! An arm whose pattern also binds a copy (`Some((var a, b))`) reads the
//! subject into a temp of its own when it is entered, binds the copies
//! through it, and binds the `var` names to their slots beside them.
//! Another arm of the same match that binds no `var` name does the same;
//! an arm binding nothing reads nothing.
//!
//! The type checker refuses a write that replaces the subject while a slot
//! name is still used after it, so each slot names a payload of the variant
//! its arm matched wherever it is read.

use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::helpers::{
    is_option_some_pattern, resolve_argument_type, variant_payload_slots,
};
use crate::type_checker::expressions::constant_guards::AlternativeTest;

use super::unshare::ElementPath;

/// Whether `pattern` binds a name written `var`, at any depth.
fn binds_slot(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::PlaceBinding(_) => true,
        Pattern::EnumVariant(_, parts) | Pattern::Tuple(parts) => parts.iter().any(binds_slot),
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => false,
    }
}

/// Whether binding `pattern` needs nothing but its slots: every position
/// in it is a `var` name, a discard or a tuple of those, so the arm neither
/// tests a nested pattern nor reads a copy out of the subject.
fn binds_only_slots(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::PlaceBinding(_) | Pattern::Default => true,
        Pattern::Identifier(name) => name == "_",
        Pattern::Tuple(parts) => parts.iter().all(binds_only_slots),
        Pattern::EnumVariant(..)
        | Pattern::Literal(_)
        | Pattern::Regex(_)
        | Pattern::Member(..) => false,
    }
}

/// Whether an arm of `branches` binds a slot of the subject as a place.
pub(super) fn binds_payload_place(branches: &[MatchBranch]) -> bool {
    (branches.iter().flat_map(|branch| &branch.patterns)).any(binds_slot)
}

/// Binds the patterns of `branch`, an arm of a match on the value `subject`
/// names: each `var` name names its slot; any other pattern binding a name
/// or testing a payload binds through a read of the subject held for the
/// arm, as an arm of a match holding its subject does, each pattern passing
/// its test among `tests`.
pub(super) fn bind_place_arm(
    ctx: &mut LoweringContext,
    (branch, tests): (&MatchBranch, &[Option<AlternativeTest>]),
    subject: &ElementPath,
    span: Span,
    fallthrough: super::match_expr::Fallthrough,
) -> Result<(), LoweringError> {
    if let [pattern] = branch.patterns.as_slice() {
        if binds_slot(pattern) {
            if !matched_parts(pattern).all(binds_only_slots) {
                let held = subject.hold_value(ctx, span);
                let arm = (branch, tests);
                super::match_expr::bind_arm_patterns(ctx, arm, held, span, fallthrough)?;
            }
            return bind_slots(ctx, pattern, subject, span);
        }
    }
    if branch.patterns.iter().all(reads_nothing) {
        return Ok(());
    }
    let held = subject.hold_value(ctx, span);
    super::match_expr::bind_arm_patterns(ctx, (branch, tests), held, span, fallthrough)
}

/// The parts of `pattern`, written at the top of an arm, that read the
/// subject past which variant it is: a variant's payloads, a tuple's
/// elements, or the pattern itself.
fn matched_parts(pattern: &Pattern) -> impl Iterator<Item = &Pattern> {
    let parts = match pattern {
        Pattern::EnumVariant(_, parts) | Pattern::Tuple(parts) => parts.as_slice(),
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => std::slice::from_ref(pattern),
    };
    parts.iter()
}

/// Binds every `var` name in `pattern`, matched against the value `slot`
/// names, to the slot it stands at.
fn bind_slots(
    ctx: &mut LoweringContext,
    pattern: &Pattern,
    slot: &ElementPath,
    span: Span,
) -> Result<(), LoweringError> {
    match pattern {
        Pattern::PlaceBinding(name) => {
            ctx.bind_slot_name(name, slot.clone());
            Ok(())
        }
        Pattern::Tuple(parts) => bind_element_slots(ctx, parts, slot, span),
        Pattern::EnumVariant(parent, payloads) => {
            if is_option_some_pattern(ctx.type_checker, slot.ty(), parent) {
                let Some(payload) = payloads.first() else {
                    return Ok(());
                };
                let inner = optional_payload_type(slot.ty(), span)?;
                return bind_slots(ctx, payload, &slot.payload(inner), span);
            }
            bind_variant_slots(ctx, (parent, payloads), slot, span)
        }
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => Ok(()),
    }
}

/// Binds the `var` names in `parts`, the elements of a tuple pattern, each
/// to the slot of its element of the tuple `slot` names.
fn bind_element_slots(
    ctx: &mut LoweringContext,
    parts: &[Pattern],
    slot: &ElementPath,
    span: Span,
) -> Result<(), LoweringError> {
    let TypeKind::Tuple(elements) = &slot.ty().kind else {
        return Err(unplaced_slot(
            "a tuple pattern over a value that is no tuple",
            span,
        ));
    };
    let elements = elements.clone();
    for (index, part) in parts
        .iter()
        .enumerate()
        .filter(|(_, part)| binds_slot(part))
    {
        let declared = (elements.get(index))
            .ok_or_else(|| unplaced_slot("a tuple pattern longer than its tuple", span))?;
        let ty = resolve_argument_type(ctx.type_checker, declared);
        bind_slots(ctx, part, &slot.part(index, ty), span)?;
    }
    Ok(())
}

/// Binds the `var` names in `payloads`, the payload patterns of the variant
/// `parent` names, each to the slot of its payload field of that variant of
/// the enum `slot` names: a typed place of the variant, which the arm has
/// proven the enum holds.
fn bind_variant_slots(
    ctx: &mut LoweringContext,
    (parent, payloads): (&Pattern, &[Pattern]),
    slot: &ElementPath,
    span: Span,
) -> Result<(), LoweringError> {
    let (variant, types) = variant_payload_slots(ctx, parent, &slot.ty().kind)
        .ok_or_else(|| unplaced_slot("a variant its enum does not declare", span))?;
    for (field, payload) in (payloads.iter().enumerate()).filter(|(_, part)| binds_slot(part)) {
        let ty = (types.get(field).cloned())
            .ok_or_else(|| unplaced_slot("a pattern longer than its variant's payload", span))?;
        bind_slots(
            ctx,
            payload,
            &slot.variant_field((variant, field), ty),
            span,
        )?;
    }
    Ok(())
}

/// Whether `pattern`, written at the top of an arm, reads nothing of the
/// subject past which value it is: a literal, a variant named without a
/// payload, or `default`.
fn reads_nothing(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Literal(_) | Pattern::Member(..) | Pattern::Default => true,
        Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Tuple(_)
        | Pattern::Regex(_)
        | Pattern::EnumVariant(..) => false,
    }
}

/// The type of the payload of the optional type `subject_ty`.
fn optional_payload_type(subject_ty: &Type, span: Span) -> Result<Type, LoweringError> {
    let TypeKind::Option(inner) = &subject_ty.kind else {
        return Err(unplaced_slot(
            "a `Some` pattern over a value that is not optional",
            span,
        ));
    };
    Ok(inner.as_ref().clone())
}

/// The internal error for a `var` name in a pattern, `what` saying why its
/// slot cannot be found; the type checker refuses each such pattern first.
fn unplaced_slot(what: &str, span: Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirValidationFailed,
        format!("a `var` pattern names a slot through {what}, which the type checker refuses"),
        span,
    )
}
