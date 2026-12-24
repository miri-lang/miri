// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The pass that releases each `gpu` binding's device buffer at its last use.
//!
//! A `gpu` binding's type reaches no hook, so nothing can observe when its
//! device buffer is freed: it is released right after the last terminator that
//! reads the binding's activation, on every path, the way a hook-free host
//! value is. Every launch that captured the buffer, every call that launches
//! on it and every readback from it is such a read, so the release is ordered
//! after all of them; the runtime then holds the buffer until the submissions
//! that captured it complete, so the free never lands under a running kernel
//! and never waits for one.
//!
//! The release belongs to the handle, not to a local: a declaration opens a
//! fresh activation of its handle (`miri_gpu_acquire`), a gpu-to-gpu move
//! hands one on (`miri_gpu_transfer`), and each activation this body opens is
//! closed here exactly once. A handle a parameter borrows from its caller is
//! opened by no terminator of this body, so it is never released here.
//!
//! The placement reads two facts per block. Backward, which handles some later
//! terminator still reads (opening a handle ends that). Forward, which handles
//! are open, carried along an edge only while still read past it. A handle
//! open at the end of a block and read by no path through a successor is
//! released on that edge, in a block of its own, so every other path through
//! the successor is untouched. A binding last read inside a loop stays read
//! along the back edge and is released on the edge leaving the loop, never
//! once per turn; a binding declared in the loop body is opened every turn and
//! closed on the edge that ends the turn.

use super::emit::{append_release, new_block};
use super::{activation_event, ActivationEvent};
use crate::mir::{BasicBlock, Body, Terminator, TerminatorKind};
use std::collections::BTreeSet;

type Handles = BTreeSet<u64>;

/// Release every device handle activation `body` opens, right after the last
/// terminator that reads it on each path.
///
/// Runs on host bodies after the readback pass, whose readbacks read the
/// activations they copy from.
pub fn place_device_releases(body: &mut Body) {
    if body.is_gpu() {
        return;
    }
    let opened = opened_handles(body);
    if opened.is_empty() {
        return;
    }
    let read = handles_read_on_entry(body, &opened);
    let open = handles_open_on_exit(body, &opened, &read);
    let edges = release_edges(body, &read, &open);
    if edges.is_empty() {
        return;
    }
    for (from, to, handles) in edges {
        insert_releases_on_edge(body, from, to, &handles);
    }
    body.cfg_changed();
}

/// Every handle some terminator of `body` opens an activation of.
fn opened_handles(body: &Body) -> Handles {
    body.basic_blocks
        .iter()
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| match activation_event(&terminator.kind) {
            ActivationEvent::Opens(handle) => Some(handle),
            ActivationEvent::Moves { to, .. } => Some(to),
            ActivationEvent::Closes(_) | ActivationEvent::Uses(_) => None,
        })
        .collect()
}

/// The handles of `opened` a terminator still reads before reopening them,
/// on some path from the entry of each block.
fn handles_read_on_entry(body: &Body, opened: &Handles) -> Vec<Handles> {
    let mut read = vec![Handles::new(); body.basic_blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for bb in (0..body.basic_blocks.len()).rev() {
            let Some(terminator) = &body.basic_blocks[bb].terminator else {
                continue;
            };
            let mut live: Handles = terminator
                .successors()
                .iter()
                .flat_map(|successor| read[successor.0].iter().copied())
                .collect();
            read_before(&terminator.kind, &mut live);
            live.retain(|handle| opened.contains(handle));
            if live != read[bb] {
                read[bb] = live;
                changed = true;
            }
        }
    }
    read
}

/// `live`, the handles read after `kind`, turned into those read before it.
fn read_before(kind: &TerminatorKind, live: &mut Handles) {
    match activation_event(kind) {
        ActivationEvent::Opens(handle) | ActivationEvent::Closes(handle) => {
            live.remove(&handle);
        }
        ActivationEvent::Moves { from, to } => {
            live.remove(&to);
            live.insert(from);
        }
        ActivationEvent::Uses(handles) => live.extend(handles),
    }
}

