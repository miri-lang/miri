// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one rule the element callbacks a collection is handed keep: a clone
//! thunk comes only after a drop thunk.
//!
//! A collection copies an element through its clone thunk and releases what
//! it holds through its drop thunk. Compiled code registers the drop thunk of
//! every counted element first and the clone thunk of a cloneable one after
//! it; a collection handed a clone thunk with no drop thunk would make copies
//! nothing ever releases. That is a compiler defect, and the process stops
//! with a report rather than leak each copy.

/// Whether registering the clone thunk `clone_fn` while the drop thunk is
/// `drop_fn` breaks the rule: a clone thunk with no drop thunk before it.
pub fn clones_without_drop(drop_fn: usize, clone_fn: usize) -> bool {
    clone_fn != 0 && drop_fn == 0
}

/// Ends the process when a collection whose drop thunk is `drop_fn` is handed
/// the clone thunk `clone_fn` ([`clones_without_drop`]), naming `what` the
/// thunks are for.
pub fn require_drop_before_clone(drop_fn: usize, clone_fn: usize, what: &str) {
    if clones_without_drop(drop_fn, clone_fn) {
        eprintln!(
            "Runtime error: a collection was handed a clone for its {what} before any drop, \
             so the copies it makes would never be released; this is a compiler defect"
        );
        std::process::abort();
    }
}
