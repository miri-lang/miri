// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Code generation backends.
//!
//! This module provides the trait and implementations for code generation backends.
//! Currently supported backends:
//! - **Cranelift**: the CPU backend
//! - **WGSL**: the GPU backend, through `wgsl` and `web_gpu`

pub mod backend;
pub mod cranelift;
pub mod web_gpu;
pub mod wgsl;

pub use backend::{
    ArtifactFormat, Backend, BuildTarget, CodeRange, CompiledArtifact, CpuBackend, FunctionCodeMap,
    SourcePosition,
};
pub use cranelift::CraneliftBackend;
pub use wgsl::{WgslBackend, WgslOptions};
