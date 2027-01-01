// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub use crate::integration::utils;

pub mod linked_structures;
pub mod must_use;
pub mod stale_handles;
mod update;

/// Asserts that `code` prints exactly `expected`, clean under the leak check
/// and, in a second run, under the heap guard.
fn assert_prints_clean(code: &str, expected: &str) {
    utils::assert_runs_with_output(code, expected);
    utils::assert_heap_guard_output(code, expected);
}
