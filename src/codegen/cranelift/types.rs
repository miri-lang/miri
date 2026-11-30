// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Type translation from Miri AST types to Cranelift types.

use crate::ast::types::{Type, TypeKind};
use crate::codegen::cranelift::layout::machine_type;
use crate::mir::type_facts::payload_layout::word_of;
use cranelift_codegen::ir::Type as CraneliftType;

/// Translate a Miri type to a Cranelift type.
///
/// All Miri types map to a Cranelift type — heap-managed types collapse to
/// `ptr_ty`, primitives to their fixed-width Cranelift equivalent.
pub fn translate_type(ty: &Type, ptr_ty: CraneliftType) -> CraneliftType {
    translate_type_kind(&ty.kind, ptr_ty)
}

/// Translate a Miri TypeKind to a Cranelift type: the machine type of the
/// word MIR holds a value of `kind` in (`payload_layout::word_of`).
pub fn translate_type_kind(kind: &TypeKind, ptr_ty: CraneliftType) -> CraneliftType {
    machine_type(word_of(kind), ptr_ty)
}
