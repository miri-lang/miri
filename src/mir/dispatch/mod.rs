// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The settled shape of dynamic dispatch: the slot numbering every vtable
//! shares, which vtable a constructed instance points at, which slots of each
//! vtable a program fills, and the methods a container asks of its elements.
//!
//! These are products the pipeline settles once lowering is done and code
//! generation reads as data. How a slot's target is resolved — the rules of
//! method dispatch — stays with MIR lowering.

mod element_equality;
mod vtable;

pub use element_equality::{
    element_hash_symbol, is_class_matched_by_synthesized_equality,
    is_matched_through_its_own_equals, matched_element_types, ordered_element_types,
    synthesized_equality_symbol, tuple_compare_symbol,
};
pub(crate) use vtable::constructed_class;
pub use vtable::{
    constructed_vtable_symbols, released_by_runtime_class, slot_convention_table, FilledSlot,
    VtableFills, VtableInstance, VtableLayout, DROP_SLOT,
};

pub use crate::type_checker::context::class_needs_vtable;

pub use crate::ast::implicit_methods::ELEMENT_METHOD_NAMES;
