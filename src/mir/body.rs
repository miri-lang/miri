// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::backend::BackendMetadata;
use crate::mir::block::{BasicBlock, BasicBlockData};
use crate::mir::place::{Local, Place};
use crate::mir::rc::RcClassifier;
use crate::mir::statement::Statement;
use crate::mir::symbol::Symbol;
use crate::mir::terminator::{Discriminant, Terminator, TerminatorKind};
use crate::mir::types::MirType;
use crate::mir::Operand;
use crate::type_checker::utils::ResourceTypes;
use crate::type_checker::value_class::{CountedAggregates, LayoutScope, ValueLayout};
use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

/// The body of a function in MIR.
///
/// A `Body` represents the complete control flow graph (CFG) for a single function
/// after lowering from AST. It contains:
/// - A sequence of basic blocks forming the CFG
/// - Declarations for all local variables (including temporaries)
/// - Metadata about the function's execution context
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// Basic blocks in the control flow graph.
    /// Block 0 is always the entry block.
    pub basic_blocks: Vec<BasicBlockData>,
    /// Declarations of all local variables.
    /// Local 0 is reserved for the return value.
    /// Locals 1..=arg_count are the function parameters.
    pub local_decls: Vec<LocalDecl>,
    /// The number of arguments the function takes.
    pub arg_count: usize,
    /// The span of the entire function body.
    pub span: Span,
    /// The file this body's spans index. `None` for a body the compiler
    /// synthesizes with no source text of its own, such as the equality and
    /// hash a container compares its elements with.
    pub source: Option<SourceId>,
    /// The execution model for this function (CPU, GPU kernel, etc.)
    pub execution_model: ExecutionModel,
    /// Backend-specific metadata. None for CPU functions.
    pub backend_metadata: Option<BackendMetadata>,
    /// Decides which of this body's values are reference counted, read
    /// against the program's type table at [`Generics::type_params`].
    pub rc_classifier: RcClassifier,
    /// Which types are resources, as the type checker decided them for the
    /// program. A body built without them knows of none.
    pub resource_types: Rc<ResourceTypes>,
    /// How the body is called beyond its parameter count.
    pub signature: Signature,
    /// Which instantiation of a generic declaration the body was lowered for,
    /// and the parameters it leaves open or bound.
    pub generics: Generics,
    /// What a closure body captures; empty for any other body.
    pub captures: Captures,
    /// How many times a pass has rewritten the control-flow graph since the
    /// body was lowered. A fact computed off the body records the generation
    /// it was computed at and holds only while the body is still at it.
    generation: u64,
}

/// How a body is called, beyond its parameter count: which parameters it
/// writes, the one it is called on, and where its allocator lives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Signature {
    /// Which parameters (indexed 1..=arg_count) are `out` parameters.
    /// `out_params[i-1] == true` means parameter `_i` was declared `out`.
    /// Populated by MIR lowering from `Parameter::is_out`, and only from it:
    /// a kernel the compiler builds for a parallel loop declares none, its
    /// buffers binding as [`Signature::storage_read_write`] says.
    /// Used by codegen to emit pointer ABI for scalar out params (copy-in/copy-out).
    pub out_params: Vec<bool>,
    /// For a kernel, which parameters (indexed 1..=arg_count) bind a storage
    /// buffer the kernel may write: `storage_read_write[i-1] == true` means
    /// parameter `_i` binds `read_write`. True for a buffer the kernel writes,
    /// for one whose elements are atomic whatever the kernel does with it, and
    /// for a `gpu fn`'s `out` buffer. Empty for any other body.
    pub storage_read_write: Vec<bool>,
    /// Which parameters (indexed 1..=arg_count) the body owns because it keeps
    /// them: a resource parameter its escape summary keeps
    /// (`type_checker::kept_parameters`). `kept_params[i-1] == true` means
    /// every call hands parameter `_i` over [`crate::mir::ArgMode::Owned`],
    /// and the body binds it on entry to a local of its own, released where
    /// that local's owner ends. Empty means every parameter is lent.
    pub kept_params: Vec<bool>,
    /// The parameter a method body is called on, `self`; `None` in any other
    /// body. A call to a method that writes its receiver hands it one only the
    /// caller holds, so the body writes it in place.
    pub receiver: Option<Local>,
    /// The body returns a borrow of its receiver, which keeps owning the
    /// result: it funds no reference for `_0`, and every call of it lands
    /// the result in a borrowed temporary
    /// ([`crate::type_checker::TypeChecker::lends_result`]).
    pub lends_result: bool,
    /// Which parameters (indexed 1..=arg_count) the body actually writes.
    /// `param_written[i-1] == true` means parameter `_i` is written by this body.
    /// Distinct from `storage_read_write`, which drives a kernel's WGSL storage
    /// qualifier and stays true for atomic buffers regardless of data flow; this
    /// carries the truthful flow to backends that need it.
    pub param_written: Vec<bool>,
    /// The local holding the allocator the CPU ABI threads through every call:
    /// the trailing parameter every Miri-defined function takes, or a local
    /// bound to zero in a body whose signature carries none. `None` for a body
    /// with no allocator at all. Recorded by position rather than read off the
    /// local's name, which a release build does not keep; GPU code has no
    /// allocator, so the WGSL backend drops this parameter and every argument
    /// read from it.
    pub allocator: Option<Local>,
    /// The function-typed parameters every call through which lends some of
    /// its arguments, by the parameter's local, with the argument positions
    /// lent: those the type checker settles as lent at run time
    /// ([`crate::type_checker::TypeChecker::parameters_lent_at_run_time`]).
    /// Such a parameter is only ever called, and every function handed for
    /// it owns none of those positions. Empty in any other body.
    pub lent_value_params: BTreeMap<Local, BTreeSet<usize>>,
}

