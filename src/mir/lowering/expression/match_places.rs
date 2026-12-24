// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Lowering of a `match` that binds the payload of its subject as a place:
//! `Some(var cur)` over an optional held in a `var`, an `out` parameter or
//! a field or an element of one.
//!
//! Such a match holds no copy of its subject. A copy would hold a second
//! reference to the payload, so every write through `cur` would find the
//! payload shared and copy it first, landing in the copy. The match lowers
//! the path to the subject once, each index on it held in a temp
//! (`unshare.rs` `lower_matched_path`), switches on the subject read
//! through that path, and binds `cur` to the payload's slot, field 0 of the
//! optional, with no local of its own
//! ([`super::super::context::NameBinding::ElementSlot`]). A mention of
//! `cur` reads the payload where it stands; a write through it makes every
//! value on the path the program's own first, outermost first, the payload
//! included, so a value another name shares is copied once and that name
//! keeps what it held, and an `out` argument through it hands the callee
//! the slot's address (`out_places.rs`). A recursive insert therefore
//! descends without copying a node: each level makes its node unique once,
//! where it was already unique, and hands the child slot down.
//!
//! Another arm of the same match that binds a copy (`Some(x)`, a name, a
//! nested pattern) reads the subject into a temp of its own when it is
//! entered, which its scope releases; an arm binding nothing reads nothing.
//!
//! The type checker refuses a write that replaces the subject while `cur`
//! is still used after it, so the slot `cur` names is the payload of a
//! present optional wherever it is read.

use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::helpers::is_option_some_pattern;
use crate::mir::BasicBlock;

use super::unshare::ElementPath;

/// The name `pattern`, matched against a value of type `subject_ty`, binds
/// as the payload place of that optional: `cur` in `Some(var cur)`.
fn payload_place_name<'p>(
    ctx: &LoweringContext,
    pattern: &'p Pattern,
    subject_ty: &Type,
) -> Option<&'p str> {
    let Pattern::EnumVariant(parent, payloads) = pattern else {
        return None;
    };
    let [Pattern::PlaceBinding(name)] = payloads.as_slice() else {
        return None;
    };
    is_option_some_pattern(ctx.type_checker, subject_ty, parent).then_some(name.as_str())
}

/// Whether an arm of `branches`, matched against a value of type
/// `subject_ty`, binds the payload of the subject as a place.
pub(super) fn binds_payload_place(
    ctx: &LoweringContext,
    branches: &[MatchBranch],
    subject_ty: &Type,
) -> bool {
    (branches.iter().flat_map(|branch| &branch.patterns))
        .any(|pattern| payload_place_name(ctx, pattern, subject_ty).is_some())
}

/// Binds the patterns of `branch`, an arm of a match on the optional
/// `subject` names: a payload place names the payload's slot; any other
/// pattern binding a name or testing a payload binds through a read of the
/// subject held for the arm, as an arm of a match holding its subject does.
pub(super) fn bind_place_arm(
    ctx: &mut LoweringContext,
    branch: &MatchBranch,
    subject: &ElementPath,
    span: Span,
    fallthrough: BasicBlock,
) -> Result<(), LoweringError> {
    if let [pattern] = branch.patterns.as_slice() {
        if let Some(name) = payload_place_name(ctx, pattern, subject.ty()) {
            let payload = payload_type(subject.ty(), span)?;
            ctx.bind_slot_name(name, subject.payload(payload));
            return Ok(());
        }
    }
    if branch.patterns.iter().all(reads_nothing) {
        return Ok(());
    }
    let held = subject.hold_value(ctx, span);
    super::match_expr::bind_arm_patterns(ctx, branch, held, span, fallthrough)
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
fn payload_type(subject_ty: &Type, span: Span) -> Result<Type, LoweringError> {
    let TypeKind::Option(inner) = &subject_ty.kind else {
        return Err(LoweringError::internal(
            crate::diagnostics::DiagnosticCode::MirValidationFailed,
            "a payload binding names the payload of a value that is not optional",
            span,
        ));
    };
    Ok(inner.as_ref().clone())
}
