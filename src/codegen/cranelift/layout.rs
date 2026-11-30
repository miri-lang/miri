// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The machine type of each word of the MIR layout.
//!
//! Where a field lives, how large a payload is and what word a value is held
//! in are decided in MIR (`mir::type_facts::payload_layout`); codegen only
//! maps each word to the Cranelift type it is loaded and stored at.

use crate::mir::type_facts::payload_layout::Word;
use cranelift_codegen::ir::types;
use cranelift_codegen::ir::Type as CraneliftType;

/// The Cranelift type a word of the MIR layout is held in, a pointer being
/// `ptr_ty`.
pub fn machine_type(word: Word, ptr_ty: CraneliftType) -> CraneliftType {
    match word {
        Word::Int(bytes) => CraneliftType::int_with_byte_size(bytes as u16).unwrap_or(types::I64),
        Word::Float(2) => types::F16,
        Word::Float(4) => types::F32,
        Word::Float(_) => types::F64,
        Word::Pointer => ptr_ty,
    }
}