/// Which instantiation of a generic declaration a body was lowered for, and
/// the type and value parameters it leaves open or had bound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Generics {
    /// The instance a method body was lowered for, `Custom(class, args)`,
    /// when it was lowered for one instantiation of a generic class or
    /// struct; `None` for any other body. A bare spelling of that class in
    /// the body names this instance.
    pub instance: Option<Type>,
    /// Names of generic type parameters in scope for this function body.
    /// Used by [`Body::holds_counted`] to distinguish unresolved generic placeholders
    /// (which are never counted) from concrete user-defined types.
    /// Populated from the function's explicit generics and from `TypeKind::Generic`
    /// names found in parameter/return types (captures class-level generics too).
    /// A body lowered for one instantiation lists none of the parameters its
    /// substitution bound: a module's parameter may share its name with a
    /// program type, which a bound name in this body then means.
    pub type_params: HashSet<String>,
    /// The type and value parameters this body leaves open: those of a shared
    /// generic body, compiled once for every instantiation of its declaration,
    /// and inherited by the closures written inside it. A value held at an
    /// instantiation still naming one of them is released through its type's
    /// shared drop function. Empty for a body compiled for one instantiation.
    ///
    /// Like [`Generics::type_params`], which reference counting reads, this never
    /// lists a parameter the body's substitution bound.
    pub open_params: HashSet<String>,
    /// The parameters this body's substitution bound, when it was lowered for
    /// one instantiation. A type still naming one of them missed that
    /// substitution.
    pub bound_params: HashSet<String>,
}

/// Which closure a body is the body of, and the locals its captured values
/// load into. Empty for a body that is no closure.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Captures {
    /// The closure this body is the body of, recorded where lowering creates
    /// it; `None` for any other body. A closure's environment is keyed by it,
    /// so the body finds its environment whether or not any body still builds
    /// a value of it.
    pub closure: Option<Symbol>,
    /// For closure/lambda bodies: the list of locals that hold captured values.
    /// Entry `i` is loaded at function entry from where the closure's
    /// environment layout (`type_facts::EnvLayout`) places it.
    /// Empty for non-closure functions.
    pub env_capture_locals: Vec<Local>,
    /// The captures among `env_capture_locals` the closure only borrows: it is
    /// lent to a call that does not keep it, so the binding it was built from
    /// keeps their count for the closure's whole life. Its environment holds
    /// no count for them: the store building it retains none of them and its
    /// drop thunk releases none.
    pub lent: HashSet<Local>,
}

impl Body {
    pub fn new(arg_count: usize, span: Span, execution_model: ExecutionModel) -> Self {
        Self {
            // Pre-allocate with reasonable defaults to reduce re-allocations
            // Basic blocks: entry + return + some branches
            basic_blocks: Vec::with_capacity(16),
            // Locals: args + return + some temporaries
            local_decls: Vec::with_capacity(arg_count + 16),
            arg_count,
            span,
            source: None,
            execution_model,
            backend_metadata: None,
            rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
            resource_types: Rc::default(),
            signature: Signature::default(),
            generics: Generics::default(),
            captures: Captures::default(),
            generation: 0,
        }
    }

