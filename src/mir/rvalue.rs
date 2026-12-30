// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::types::Type;
use crate::mir::constant_table::ConstantTable;
use crate::mir::operand::Operand;
use crate::mir::place::Place;
use std::fmt;
use std::rc::Rc;

/// Kind of aggregate being constructed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AggregateKind {
    /// A tuple, e.g., `(1, "hello", true)` - fixed size, heterogeneous.
    /// The `Type` is the tuple being built, a `TypeKind::Tuple` whose elements
    /// are the types the operands are stored at, so the layout the tuple is
    /// built with is the one every read of it uses rather than one guessed
    /// from the place it is written into.
    Tuple(Type),
    /// An array, e.g., `[1, 2, 3; 3]` - fixed size, homogeneous
    Array,
    /// A struct, e.g., `Point { x: 1, y: 2 }` - named fields
    Struct(Type),
    /// A class instance, e.g., `Counter()` - fields with methods, and which
    /// of its fields the operands fill.
    Class(Type, FilledFields),
    /// A list, e.g., `[1, 2, 3]` - dynamic size, homogeneous
    List,
    /// A formatted string, e.g., `f"Hello {name}, you are {age}"`
    /// Operands are the parts (string literals and typed expressions).
    /// The backend converts non-string parts to strings and concatenates all.
    FormattedString,
    /// A set, e.g., `{1, 2, 3}` - dynamic size, unique elements
    Set,
    /// A map, e.g., `{"a": 1, "b": 2}` - key-value pairs
    /// Operands alternate: key1, val1, key2, val2, ...
    Map,
    /// An enum variant, e.g., `Color.Red("#ff0000")` - tagged union
    /// First `Rc<str>` is the enum type name, second is the variant name.
    /// Uses `Rc<str>` to avoid repeated string cloning during lowering.
    /// First operand is the discriminant, followed by associated values.
    Enum(Rc<str>, Rc<str>),
    /// An Option value, `Some(val)`. The `Type` is the optional being built —
    /// the `T?` itself, never its payload — after the instantiation's
    /// substitution, so a `Some` written into a field or element is described
    /// by its own type rather than by the local the place is rooted at.
    /// [`crate::mir::option_layout`] decides from it how each layer is laid
    /// out: an innermost layer around a reference-counted pointer is that
    /// pointer itself, null for `None`, so building it allocates nothing and
    /// the optional aliases its operand; every other layer is a heap box
    /// holding the payload.
    Option(Type),
    /// A closure allocation. The `Symbol` names the body the closure calls.
    /// The `Type` is the lambda's function type (used to build fn_ptr signature in codegen).
    /// Operands are captured values in slot order.
    Closure(crate::mir::symbol::Symbol, crate::ast::types::Type),
}

/// Which fields of a class instance the aggregate building it fills, one
/// operand each.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FilledFields {
    /// Every field, in layout order.
    All,
    /// The fields at these positions of the layout. Every other field holds
    /// no value: the class's `init`, called on the instance next, assigns it
    /// before anything reads it, which the type checker has proven. Its memory
    /// is cleared, so the assignment finds nothing to release.
    Only(Rc<[usize]>),
}

impl FilledFields {
    /// The field operand `operand` fills.
    pub fn field(&self, operand: usize) -> Option<usize> {
        match self {
            FilledFields::All => Some(operand),
            FilledFields::Only(fields) => fields.get(operand).copied(),
        }
    }

    /// The positions, of a class of `count` fields, no operand fills.
    pub fn unset(&self, count: usize) -> Vec<usize> {
        match self {
            FilledFields::All => Vec::new(),
            FilledFields::Only(fields) => (0..count).filter(|at| !fields.contains(at)).collect(),
        }
    }
}

