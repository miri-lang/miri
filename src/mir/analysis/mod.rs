// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! CFG analysis utilities for MIR.
//!
//! This module provides analysis passes that compute properties of the control flow graph:
//!
//! - **Constant locals**: The integer locals holding one constant for as long
//!   as they hold anything, so two of different values index two elements.
//! - **Copies read in place**: The copies of a value held as its bytes whose
//!   every read can take its bytes from where they were copied from.
//! - **Dominators**: Compute dominator trees and dominance frontiers for SSA construction
//!   and loop detection. A block `A` dominates block `B` if every path from the entry
//!   to `B` must pass through `A`.
//! - **Element matching**: What code the runtime runs when it matches or
//!   orders the elements of a container.
//! - **Heap effects**: Which calls may release a value their caller lends
//!   them, decided over the whole program.
//! - **Lent copies**: The locals holding nothing but a copy of a parameter
//!   the body is lent, whose release never runs a drop hook.
//! - **Header reach**: Which calls a loop may make without changing the header
//!   of a collection the body holds: the collection's aliases, and whether it
//!   holds a reference of its own.
//! - **Loops**: The natural loops of a body, each found along the edges back to
//!   its header, and the comparison of two locals a block switches on.
//! - **Non-negative locals**: The integer locals no definition can make
//!   negative.
//! - **Stable headers**: Whether a loop leaves the header of a collection it
//!   indexes unchanged.
//! - **Traversal**: The reverse postorder a forward dataflow visits blocks in.
//! - **Value ranges**: The values each integer local of a device body may
//!   hold at each point.
//!
//! These analyses are foundational for optimization passes and SSA transformation.

pub mod constant_locals;
pub mod copies_read_in_place;
pub mod dominators;
pub mod element_matching;
pub mod header_reach;
pub mod heap_effects;
pub mod lent_copies;
pub mod loops;
pub mod non_negative;
pub mod stable_headers;
pub mod traversal;
pub mod value_ranges;
