// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The integration suite: programs compiled, linked and run end to end, checked
//! by what they print, the heap guard and the leak check.
//!
//! It builds as its own test binary, `integration`, beside `mod`, so a run can
//! take the fast in-process tests alone (`cargo test --test mod`) or this suite
//! alone (`cargo test --test integration`). Both share the spawn harness in
//! `tests/utils.rs`.

pub mod hook_check_pending;
pub mod integration;
pub mod interpreter_comparison;
pub mod utils;

/// The MIR helpers the GPU launch tests read the lowered body through.
pub mod mir {
    pub mod utils;
}