/// Right-hand value: the result of a computation.
///
/// An `Rvalue` produces a value that can be assigned to a `Place`.
/// Unlike operands, rvalues represent computations (operations, references, etc.)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Rvalue {
    /// Use the operand as is (copy or move).
    Use(Operand),
    /// Create a reference to a place.
    Ref(Place),
    /// Binary operation.
    BinaryOp(BinOp, Box<Operand>, Box<Operand>),
    /// Unary operation.
    UnaryOp(UnOp, Box<Operand>),
    /// Cast operand to a type.
    Cast(Box<Operand>, Type),
    /// Get the length of an array/slice.
    Len(Place),
    /// Whether the class instances at the two places were built as one
    /// runtime class, at one set of type arguments: a read of each
    /// instance's class word, which consumes neither instance.
    SameClass(Place, Place),
    /// GPU intrinsic operation (thread index, block index, etc.)
    GpuIntrinsic(GpuIntrinsic),
    /// Math intrinsic operation (abs, sin, sqrt, etc.)
    MathIntrinsic(MathIntrinsic, Vec<Operand>),
    /// Atomic read-modify-write of one buffer element, yielding the element
    /// it found; `compare_expected` is the value `compare_exchange` expects.
    /// - `op`: the atomic operation (add, sub, max, min, and, or, xor, exchange, compare_exchange)
    /// - `element`: the element `buffer[index]` of the `Array<Atomic<T>, N>`
    ///   it operates on, its index marked checked or proven in bounds as any
    ///   other index projection is
    /// - `value`: the value to add/sub/compare/exchange (for compare_exchange, this is the new value)
    /// - `compare_expected`: for compare_exchange only, the expected old value; None for other ops
    AtomicOp {
        op: crate::mir::backend::gpu::GpuAtomicOp,
        element: Place,
        value: Box<Operand>,
        compare_expected: Option<Box<Operand>>,
    },
    /// Construct an aggregate value from operands.
    /// - Tuple: operands are tuple elements in order
    /// - Array/List: operands are elements in order
    /// - Set: operands are unique elements
    /// - Map: operands alternate key1, val1, key2, val2, ...
    /// - Struct: operands are field values in declaration order
    Aggregate(AggregateKind, Vec<Operand>),
    /// The value of a `const` array: an immortal table laid out once, read
    /// into a local of the table's declared type.
    ConstantTable(Rc<ConstantTable>),
}

fn write_comma_separated(f: &mut fmt::Formatter<'_>, ops: &[Operand]) -> fmt::Result {
    if let Some((first, rest)) = ops.split_first() {
        write!(f, "{}", first)?;
        for op in rest {
            write!(f, ", {}", op)?;
        }
    }
    Ok(())
}

fn write_aggregate(
    f: &mut fmt::Formatter<'_>,
    kind: &AggregateKind,
    ops: &[Operand],
) -> fmt::Result {
    match kind {
        AggregateKind::Tuple(_) => {
            write!(f, "(")?;
            write_comma_separated(f, ops)?;
            write!(f, ")")
        }
        AggregateKind::FormattedString => {
            write!(f, "f\"")?;
            if let Some((first, rest)) = ops.split_first() {
                write!(f, "{{{}}}", first)?;
                for op in rest {
                    write!(f, ", {{{}}}", op)?;
                }
            }
            write!(f, "\"")
        }
        AggregateKind::Array | AggregateKind::List => {
            write!(f, "[")?;
            write_comma_separated(f, ops)?;
            write!(f, "]")
        }
        AggregateKind::Set => {
            write!(f, "{{")?;
            write_comma_separated(f, ops)?;
            write!(f, "}}")
        }
        AggregateKind::Map => {
            write!(f, "{{")?;
            let mut chunks = ops.chunks(2);
            if let Some(first) = chunks.next() {
                if first.len() == 2 {
                    write!(f, "{}: {}", first[0], first[1])?;
                }
                for chunk in chunks {
                    if chunk.len() == 2 {
                        write!(f, ", {}: {}", chunk[0], chunk[1])?;
                    }
                }
            }
            write!(f, "}}")
        }
        AggregateKind::Struct(ty) | AggregateKind::Class(ty, FilledFields::All) => {
            write!(f, "{} {{ ", ty)?;
            write_comma_separated(f, ops)?;
            write!(f, " }}")
        }
        AggregateKind::Class(ty, FilledFields::Only(fields)) => {
            write!(f, "{ty} {{ ")?;
            for (position, (field, op)) in fields.iter().zip(ops).enumerate() {
                let separator = if position == 0 { "" } else { ", " };
                write!(f, "{separator}{field}: {op}")?;
            }
            write!(f, " }} before init")
        }
        AggregateKind::Enum(type_name, variant_name) => {
            write!(f, "{}.{}(", type_name, variant_name)?;
            write_comma_separated(f, ops)?;
            write!(f, ")")
        }
        AggregateKind::Option(_) => {
            write!(f, "Some(")?;
            write_comma_separated(f, ops)?;
            write!(f, ")")
        }
        AggregateKind::Closure(name, _) => {
            write!(f, "closure<{}>(", name)?;
            write_comma_separated(f, ops)?;
            write!(f, ")")
        }
    }
}