/// The handles open at the end of each block entered from the body's entry,
/// or `None` for a block no path reaches. A handle is carried along an edge
/// only when the block it enters still reads it: on any other edge it is
/// released.
fn handles_open_on_exit(body: &Body, opened: &Handles, read: &[Handles]) -> Vec<Option<Handles>> {
    let count = body.basic_blocks.len();
    let mut entry: Vec<Option<Handles>> = vec![None; count];
    let mut exit: Vec<Option<Handles>> = vec![None; count];
    if count == 0 {
        return exit;
    }
    entry[0] = Some(Handles::new());
    let mut pending = vec![0usize];
    while let Some(bb) = pending.pop() {
        let Some(terminator) = &body.basic_blocks[bb].terminator else {
            continue;
        };
        let mut open = entry[bb].clone().unwrap_or_default();
        open_after(&terminator.kind, opened, &mut open);
        for successor in terminator.successors() {
            let carried: Handles = open.intersection(&read[successor.0]).copied().collect();
            let into = entry[successor.0].get_or_insert_with(Handles::new);
            let before = into.len();
            into.extend(carried);
            if into.len() != before || exit[successor.0].is_none() {
                pending.push(successor.0);
            }
        }
        exit[bb] = Some(open);
    }
    exit
}

/// `open`, the handles open before `kind`, turned into those open after it.
fn open_after(kind: &TerminatorKind, opened: &Handles, open: &mut Handles) {
    match activation_event(kind) {
        ActivationEvent::Opens(handle) => {
            open.insert(handle);
        }
        ActivationEvent::Moves { from, to } => {
            open.insert(to);
            if opened.contains(&from) {
                open.insert(from);
            }
        }
        ActivationEvent::Closes(handle) => {
            open.remove(&handle);
        }
        ActivationEvent::Uses(_) => {}
    }
}

/// Each edge leaving a block with handles open that the block it enters never
/// reads, with those handles. An edge into a block that ends the program
/// unreached needs none.
fn release_edges(
    body: &Body,
    read: &[Handles],
    open: &[Option<Handles>],
) -> Vec<(BasicBlock, BasicBlock, Handles)> {
    let mut edges = Vec::new();
    for (bb, open) in open.iter().enumerate() {
        let (Some(open), Some(terminator)) = (open, &body.basic_blocks[bb].terminator) else {
            continue;
        };
        let mut successors = terminator.successors();
        successors.dedup();
        for successor in successors {
            if ends_unreached(body, successor) {
                continue;
            }
            let dead: Handles = open.difference(&read[successor.0]).copied().collect();
            if !dead.is_empty() {
                edges.push((BasicBlock(bb), successor, dead));
            }
        }
    }
    edges
}

/// Whether `bb` is a block control never leaves alive: no statement, and an
/// `Unreachable` terminator.
fn ends_unreached(body: &Body, bb: BasicBlock) -> bool {
    let block = &body.basic_blocks[bb.0];
    block.statements.is_empty()
        && matches!(
            block.terminator.as_ref().map(|terminator| &terminator.kind),
            Some(TerminatorKind::Unreachable)
        )
}

/// Route the edge `from` → `to` through a chain of blocks releasing each of
/// `handles`.
fn insert_releases_on_edge(body: &mut Body, from: BasicBlock, to: BasicBlock, handles: &Handles) {
    let Some(span) = body.basic_blocks[from.0]
        .terminator
        .as_ref()
        .map(|terminator| terminator.span)
    else {
        return;
    };
    let first = new_block(body);
    let last = handles.iter().fold(first, |block, &handle| {
        append_release(body, block, handle, span)
    });
    body.basic_blocks[last.0].terminator =
        Some(Terminator::new(TerminatorKind::Goto { target: to }, span));
    if let Some(terminator) = body.basic_blocks[from.0].terminator.as_mut() {
        terminator.replace_successor(to, first);
    }
}
