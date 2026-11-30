// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

pub mod bodies;
pub mod fixtures;
pub mod statements;
pub mod terminators;
pub mod types;

use crate::mir::utils::declared_runtime_effects;
use miri::mir::compiler_intrinsics::compiler_intrinsic;
use miri::mir::symbol::RuntimeCallee;
use miri::mir::Body;
use miri::pipeline::Pipeline;

/// The record of the runtime entry point `name`: the compiler's own, or
/// the one the stdlib declares.
pub fn runtime(name: &str) -> Option<RuntimeCallee> {
    if let Some(intrinsic) = compiler_intrinsic(name) {
        return Some(intrinsic.callee());
    }
    let effect = declared_runtime_effects().get(name).cloned()?;
    Some(RuntimeCallee::new(name, effect))
}

/// Every body of `source` after reference counting.
pub fn bodies(source: &str) -> Vec<Body> {
    let bodies = Pipeline::new()
        .get_mir_bodies_with_rc(source)
        .expect("the program lowers");
    bodies.into_iter().map(|(_, body)| body).collect()
}
