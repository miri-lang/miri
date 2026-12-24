// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that every device handle activation a body opens is released
//! exactly once on every path that returns, and never read after.
//!
//! A `gpu` binding's declaration opens an activation of its handle, a
//! gpu-to-gpu move hands one on, and the release placement pass closes each
//! after the last terminator that reads it. This check re-derives the account
//! from the body alone, forward from the entry, where the pass reasons
//! backward from the reads: a handle is open, closed, or open on some paths
//! only.
//!
//! | Terminator | Must hold | Then |
//! |---|---|---|
//! | open `h` | `h` closed on every path | open |
//! | move `from` to `to` | `from` open, `to` closed | both open |
//! | release `h` | `h` open on every path | closed |
//! | launch on, readback from, upload into, call launching on `h` | `h` open on every path | unchanged |
//! | `Return` | every handle closed | |
//!
//! A path ending in `Unreachable` ends the program, and releases nothing. A
//! handle no terminator of the body opens — one a parameter borrows from its
//! caller — is the caller's to release, and not followed. A GPU body holds no
//! activations and is not checked.

use super::{local_display_name, VerificationViolation};
use crate::mir::residency::{activation_event, ActivationEvent};
use crate::mir::{Body, Local, TerminatorKind};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a handle's activation is open where a path reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activation {
    Closed,
    Open,
    /// Open on some paths reaching here and closed on others.
    Either,
}

impl Activation {
    fn join(self, other: Activation) -> Activation {
        if self == other {
            self
        } else {
            Activation::Either
        }
    }
}

/// Each followed handle's activation; a handle absent is closed.
type Activations = BTreeMap<u64, Activation>;

fn state_of(state: &Activations, handle: u64) -> Activation {
    state.get(&handle).copied().unwrap_or(Activation::Closed)
}

fn join_into(into: &mut Activations, from: &Activations) -> bool {
    let handles: BTreeSet<u64> = into.keys().chain(from.keys()).copied().collect();
    let mut changed = false;
    for handle in handles {
        let joined = state_of(into, handle).join(state_of(from, handle));
        if joined != state_of(into, handle) {
            into.insert(handle, joined);
            changed = true;
        }
    }
    changed
}

/// Every terminator that opens an activation still open, closes or reads one
/// not open on every path, and every return leaving one open.
pub fn verify_device_releases(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let followed = opened_handles(body);
    if followed.is_empty() {
        return Vec::new();
    }
    let entries = activations_on_entry(body, &followed);
    let mut findings = BTreeSet::new();
    for (bb, entry) in entries.iter().enumerate() {
        let (Some(entry), Some(terminator)) = (entry, &body.basic_blocks[bb].terminator) else {
            continue;
        };
        let mut state = entry.clone();
        findings.extend(step(&terminator.kind, &followed, &mut state));
    }
    findings
        .into_iter()
        .map(|(handle, message)| violation(body, handle, message))
        .collect()
}

/// Every handle some terminator of `body` opens.
fn opened_handles(body: &Body) -> BTreeSet<u64> {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| match activation_event(&terminator.kind) {
            ActivationEvent::Opens(handle) => Some(handle),
            ActivationEvent::Moves { to, .. } => Some(to),
            ActivationEvent::Closes(_) | ActivationEvent::Uses(_) => None,
        })
        .collect()
}

/// The activations on entry to each block the body's entry reaches, or
/// `None` for a block no path reaches.
fn activations_on_entry(body: &Body, followed: &BTreeSet<u64>) -> Vec<Option<Activations>> {
    let mut entries: Vec<Option<Activations>> = vec![None; body.basic_blocks.len()];
    let Some(first) = entries.first_mut() else {
        return entries;
    };
    *first = Some(Activations::new());
    let mut pending = vec![0usize];
    while let Some(bb) = pending.pop() {
        let (Some(entry), Some(terminator)) = (&entries[bb], &body.basic_blocks[bb].terminator)
        else {
            continue;
        };
        let mut state = entry.clone();
        let _ = step(&terminator.kind, followed, &mut state);
        for successor in terminator.successors() {
            let changed = match &mut entries[successor.0] {
                Some(into) => join_into(into, &state),
                slot @ None => {
                    *slot = Some(state.clone());
                    true
                }
            };
            if changed {
                pending.push(successor.0);
            }
        }
    }
    entries
}

/// Apply `kind` to `state`, returning what it breaks.
fn step(
    kind: &TerminatorKind,
    followed: &BTreeSet<u64>,
    state: &mut Activations,
) -> Vec<(u64, &'static str)> {
    let mut found = Vec::new();
    let mut require = |state: &Activations, handle: u64, wanted, message| {
        if followed.contains(&handle) && state_of(state, handle) != wanted {
            found.push((handle, message));
        }
    };
    match activation_event(kind) {
        ActivationEvent::Opens(handle) => {
            require(state, handle, Activation::Closed, OPENED_WHILE_OPEN);
            state.insert(handle, Activation::Open);
        }
        ActivationEvent::Moves { from, to } => {
            require(state, from, Activation::Open, READ_WHILE_CLOSED);
            require(state, to, Activation::Closed, OPENED_WHILE_OPEN);
            if followed.contains(&from) {
                state.insert(from, Activation::Open);
            }
            state.insert(to, Activation::Open);
        }
        ActivationEvent::Closes(handle) => {
            require(state, handle, Activation::Open, RELEASED_WHILE_CLOSED);
            state.insert(handle, Activation::Closed);
        }
        ActivationEvent::Uses(handles) => {
            for handle in handles {
                require(state, handle, Activation::Open, READ_WHILE_CLOSED);
            }
        }
    }
    if matches!(kind, TerminatorKind::Return) {
        let open = state.iter().filter(|(_, &a)| a != Activation::Closed);
        found.extend(open.map(|(&handle, _)| (handle, LEFT_OPEN)));
    }
    found
}

const OPENED_WHILE_OPEN: &str = "a device handle's activation opens while an earlier one is \
     still open on some path, so the earlier device buffer is never released";
const READ_WHILE_CLOSED: &str = "a launch, readback, upload or move reads a device handle \
     whose activation is not open on every path reaching it: its buffer may already be released";
const RELEASED_WHILE_CLOSED: &str = "a device handle is released where its activation is not \
     open on every path: a second release, or one on a path that never opened it";
const LEFT_OPEN: &str = "a device handle's activation is still open when the body returns, \
     so its device buffer is never released";

/// The finding for `handle`, reported against the first local carrying it.
fn violation(body: &Body, handle: u64, message: &str) -> VerificationViolation {
    let local = (body.local_decls.iter())
        .position(|decl| {
            decl.device_handle
                .is_some_and(|carried| carried.0 == handle)
        })
        .map_or(Local(0), Local);
    VerificationViolation {
        local,
        local_name: local_display_name(body, local),
        message: format!("device handle {handle}: {message}"),
    }
}