impl fmt::Display for Rvalue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rvalue::Use(op) => write!(f, "{}", op),
            Rvalue::Ref(place) => write!(f, "&{}", place),
            Rvalue::BinaryOp(op, lhs, rhs) => write!(f, "{:?}({}, {})", op, lhs, rhs),
            Rvalue::UnaryOp(op, val) => write!(f, "{:?}({})", op, val),
            Rvalue::Cast(op, ty) => write!(f, "{} as {}", op, ty),
            Rvalue::Len(place) => write!(f, "Len({})", place),
            Rvalue::SameClass(left, right) => write!(f, "SameClass({left}, {right})"),
            Rvalue::GpuIntrinsic(intrinsic) => write!(f, "{}", intrinsic),
            Rvalue::MathIntrinsic(intrinsic, args) => {
                write!(f, "{}(", intrinsic)?;
                write_comma_separated(f, args)?;
                write!(f, ")")
            }
            Rvalue::AtomicOp {
                op,
                element,
                value,
                compare_expected,
            } => {
                write!(f, "atomic_{}({}, {}", op, element, value)?;
                if let Some(expected) = compare_expected {
                    write!(f, ", {}", expected)?;
                }
                write!(f, ")")
            }
            Rvalue::Aggregate(kind, ops) => write_aggregate(f, kind, ops),
            Rvalue::ConstantTable(table) => write!(f, "{table}"),
        }
    }
}

/// GPU-specific intrinsic operations.
///
/// These are low-level operations that map directly to GPU hardware concepts.
/// Backend mappings:
///
/// | Intrinsic    | CUDA            | Metal                    | SPIR-V              | WebGPU (WGSL)           |
/// |--------------|-----------------|--------------------------|---------------------|-------------------------|
/// | ThreadIdx    | threadIdx       | thread_position_in_threadgroup | GlobalInvocationId* | global_invocation_id*   |
/// | BlockIdx     | blockIdx        | threadgroup_position_in_grid | WorkgroupId         | workgroup_id            |
/// | BlockDim     | blockDim        | threads_per_threadgroup  | WorkgroupSize       | workgroup_size (const)  |
/// | GridDim      | gridDim         | threadgroups_per_grid    | NumWorkgroups       | num_workgroups          |
/// | GlobalIdx    | blockIdx*blockDim+threadIdx | thread_position_in_grid | GlobalInvocationId | global_invocation_id   |
/// | SyncThreads  | __syncthreads() | threadgroup_barrier()    | OpControlBarrier    | workgroupBarrier()      |
/// | WarpSize     | warpSize        | N/A                      | OpSubgroupSize      | subgroup_size           |
/// | LaneId       | laneId          | N/A                      | OpSubgroupInvocationId | subgroup_invocation_id |
/// | ShuffleDown  | __shfl_down_sync | simd_shuffle_down       | OpGroupNonUniformShuffleDown | subgroupShuffleDown |
///
/// *Note: SPIR-V/WGSL use flat global IDs by default. ThreadIdx requires computing
/// `global_id - workgroup_id * workgroup_size`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GpuIntrinsic {
    /// Thread index within a block.
    /// - CUDA: `threadIdx.x/y/z`
    /// - Metal: `thread_position_in_threadgroup`
    /// - SPIR-V: Computed from `GlobalInvocationId - WorkgroupId * WorkgroupSize`
    /// - WebGPU: Computed from `global_invocation_id - workgroup_id * workgroup_size`
    ThreadIdx(Dimension),
    /// Block/workgroup index within the grid.
    /// - CUDA: `blockIdx.x/y/z`
    /// - Metal: `threadgroup_position_in_grid`
    /// - SPIR-V: `WorkgroupId`
    /// - WebGPU: `workgroup_id`
    BlockIdx(Dimension),
    /// Number of threads per block/workgroup.
    /// - CUDA: `blockDim.x/y/z`
    /// - Metal: `threads_per_threadgroup`
    /// - SPIR-V: `WorkgroupSize` (specialization constant)
    /// - WebGPU: `workgroup_size` (compile-time constant via `@workgroup_size`)
    BlockDim(Dimension),
    /// Number of blocks/workgroups in the grid.
    /// - CUDA: `gridDim.x/y/z`
    /// - Metal: `threadgroups_per_grid`
    /// - SPIR-V: `NumWorkgroups`
    /// - WebGPU: `num_workgroups`
    GridDim(Dimension),
    /// Globally-unique thread index across the whole grid
    /// (`block_idx * block_dim + thread_idx`).
    /// - CUDA: `blockIdx * blockDim + threadIdx`
    /// - Metal: `thread_position_in_grid`
    /// - SPIR-V: `GlobalInvocationId`
    /// - WebGPU: `global_invocation_id`
    GlobalIdx(Dimension),
    /// Synchronize all threads within a block/workgroup.
    /// - CUDA: `__syncthreads()`
    /// - Metal: `threadgroup_barrier(mem_flags::mem_threadgroup)`
    /// - SPIR-V: `OpControlBarrier` with Workgroup scope
    /// - WebGPU: `workgroupBarrier()`
    SyncThreads,
    /// Subgroup size (GPU-only, requires SUBGROUP feature).
    /// - CUDA: `warpSize`
    /// - Metal: N/A (Apple Metal uses fixed 32/64)
    /// - SPIR-V: `OpSubgroupSize`
    /// - WebGPU: `@builtin(subgroup_size)` → read-only u32
    WarpSize,
    /// Lane ID within the subgroup (GPU-only, requires SUBGROUP feature).
    /// - CUDA: `laneId`
    /// - Metal: N/A
    /// - SPIR-V: `OpSubgroupInvocationId`
    /// - WebGPU: `@builtin(subgroup_invocation_id)` → read-only u32
    LaneId,
    /// The value of the lane a compile-time offset further down the caller's
    /// subgroup (GPU-only), defined on every backend:
    ///
    /// - When that lane is past the end of the subgroup or not running, the
    ///   caller gets its own value back, so no lane reads an unspecified value.
    /// - When the subgroup has no more running lanes than the offset, no lane
    ///   is that far from another and the shuffle serves none: that is a
    ///   fault, reported under `GpuFault::ShufflePastSubgroup`.
    ///
    /// The fault is decided at the earliest stage that knows the subgroup:
    /// lowering refuses an offset of 128 or more, and the GPU passes one at
    /// least as large as the kernel's block; the shader checks the rest,
    /// where the device's subgroup width is known.
    /// - CUDA: `__shfl_down_sync(mask, value, delta)`, which keeps the
    ///   caller's value past the warp
    /// - Metal: `simd_shuffle_down(value, delta)`, likewise
    /// - SPIR-V: `OpGroupNonUniformShuffleDown` with a ballot select
    /// - WebGPU: `subgroupShuffleDown(value, delta)` with a ballot select, in
    ///   the checked helper the WGSL backend emits
    ShuffleDown(Box<Operand>, u32),
}