    /// The number of control-flow rewrites the body has been through.
    /// The body as if no pass had rewritten it: a body read back from its
    /// text form holds no rewrite count, so two bodies the text form
    /// compares are compared from the same one.
    pub(crate) fn reset_generation(&mut self) {
        self.generation = 0;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Records that a pass rewrote the control-flow graph: added, removed or
    /// redirected a block. Every pass that does calls this once it is done,
    /// so a fact recorded before the rewrite is known to be stale.
    pub fn cfg_changed(&mut self) {
        self.generation += 1;
    }

    /// The control-flow graph's shape: each block's successors, in block
    /// order. Two bodies of one shape have the same blocks and edges.
    pub fn shape(&self) -> Vec<Vec<BasicBlock>> {
        (self.basic_blocks.iter())
            .map(|block| {
                block
                    .terminator
                    .as_ref()
                    .map_or_else(Vec::new, |t| t.successors())
            })
            .collect()
    }

    pub fn new_local(&mut self, decl: LocalDecl) -> Local {
        let local = Local(self.local_decls.len());
        self.local_decls.push(decl);
        local
    }

    /// How many control-flow edges enter each block. The entry block counts
    /// one more, for the edge into the body, so a block entered from one edge
    /// alone has a count of exactly 1 and the entry block reaches that count
    /// only when nothing branches back to it.
    pub fn predecessor_counts(&self) -> Vec<usize> {
        let mut counts = vec![0; self.basic_blocks.len()];
        if let Some(entry) = counts.first_mut() {
            *entry = 1;
        }
        for terminator in self
            .basic_blocks
            .iter()
            .filter_map(|b| b.terminator.as_ref())
        {
            for successor in terminator.successors() {
                if let Some(count) = counts.get_mut(successor.0) {
                    *count += 1;
                }
            }
        }
        counts
    }

    /// The blocks a path along which `binding` is live may go to from
    /// `terminator`. A drop flag ([`FlagOf::Drop`]) is set right after its
    /// binding is bound and cleared right after the binding's storage ends,
    /// so while the binding is live a test of its flag never takes the edge
    /// its `false` value selects; every other terminator may go to each of
    /// its successors.
    pub fn successors_while_live(
        &self,
        terminator: &Terminator,
        binding: Local,
    ) -> Vec<BasicBlock> {
        let TerminatorKind::SwitchInt {
            discr: Operand::Copy(flag),
            targets,
            otherwise,
        } = &terminator.kind
        else {
            return terminator.successors();
        };
        let is_flag_of_binding = flag.projection.is_empty()
            && self.local_decls[flag.local.0].drop_flag_of() == Some(binding);
        if !is_flag_of_binding {
            return terminator.successors();
        }
        let taken = targets
            .iter()
            .filter(|(value, _)| *value != Discriminant::bool_false());
        taken
            .map(|&(_, target)| target)
            .chain([*otherwise])
            .collect()
    }

    /// What a type written in this body is laid out against: the program's
    /// type table and the type parameters this body leaves open.
    pub fn layout_scope(&self) -> LayoutScope<'_> {
        self.rc_classifier.layout_scope(&self.generics.type_params)
    }

    /// Whether a value of `kind`, written in this body, is one word naming a
    /// counted block: it has a header to read, a count to ask about and a
    /// block to free.
    pub fn is_block(&self, kind: &TypeKind) -> bool {
        self.rc_classifier
            .is_block(kind, &self.generics.type_params)
    }

    /// Whether a value of `kind`, written in this body, holds a reference of
    /// its own: its copy takes one or more and its end releases as many. A
    /// counted block does, and so does an inline aggregate with a counted
    /// member.
    pub fn holds_counted(&self, kind: &TypeKind) -> bool {
        self.rc_classifier
            .holds_counted(kind, &self.generics.type_params)
    }

    /// Whether a value of `kind`, written in this body, holds no reference
    /// at all ([`RcClassifier::holds_no_reference`]).
    ///
    /// [`RcClassifier::holds_no_reference`]: crate::mir::rc::RcClassifier::holds_no_reference
    pub fn holds_no_reference(&self, kind: &TypeKind) -> bool {
        self.rc_classifier
            .holds_no_reference(kind, &self.generics.type_params)
    }

