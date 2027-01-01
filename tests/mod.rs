// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub mod ast;
pub mod bench;
pub mod cli;
pub mod codegen;
pub mod conformance;
pub mod diagnostics;
pub mod e2e;
pub mod error;
pub mod evals;
pub mod gpu_target;
pub mod grammar;
pub mod hook_check_pending;
/// The part of the integration suite this binary shares: the run assertions,
/// the GPU value gate and fixture programs whose MIR the optimization tests
/// inspect. The suite itself builds as the `integration` binary.
pub mod integration {
    pub mod utils;

    pub mod gpu {
        pub use crate::integration::utils;

        pub mod device;
    }

    pub mod memory {
        pub mod loop_header_programs;
        pub mod nbody_programs;
    }
}
pub mod interpreter_comparison;
pub mod lexer;
pub mod mir;
pub mod parser;
pub mod pipeline;
pub mod runtime_effects;
pub mod skills;
pub mod stdlib;
pub mod type_checker;
pub mod utils;
