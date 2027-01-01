// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Mid-level Intermediate Representation (MIR) for Miri.
//!
//! MIR is a control-flow graph representation of functions, designed as an
//! intermediate step between the AST and backend code generation. It provides:
//!
//! - Explicit control flow via basic blocks and terminators
//! - SSA-like representation with explicit local variables
//! - Support for GPU execution models and intrinsics
//!
//! MIR is designed to be lowered to multiple backends including LLVM, Cranelift,
//! CUDA/PTX, Metal, and SPIR-V.

pub mod analysis;
pub mod backend;
pub mod block;
pub mod body;
pub mod call_graph;
pub mod closure_abi;
pub mod compiler_intrinsics;
pub mod constant_table;
pub mod declaration;
pub mod dispatch;
pub mod drop_elaboration;
pub mod element_abi;
pub mod facts;
pub mod gpu;
pub mod gpu_names;
pub mod header_reads;
pub mod instantiation;
pub mod interpret;
pub mod lambda;
pub mod lowering;
pub mod module;
pub mod operand;
pub mod optimization;
pub mod option_layout;
pub mod optional_conformance;
pub mod passes;
pub mod place;
pub mod place_type;
pub mod proven_indexes;
pub mod rc;
pub mod representation;
pub mod residency;
pub mod rvalue;
pub mod statement;
pub mod symbol;
pub mod terminator;
pub mod text;
pub mod type_facts;
pub mod types;
pub mod value_arguments;
pub mod verify;
pub mod visitor;

pub use backend::{
    BackendMetadata, GpuAtomicOp, GpuBinding, GpuBodyMetadata, GpuCapability, GpuIndexNarrowing,
    GpuKernelArg, GpuMemoryAccess, GpuMemoryScope,
};
pub use block::{BasicBlock, BasicBlockData};
pub use body::{
    BindingResidency, Body, Captures, ExecutionModel, FlagOf, Generics, LocalDecl, Signature,
    StorageClass,
};
pub use constant_table::{ConstantLeaf, ConstantTable};
pub use declaration::{
    ClassDecl, Declaration, EnumDecl, FieldDecl, MethodDecl, StructDecl, TraitDecl, TypeAliasDecl,
    VariantDecl,
};
pub use header_reads::StableCollection;
pub use lambda::{CapturedVar, LambdaInfo};
pub use module::{Import, ImportItem, ImportKind, ImportSource};
pub use operand::{Constant, FunctionConstant, Operand};
pub use place::{Bounds, Local, Place, PlaceElem, RETURN_LOCAL};
pub use proven_indexes::InBounds;
pub use rvalue::{
    fitting_operator, AggregateKind, BinOp, Dimension, FilledFields, GpuIntrinsic, MathIntrinsic,
    Rvalue, UnOp,
};
pub use statement::{EndCause, HeaderRead, Statement, StatementKind};
pub use terminator::{
    arg_mode, lent_entry, ArgMode, CallFlags, Discriminant, FieldSet, GpuLaunchArgs,
    GpuLaunchArgsError, Terminator, TerminatorKind,
};
pub use types::MirType;