    /// The layout a value of `kind`, written in this body, is held in as its
    /// bytes, or `None` when it is held as a word.
    ///
    /// This is the one answer the verifier and every backend read: a GPU body
    /// lays its values out in the shader backends, so it holds none here.
    pub fn value_layout(&self, kind: &TypeKind) -> Option<ValueLayout> {
        if self.is_gpu() {
            return None;
        }
        self.rc_classifier
            .value_layout(kind, &self.generics.type_params)
    }

    /// The layout a value of `kind`, written in this body, is held in as bytes
    /// none of which is a reference; `None` for every other value, and in a
    /// GPU body, as [`Self::value_layout`] answers there.
    pub fn bitwise_layout(&self, kind: &TypeKind) -> Option<ValueLayout> {
        if self.is_gpu() {
            return None;
        }
        self.rc_classifier
            .holding(kind, &self.generics.type_params)
            .into_bitwise_layout()
    }

    /// Whether the value `local` holds is one word naming a counted block
    /// ([`Self::is_block`]).
    pub fn is_block_local(&self, local: Local) -> bool {
        self.is_block(&self.local_decls[local.0].ty.kind)
    }

    /// Whether the value `local` holds has a reference of its own
    /// ([`Self::holds_counted`]).
    pub fn holds_counted_local(&self, local: Local) -> bool {
        self.holds_counted(&self.local_decls[local.0].ty.kind)
    }

    /// Whether `local` is a parameter holding a value its caller still holds:
    /// neither the receiver, which the caller made the body's own, nor an
    /// `out` parameter, which is the caller's binding itself.
    ///
    /// Reads `out_params` by parameter index, so it relies on lowering
    /// filling that table in parameter order, a closure's environment pointer
    /// included; a body that leaves it empty reads as taking nothing `out`.
    pub fn is_lent_param(&self, local: Local) -> bool {
        let is_out = local
            .0
            .checked_sub(1)
            .and_then(|index| self.signature.out_params.get(index))
            .copied()
            .unwrap_or(false);
        (1..=self.arg_count).contains(&local.0) && !is_out && self.signature.receiver != Some(local)
    }

    /// Returns true if this function runs on a GPU.
    pub fn is_gpu(&self) -> bool {
        matches!(
            self.execution_model,
            ExecutionModel::GpuKernel | ExecutionModel::GpuDevice
        )
    }

    /// For a kernel, whether each storage buffer it binds is read-only, in
    /// binding order: the access its WGSL declares for that buffer, read from
    /// [`Signature::storage_read_write`], so the access a launch must bind it
    /// with. `None` when a storage parameter has no recorded access.
    pub fn storage_binding_read_only(&self) -> Option<Vec<bool>> {
        (1..=self.arg_count)
            .filter(|&param| {
                self.local_decls.get(param).is_some_and(|decl| {
                    matches!(
                        decl.storage_class,
                        StorageClass::GpuGlobal | StorageClass::StorageBuffer
                    )
                })
            })
            .map(|param| {
                let read_write = self.signature.storage_read_write.get(param - 1)?;
                Some(!read_write)
            })
            .collect()
    }

