// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a value put back over an entry of a container is the one the
//! container lent for that entry.
//!
//! An entry point that puts a value back ([`ParamUse::PutsBack`]) takes no
//! reference and releases none: the references among the bytes were the
//! entry's while they were away. That holds only of the value a lookup of the
//! same container under the same key lent, wherever it has been written since.
//! Any other value put there would leave the entry's references unreleased and
//! count its own once for two holders.
//!
//! [`ParamUse::PutsBack`]: crate::runtime_effects::ParamUse::PutsBack

use super::{local_display_name, VerificationViolation};
use crate::mir::{Body, Operand, Place, Terminator, TerminatorKind};

/// Every call in `body` putting a value back that no lookup of the same
/// container under the same key lent, or that something else gave its local.
pub fn verify_lent_entries(body: &Body) -> Vec<VerificationViolation> {
    let terminators = || (body.basic_blocks.iter()).filter_map(|data| data.terminator.as_ref());
    let mut violations = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        let Some(put) = data.terminator.as_ref().and_then(put_back) else {
            continue;
        };
        let (container, key, value) = put;
        let mut lookups = terminators()
            .filter(|terminator| lands_in(terminator) == Some(value))
            .peekable();
        let is_lent = value.projection.is_empty()
            && lookups.peek().is_some()
            && lookups.all(|terminator| lends(terminator, (container, key)));
        if !is_lent {
            violations.push(VerificationViolation {
                local: value.local,
                local_name: local_display_name(body, value.local),
                message: format!(
                    "bb{block} puts `{value}` back into `{container}`, which did not lend it \
                     under that key"
                ),
            });
        }
    }
    violations
}

/// The container, the key and the value of a call putting a value back.
fn put_back(terminator: &Terminator) -> Option<(&Place, &Operand, &Place)> {
    let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
        return None;
    };
    let position = func.called_runtime_effect()?.put_back_position()?;
    Some((
        args.first()?.place()?,
        args.get(1)?,
        args.get(position)?.place()?,
    ))
}

/// The place the result of a call ending a block lands in.
fn lands_in(terminator: &Terminator) -> Option<&Place> {
    match &terminator.kind {
        TerminatorKind::Call { destination, .. }
        | TerminatorKind::VirtualCall { destination, .. } => Some(destination),
        TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => None,
    }
}

/// Whether `terminator` looks up what `container` holds under `key`, handing
/// back a borrow of it.
fn lends(terminator: &Terminator, (container, key): (&Place, &Operand)) -> bool {
    let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
        return false;
    };
    let is_lookup =
        (func.called_runtime_effect()).is_some_and(|effect| effect.hands_back_a_borrow());
    is_lookup
        && args.first().and_then(Operand::place) == Some(container)
        && args.get(1) == Some(key)
}
