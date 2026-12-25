// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The reference interpreter: MIR bodies run directly, every step checked.
//!
//! It reads MIR only, never the AST, and decides no representation of its
//! own. Each local holds a tagged value at the width its declared type
//! gives it, so arithmetic happens at the width the compiled program uses
//! and an overflow, a division by zero, a read of a local never written or a
//! jump to no block is a trap naming the body, the block and the statement
//! where it happened, rather than a wrong answer. Every run is bounded by
//! fuel, so a body that never returns ends in a trap too.
//!
//! # Values on the heap: the checked shim
//!
//! The interpreter does not reimplement the runtime. A runtime entry point
//! runs as the compiled program runs it: the runtime library, loaded as a
//! dynamic library when a run starts, with its heap guard on. What the
//! interpreter adds is checking at the boundary.
//!
//! - **Memory is the compiled program's.** A local holding a value as its
//!   bytes (a struct, a tuple, an optional) is a buffer laid out by the
//!   layout authority codegen reads (`RcClassifier::value_layout`); a place
//!   projection is an offset that authority gives. A counted value is the
//!   runtime's own block, held as its address.
//! - **A shadow table owns the truth about blocks.** Every block the
//!   program holds has an entry: a provenance id, the count the program's
//!   retains and releases say it has, and whether it is live. `IncRef`,
//!   `DecRef` and frees go through it, so a count below zero, a second free
//!   or a touch of a freed block traps at the MIR statement.
//! - **A runtime call is checked on both sides.** Before it, every address
//!   argument must name a live block and an index must be within the length
//!   read from the block's header, through the header layout the runtime and
//!   codegen share. After it, the shadow is updated from the entry's declared
//!   effect (what it stores, removes, allocates, hands back as a borrow) and
//!   reconciled with the counts in the real headers: a declaration the
//!   runtime does not keep is a trap, as is a count that moved unseen.
//! - **What it cannot see** is a fault inside the runtime that both engines
//!   share; the heap guard narrows that, and nothing removes it.
//!
//! What runs today: scalars at every width, calls and `out` parameters,
//! the math intrinsics, strings, and places in memory: every local held in
//! bytes as the compiled program holds it, a field reached at the offset the
//! MIR layout gives it, a reference to a place being its address, and a
//! struct, a tuple or an optional held as its bytes built, copied, tested
//! and compared in place. Counts change through the shadow, a block whose
//! last reference goes is freed by its type's release plan, and a runtime
//! call has every address argument checked live and every block it takes
//! over settled against its declared effect. A call through a trait or a
//! base class runs the body the vtable of the class its receiver was built
//! as fills the slot with, read from the fills codegen writes vtables from.
//! A closure is built from the environment the type facts settled for it, a
//! call through a closure or a function value runs the body its header
//! names with the closure as its environment, and a closure is released by
//! its environment's plan. A collection registers with the runtime what the
//! element plan says for its element types, and the runtime calls back into
//! the machine for each element callback and each closure it is handed
//! (`callbacks.rs`), so an element is released, copied, ordered, matched and
//! hashed by its MIR plans and bodies.
//!
//! Not yet run, each refused as [`Trap::Unsupported`]: an enum held as its
//! bytes, a counted aggregate (a class instance or tuple in a block, a boxed
//! optional or enum), an optional held as its bytes matched field by field
//! in a set or map, a release plan other than a string's, a closure's or a
//! collection's, or a constant table. Not yet checked: the effects beyond
//! taking a block over.

mod blocks;
mod boundary;
mod callbacks;
mod closures;
mod collections;
mod frame;
mod heap;
mod integer;
mod machine;
mod math;
mod places;
mod registration;
mod runtime_calls;
mod scalar;
mod values;

pub use machine::{Machine, Trap};
pub use runtime_calls::{CallbackEntry, CallbackShape, EntryPoint, RuntimeCalls, Trampoline};
pub use scalar::{Value, Width};