/// Re-export MathIntrinsic from the AST layer (it has no MIR dependencies
/// and is properly scoped there to avoid layer-crossing imports).
pub use crate::ast::math_intrinsic::MathIntrinsic;

impl fmt::Display for GpuIntrinsic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GpuIntrinsic::ThreadIdx(d) => write!(f, "gpu_thread_idx.{}", d),
            GpuIntrinsic::BlockIdx(d) => write!(f, "gpu_block_idx.{}", d),
            GpuIntrinsic::BlockDim(d) => write!(f, "gpu_block_dim.{}", d),
            GpuIntrinsic::GridDim(d) => write!(f, "gpu_grid_dim.{}", d),
            GpuIntrinsic::GlobalIdx(d) => write!(f, "gpu_global_idx.{}", d),
            GpuIntrinsic::SyncThreads => write!(f, "gpu_sync_threads"),
            GpuIntrinsic::WarpSize => write!(f, "gpu_warp_size"),
            GpuIntrinsic::LaneId => write!(f, "gpu_warp_lane_id"),
            GpuIntrinsic::ShuffleDown(_, offset) => write!(f, "gpu_warp_shuffle_down({})", offset),
        }
    }
}

/// Dimension index for GPU intrinsics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    X = 0,
    Y = 1,
    Z = 2,
}

impl Dimension {
    /// Create a Dimension from a numeric index (0=X, 1=Y, 2=Z).
    pub fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Dimension::X),
            1 => Some(Dimension::Y),
            2 => Some(Dimension::Z),
            _ => None,
        }
    }
}

impl fmt::Display for Dimension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Dimension::X => write!(f, "x"),
            Dimension::Y => write!(f, "y"),
            Dimension::Z => write!(f, "z"),
        }
    }
}