    /// Validate the consistency of the MIR body.
    /// Checks:
    /// 1. All blocks have a terminator.
    /// 2. All jump targets are valid block indices.
    /// 3. No local is typed at the native `Result` kind.
    /// 4. Every type argument a backend reads as a type names one.
    pub fn validate(&self) -> Result<(), String> {
        for (i, block) in self.basic_blocks.iter().enumerate() {
            // 1. Check terminator
            if block.terminator.is_none() {
                return Err(format!("Basic block {} has no terminator", i));
            }

            // 2. Check targets
            if let Some(term) = &block.terminator {
                for target in term.successors() {
                    if target.0 >= self.basic_blocks.len() {
                        return Err(format!(
                            "Basic block {} jumps to invalid target bb{}",
                            i, target.0
                        ));
                    }
                }
            }
        }

        // 3. The type checker spells every `Result` as the `Result` enum, whose
        //    drop, layout and payload reads the backends know. The native kind
        //    has none of them, so a local typed at it would never be released.
        if let Some(index) = self
            .local_decls
            .iter()
            .position(|decl| matches!(decl.ty.kind, crate::ast::types::TypeKind::Result(..)))
        {
            return Err(format!(
                "local _{index} is typed at the native Result kind rather than the Result enum"
            ));
        }

        // 4. Every argument a backend reads as a type names one. An argument
        //    that does not leaves a collection's elements, or a tuple's slots,
        //    with no type to release or lay out at.
        for (index, decl) in self.local_decls.iter().enumerate() {
            if let Some(argument) =
                crate::ast::type_arguments::unresolved_type_argument(&decl.ty.kind)
            {
                return Err(format!(
                    "local _{index} of type `{}` holds a type argument that names no \
                     type: {:?}",
                    decl.ty, argument.node
                ));
            }
        }

        // 5. Check reachability (optional check, for now just ensure internal consistency)
        // We do not fail validation if blocks are unreachable, as that is valid MIR (dead code).
        // Use find_unreachable_blocks() if you need to detect them.
        Ok(())
    }

    /// Identify unreachable blocks in the CFG.
    /// Returns a list of block indices that cannot be reached from the entry block (bb0).
    pub fn find_unreachable_blocks(&self) -> Vec<usize> {
        if self.basic_blocks.is_empty() {
            return Vec::new();
        }

        let mut reachable = HashSet::new();
        let mut worklist = vec![0];
        reachable.insert(0);

        while let Some(idx) = worklist.pop() {
            if let Some(term) = &self.basic_blocks[idx].terminator {
                for target in term.successors() {
                    // target.0 is usize
                    if target.0 < self.basic_blocks.len() && reachable.insert(target.0) {
                        worklist.push(target.0);
                    }
                }
            }
        }

        (0..self.basic_blocks.len())
            .filter(|i| !reachable.contains(i))
            .collect()
    }

    /// Every place the body stores a value into, in block order: each
    /// statement's ([`Statement::written_place`]) and each terminator's
    /// ([`Terminator::written_places`]).
    pub fn written_places(&self) -> impl Iterator<Item = &Place> {
        self.basic_blocks.iter().flat_map(|block| {
            let statements = block.statements.iter().filter_map(Statement::written_place);
            let terminator = block.terminator.iter().flat_map(Terminator::written_places);
            statements.chain(terminator)
        })
    }

    /// Every local the body stores into, as the root of a place
    /// [`Body::written_places`] names.
    pub fn written_locals(&self) -> HashSet<Local> {
        self.written_places().map(|place| place.local).collect()
    }
}

/// Specifies the execution context for a function body.
///
/// This determines how the function will be compiled and what intrinsics
/// are available. Designed to support multiple backend targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExecutionModel {
    /// Standard CPU execution (default for most functions)
    #[default]
    Cpu,
    /// Async function (returns a future/promise)
    Async,
    /// GPU kernel / compute shader entry point.
    /// Can be launched from CPU code via `GpuLaunch` terminator.
    GpuKernel,
    /// GPU device function (callable from kernels, but not launchable)
    GpuDevice,
}

impl fmt::Display for ExecutionModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutionModel::Cpu => write!(f, "cpu"),
            ExecutionModel::Async => write!(f, "async"),
            ExecutionModel::GpuKernel => write!(f, "gpu_kernel"),
            ExecutionModel::GpuDevice => write!(f, "gpu_device"),
        }
    }
}

/// Storage class for local variables.
///
/// Determines where a variable is allocated in memory.
/// Universal classes are unprefixed; backend-specific classes are prefixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StorageClass {
    /// Stack-allocated local variable (default for CPU functions)
    #[default]
    Stack,

    /// GPU shared memory (per-workgroup, accessible by all threads in block)
    /// - CUDA: __shared__
    /// - Metal: threadgroup
    /// - SPIR-V: Workgroup storage class
    GpuShared,
    /// GPU global memory (device-wide, accessible by all threads)
    /// - CUDA: __device__
    /// - Metal: device
    /// - SPIR-V: StorageBuffer
    GpuGlobal,
    /// GPU constant memory (read-only, cached)
    /// - CUDA: __constant__
    /// - Metal: constant
    /// - SPIR-V: Uniform/UniformConstant
    GpuConstant,
    /// GPU private memory (per-thread scratch space)
    /// - CUDA: local
    /// - Metal: thread
    /// - SPIR-V: Private
    GpuPrivate,

    /// Uniform buffer (read-only, for small frequently-accessed data)
    /// - Metal: constant buffer
    /// - SPIR-V/WebGPU: uniform
    UniformBuffer,
    /// Storage buffer (read-write, for large data)
    /// - Metal: buffer
    /// - SPIR-V/WebGPU: storage
    StorageBuffer,
}

