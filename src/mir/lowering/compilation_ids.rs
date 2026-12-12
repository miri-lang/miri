// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Per-compilation identifier allocators.
//!
//! Some identifiers chosen during lowering are emitted into the generated
//! artifact: GPU kernel entry names, and the device handles that name a
//! persistent device buffer across dispatches. Both must be unique within a
//! single build and identical across builds of the same source.
//!
//! A process-global counter satisfies uniqueness but not stability. A
//! long-lived compiler host — an agent session, a watch loop, an IDE backend —
//! keeps such a counter advancing between compilations, so the same source
//! yields different names and different handles on each build, and therefore
//! different bytes. [`CompilationIds`] decouples both id spaces from process
//! lifetime: one allocator per compilation, shared across every body lowered in
//! it, so the same source always reproduces the same ids.
//!
//! Kernel indices are keyed by AST node id, which keeps the assignment
//! idempotent: a node lowered more than once in a compilation (e.g. a generic
//! method reached by two instantiations sharing one device kernel) always maps
//! to the same index. Device handles have no such node to key on and are handed
//! out sequentially in allocation order.
//!
//! The vtable slot numbering rides along for the same reason: every virtual
//! call lowered in a compilation indexes by it, so it is derived from the
//! type table once, on the first call that needs it, and shared from then on.
//! So does the constant table each `const` array is read as: decided on its
//! first read, a refusal included, and shared by every later one, in
//! whichever body it sits.

use super::dispatch_symbols::VtableLayout;
use crate::ast::types::TypeKind;
use crate::mir::constant_table::ConstantTable;
use crate::mir::symbol::InstantiationKey;
use crate::type_checker::context::TypeDefinition;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The id allocators shared across the bodies of one compilation.
pub type SharedCompilationIds = Rc<RefCell<CompilationIds>>;

/// Whether one `const` array, read at one type, is a constant table: the
/// table it is read as, or `None` when it is built where it is read.
pub type ConstantTableDecision = Option<Rc<ConstantTable>>;

/// Builds a fresh, empty [`SharedCompilationIds`]. One is created per
/// compilation (so ids reset per compilation) and shared across every body
/// lowered in that compilation (so ids stay unique within the build).
pub fn new_shared_compilation_ids() -> SharedCompilationIds {
    Rc::new(RefCell::new(CompilationIds::default()))
}

/// Allocates compilation-local, deterministic kernel indices and device handles.
///
/// Shared (via `Rc<RefCell<_>>`) across every function body lowered in a single
/// compilation so that ids are unique within the build, and reset per
/// compilation so that the same source always produces the same ids.
#[derive(Debug)]
pub struct CompilationIds {
    /// A kernel-bearing AST node and the instantiation it is lowered at →
    /// its assigned kernel index, keeping assignment idempotent per pair.
    assigned: HashMap<(usize, InstantiationKey), usize>,
    /// Next kernel index to hand out, in first-seen order.
    next: usize,
    /// Next device handle to hand out. The runtime reserves `0` as the
    /// host-resident sentinel, so allocation starts at `1`.
    next_device_handle: u64,
    /// The slot numbering every vtable of this compilation shares, derived on
    /// first use.
    vtable_layout: Option<Rc<VtableLayout>>,
    /// The constant table each `const` array is read as, or `None` for one
    /// built where it is read, by the node of its value and then the type it
    /// is read at, so every read of it in the program shares one decision.
    constant_tables: HashMap<usize, Vec<(TypeKind, ConstantTableDecision)>>,
}

impl Default for CompilationIds {
    fn default() -> Self {
        Self {
            assigned: HashMap::new(),
            next: 0,
            next_device_handle: 1,
            vtable_layout: None,
            constant_tables: HashMap::new(),
        }
    }
}

impl CompilationIds {
    /// Returns the compilation-local index for `ast_id` lowered at
    /// `instantiation`, assigning the next sequential index the first time the
    /// pair is seen and returning the same index on any later lookup of it.
    ///
    /// The node alone is not the key: a kernel written in a generic body is
    /// lowered once per instantiation, and each may emit different WGSL, so
    /// each needs a name of its own. Lowerings at one instantiation — the
    /// residency specializations of one function — emit the same kernel and
    /// share it.
    pub fn index_for(&mut self, ast_id: usize, instantiation: &InstantiationKey) -> usize {
        let key = (ast_id, instantiation.clone());
        if let Some(&index) = self.assigned.get(&key) {
            return index;
        }
        let index = self.next;
        self.next += 1;
        self.assigned.insert(key, index);
        index
    }

    /// The vtable slot numbering of this compilation, derived from
    /// `type_defs` the first time it is asked for.
    pub fn vtable_layout(
        &mut self,
        type_defs: &HashMap<String, TypeDefinition>,
    ) -> Rc<VtableLayout> {
        Rc::clone(
            self.vtable_layout
                .get_or_insert_with(|| Rc::new(VtableLayout::of(type_defs))),
        )
    }

    /// The decision already made for the value at node `value` read at the
    /// type `ty`: the table it is read as, or `None` when it is built where
    /// it is read. `None` when no read of it has been decided yet.
    pub fn constant_table(&self, value: usize, ty: &TypeKind) -> Option<ConstantTableDecision> {
        let decided = self.constant_tables.get(&value)?;
        (decided.iter())
            .find(|(read_at, _)| read_at == ty)
            .map(|(_, table)| table.clone())
    }

    /// Keeps `table` as the decision for the value at node `value` read at
    /// the type `ty`, and hands back the shared table.
    pub fn keep_constant_table(
        &mut self,
        value: usize,
        ty: &TypeKind,
        table: Option<ConstantTable>,
    ) -> ConstantTableDecision {
        let table = table.map(Rc::new);
        (self.constant_tables.entry(value).or_default()).push((ty.clone(), table.clone()));
        table
    }

    /// Hands out the next device handle for this compilation.
    pub fn fresh_device_handle(&mut self) -> u64 {
        let handle = self.next_device_handle;
        self.next_device_handle += 1;
        handle
    }
}