/// Binary operations in MIR.
///
/// These operations take two operands and produce a result.
/// Arithmetic operations follow standard semantics; comparison
/// operations produce boolean values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinOp {
    /// Addition: `lhs + rhs`
    Add,
    /// Subtraction: `lhs - rhs`
    Sub,
    /// Multiplication: `lhs * rhs`
    Mul,
    /// Division: `lhs / rhs`
    Div,
    /// Remainder (modulo): `lhs % rhs`
    Rem,
    /// Bitwise XOR: `lhs ^ rhs`
    BitXor,
    /// Bitwise AND: `lhs & rhs`
    BitAnd,
    /// Bitwise OR: `lhs | rhs`
    BitOr,
    /// Shift left: `lhs << rhs`
    Shl,
    /// Shift right: `lhs >> rhs`
    Shr,
    /// Equality: `lhs == rhs`
    Eq,
    /// Less than: `lhs < rhs`
    Lt,
    /// Less than or equal: `lhs <= rhs`
    Le,
    /// Not equal: `lhs != rhs`
    Ne,
    /// Greater than or equal: `lhs >= rhs`
    Ge,
    /// Greater than: `lhs > rhs`
    Gt,
    /// Pointer offset (for raw pointer arithmetic)
    Offset,
}

impl BinOp {
    /// The math intrinsic spelling `self` once a device body's value ranges
    /// prove its result fits the values the device computes it in; `None`
    /// for an operator with no overflow check to drop.
    pub fn fitting_intrinsic(self) -> Option<MathIntrinsic> {
        match self {
            BinOp::Add => Some(MathIntrinsic::FittingAdd),
            BinOp::Sub => Some(MathIntrinsic::FittingSub),
            BinOp::Mul => Some(MathIntrinsic::FittingMul),
            BinOp::Div
            | BinOp::Rem
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Eq
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Ne
            | BinOp::Ge
            | BinOp::Gt
            | BinOp::Offset => None,
        }
    }
}

/// The checked operator the fitting intrinsic `intrinsic` stands for; `None`
/// for every other intrinsic, the wrapping arithmetic among them.
pub fn fitting_operator(intrinsic: MathIntrinsic) -> Option<BinOp> {
    match intrinsic {
        MathIntrinsic::FittingAdd => Some(BinOp::Add),
        MathIntrinsic::FittingSub => Some(BinOp::Sub),
        MathIntrinsic::FittingMul => Some(BinOp::Mul),
        MathIntrinsic::Abs
        | MathIntrinsic::Min
        | MathIntrinsic::Max
        | MathIntrinsic::Pow
        | MathIntrinsic::Sqrt
        | MathIntrinsic::Floor
        | MathIntrinsic::Ceil
        | MathIntrinsic::Round
        | MathIntrinsic::Sin
        | MathIntrinsic::Cos
        | MathIntrinsic::Tan
        | MathIntrinsic::Ln
        | MathIntrinsic::Exp
        | MathIntrinsic::Tanh
        | MathIntrinsic::Exp2
        | MathIntrinsic::Log2
        | MathIntrinsic::Atan2
        | MathIntrinsic::Fract
        | MathIntrinsic::Clamp
        | MathIntrinsic::Mix
        | MathIntrinsic::Smoothstep
        | MathIntrinsic::Step
        | MathIntrinsic::Sign
        | MathIntrinsic::WrappingAdd
        | MathIntrinsic::WrappingSub
        | MathIntrinsic::WrappingMul
        | MathIntrinsic::VecDot
        | MathIntrinsic::VecLength
        | MathIntrinsic::VecNormalize
        | MathIntrinsic::VecCross
        | MathIntrinsic::VecReflect
        | MathIntrinsic::VecMix
        | MathIntrinsic::VecFloor
        | MathIntrinsic::VecCeil
        | MathIntrinsic::VecFract
        | MathIntrinsic::VecSqrt
        | MathIntrinsic::VecAbs
        | MathIntrinsic::VecMin
        | MathIntrinsic::VecMax
        | MathIntrinsic::VecClamp => None,
    }
}

/// Unary operations in MIR.
///
/// These operations take a single operand and produce a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnOp {
    /// Logical negation: `!operand`
    Not,
    /// Bitwise negation: `~operand`
    BitwiseNot,
    /// Arithmetic negation: `-operand`
    Neg,
    /// Await an async operation, suspending until completion
    Await,
}