impl fmt::Display for StorageClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageClass::Stack => write!(f, "stack"),
            StorageClass::GpuShared => write!(f, "gpu_shared"),
            StorageClass::GpuGlobal => write!(f, "gpu_global"),
            StorageClass::GpuConstant => write!(f, "gpu_constant"),
            StorageClass::GpuPrivate => write!(f, "gpu_private"),
            StorageClass::UniformBuffer => write!(f, "uniform"),
            StorageClass::StorageBuffer => write!(f, "storage"),
        }
    }
}

/// Where a binding's value physically lives. Mirrors
/// [`crate::ast::statement::BindingResidency`] at the MIR level. The
/// default is [`BindingResidency::Host`]; lowering stamps `Gpu` on locals
/// introduced by `gpu let` / `gpu var`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BindingResidency {
    /// Standard host-side binding.
    #[default]
    Host,
    /// Device-resident binding.
    Gpu,
}

/// Stable identifier for the device buffer backing a `gpu`-resident binding.
///
/// Assigned at lowering to every local whose residency is
/// [`BindingResidency::Gpu`]. The runtime keys a persistent device buffer on
/// this id so kernel launches that capture the same binding share one buffer
/// across dispatches. Ids are allocated per compilation, so they are unique
/// within one build and identical across builds of the same source; `0` is
/// reserved by the runtime as the host-resident sentinel, so allocation starts
/// at `1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceHandleId(pub u64);

impl fmt::Display for DeviceHandleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// A value the host supplies to a GPU kernel from the launch itself rather
/// than from a captured program value.
///
/// Lowering stamps this on the kernel parameters it injects for a `forall`
/// (the per-axis loop bound and runtime range start) and for a `gpu frame`
/// (the element-count bound). Each binds as its own `i32` uniform, filled by
/// the launch, so a negative range start keeps its sign; every other uniform
/// parameter is a captured scalar, pooled into the kernel's scalar-capture
/// uniform. Backends classify a parameter by this marker, never by its name,
/// so a capture may be called anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchUniform {
    /// The exclusive end of an iteration axis.
    LoopBound,
    /// The runtime start of an iteration axis.
    RangeStart,
}

/// Declaration of a local variable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocalDecl {
    pub ty: Type,
    pub span: Span,
    pub name: Option<Rc<str>>,
    /// Where a declared binding's name is written in the source. Unlike
    /// `name`, it survives a release build, so it is what ties a local back to
    /// its declaration. Empty for temporaries and parameters.
    pub name_span: Span,
    pub is_user_variable: bool,
    pub storage_class: StorageClass,
    /// Where the binding's value lives (host / device). Orthogonal to
    /// [`StorageClass`], which classifies the memory address space inside
    /// a single residency.
    pub residency: BindingResidency,
    /// Persistent device buffer id for a `gpu`-resident binding. `None` for
    /// host-resident locals; `Some` is assigned at lowering whenever
    /// `residency` is [`BindingResidency::Gpu`].
    pub device_handle: Option<DeviceHandleId>,
    /// True when this local carries a `device_handle` it does not own — a
    /// residency-specialized parameter borrows the caller's persistent buffer.
    /// A borrowed handle is used to launch on the buffer but must never release
    /// it at scope exit; the owning binding in the caller frees it.
    pub device_handle_borrowed: bool,
    /// Set on a GPU kernel parameter the launch fills in; `None` for every
    /// other local, including captured scalars. See [`LaunchUniform`].
    pub launch_uniform: Option<LaunchUniform>,
    /// Set on a boolean local a pass keeps as a flag, naming what it tracks
    /// ([`FlagOf`]). `None` for every other local.
    pub flag_of: Option<FlagOf>,
    /// Set on the local lowering keeps the values of a variable that borrows
    /// on some paths and holds a value of its own on others: the variable
    /// borrows each of them out of this slot, which owns and releases it.
    /// `None` for every other local.
    pub holds_for: Option<Local>,
    /// Set on the index a `for` loop counts by when it writes its elements
    /// through its binding: every place the loop indexes by this local is an
    /// element of the place the loop walks, which nothing in the loop may
    /// resize or replace. Written by lowering and read only by the verifier
    /// (`verify::walked_places`); `false` for every other local.
    pub is_walking_index: bool,
    /// Set on the `int` local lowering widens a `u32` term of a kernel's
    /// thread index into. The widening is the compiler's own, and code
    /// generation spells it as a plain conversion rather than checking it as a
    /// program's cast: a 1-D loop numbers fewer than `2^31` threads and a
    /// reduction about as many as its buffer has elements, so their terms
    /// keep their value, and a per-axis term of a 2-D or 3-D loop, bounded by
    /// the device's workgroups per axis times the block size, that wraps
    /// negative is turned away by the loop's guard of its start. Written by
    /// lowering; `false` for every other local.
    pub is_thread_index_widening: bool,
    /// Resolved MIR-level type, free of AST expression nodes.
    ///
    /// Derived from `ty` at construction time via [`MirType::from_type_kind`].
    /// Used by analysis passes (e.g. RC insertion) to traverse collection element
    /// types without pattern-matching on [`ExpressionKind`] nodes.
    ///
    /// [`ExpressionKind`]: crate::ast::expression::ExpressionKind
    pub mir_ty: MirType,
}

impl LocalDecl {
    /// Gives the local the type `ty`, and the MIR-level type derived from it
    /// with it, so the two never disagree.
    pub fn set_ty(&mut self, ty: Type) {
        self.mir_ty = MirType::from_type_kind(&ty.kind);
        self.ty = ty;
    }

    /// The device handle this local is the stale flag of, if the readback
    /// pass made it one.
    pub fn stale_flag_of(&self) -> Option<DeviceHandleId> {
        match self.flag_of? {
            FlagOf::Stale(handle) => Some(handle),
            FlagOf::Drop(_) => None,
        }
    }

    /// The binding this local is the drop flag of, if drop elaboration made
    /// it one.
    pub fn drop_flag_of(&self) -> Option<Local> {
        match self.flag_of? {
            FlagOf::Drop(binding) => Some(binding),
            FlagOf::Stale(_) => None,
        }
    }

    pub fn new(ty: Type, span: Span) -> Self {
        let mir_ty = MirType::from_type_kind(&ty.kind);
        Self {
            ty,
            span,
            name: None,
            name_span: Span::default(),
            is_user_variable: false,
            storage_class: StorageClass::Stack,
            residency: BindingResidency::Host,
            device_handle: None,
            device_handle_borrowed: false,
            launch_uniform: None,
            flag_of: None,
            holds_for: None,
            is_walking_index: false,
            is_thread_index_widening: false,
            mir_ty,
        }
    }
}

/// What a boolean flag local a pass keeps tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlagOf {
    /// Set while the device buffer of this handle may hold results the host
    /// array lacks, and cleared when a readback, an upload or a fresh
    /// activation brings the two back into agreement. A host read reached
    /// along paths that disagree about the buffer tests the flag rather than
    /// reading back every time, and the verifier takes a flag found clear as
    /// a fence.
    Stale(DeviceHandleId),
    /// Set while this binding holds a value: right after it is bound whole,
    /// and cleared right after its storage ends. A release reached along
    /// paths that disagree about whether the binding was consumed tests the
    /// flag.
    Drop(Local),
}

/// The body in the text form ([`crate::mir::text`]), under an empty name:
/// MIR has one printer, the one that reads back.
impl fmt::Display for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::mir::text::listed_body("", self))
    }
}

/// The `out` parameters of `body` whose value goes back to the caller through
/// a slot the caller passes the address of: every `out` parameter of a host
/// body, whatever its type. A kernel's `out` parameters are its written device
/// buffers, bound by the launch rather than passed by a call, so it has none.
pub fn written_back_out_params(body: &Body) -> HashSet<Local> {
    if matches!(body.backend_metadata, Some(BackendMetadata::Gpu(_))) {
        return HashSet::new();
    }
    body.signature
        .out_params
        .iter()
        .enumerate()
        .filter(|(_, is_out)| **is_out)
        .map(|(index, _)| Local(index + 1))
        .collect()
}
