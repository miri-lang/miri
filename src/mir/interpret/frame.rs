// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! One call's locals, each held in memory as the compiled program holds it,
//! and the loads and stores that read and write a value there.
//!
//! A local's bytes are as many as its type takes: the size of the layout it
//! is held in as its bytes (`Body::value_layout`), or the word MIR holds it
//! in (`payload_layout::word_of`). So a place has an address, a reference to
//! it is that address, and a value held inline is read field by field at the
//! offsets the MIR layout gives, exactly where the compiled program reads it.
//! Each local also records whether it was written, so a read of one that was
//! never written, or whose storage ended, is a trap rather than a read of
//! whatever bytes are there.

use super::collections::Header;
use super::integer::Width;
use super::scalar::Value;
use crate::ast::types::TypeKind;
use crate::mir::type_facts::payload_layout::word_of;
use crate::mir::{Body, HeaderRead, Local};

/// The bytes of a pointer on the host the interpreter runs on.
pub(super) const POINTER: u32 = std::mem::size_of::<usize>() as u32;

/// One local's memory, aligned for any scalar, and whether it holds a value.
struct Slot {
    cells: Box<[u128]>,
    written: bool,
}

/// One call's locals.
pub(super) struct Frame {
    slots: Vec<Slot>,
    /// Each collection header read once ahead of a loop that is to leave it
    /// unchanged, with the header as it was read.
    pub(super) header_reads: Vec<(HeaderRead, Header)>,
}

/// The bytes a value of `kind`, written in `body`, takes.
pub(super) fn size_of(body: &Body, kind: &TypeKind) -> u32 {
    match body.value_layout(kind) {
        Some(layout) => layout.size,
        None => word_of(kind).bytes(POINTER),
    }
}

impl Frame {
    /// The frame of `body`, every local unwritten.
    pub(super) fn new(body: &Body) -> Frame {
        let slots = (body.local_decls.iter())
            .map(|decl| {
                let bytes = size_of(body, &decl.ty.kind) as usize;
                Slot {
                    cells: vec![0u128; bytes.div_ceil(16).max(1)].into_boxed_slice(),
                    written: false,
                }
            })
            .collect();
        Frame {
            slots,
            header_reads: Vec::new(),
        }
    }

    /// The address of `local`'s bytes; `None` for a local the body does not
    /// declare.
    pub(super) fn address(&self, local: Local) -> Option<u64> {
        (self.slots.get(local.0)).map(|slot| slot.cells.as_ptr() as u64)
    }

    /// The local whose bytes start at `address`; `None` when no local's do.
    pub(super) fn local_at(&self, address: u64) -> Option<Local> {
        (self.slots.iter())
            .position(|slot| slot.cells.as_ptr() as u64 == address)
            .map(Local)
    }

    /// Whether `local` holds a value.
    pub(super) fn is_written(&self, local: Local) -> bool {
        self.slots.get(local.0).is_some_and(|slot| slot.written)
    }

    /// Records whether `local` holds a value.
    pub(super) fn set_written(&mut self, local: Local, written: bool) {
        if let Some(slot) = self.slots.get_mut(local.0) {
            slot.written = written;
        }
    }
}

/// The value of type `kind` held at `address`; `counted` when the type is a
/// counted block's.
///
/// # Safety
///
/// `address` names at least the bytes a value of `kind` takes, readable: a
/// frame slot, a field of one, or a field of a block the heap shadow knows to
/// be live.
pub(super) unsafe fn load(address: u64, kind: &TypeKind, counted: bool) -> Value {
    let bytes = word_of(kind).bytes(POINTER) as usize;
    if let Some(width @ Width { bits: 128, .. }) = Width::of(kind) {
        // SAFETY: the caller names sixteen readable bytes.
        let bits = unsafe { std::ptr::read_unaligned(address as *const u128) };
        return Value::Int { bits, width };
    }
    let mut word = [0u8; 8];
    // SAFETY: the caller names `bytes` readable bytes, at most eight here.
    unsafe {
        std::ptr::copy_nonoverlapping(address as *const u8, word.as_mut_ptr(), bytes.min(8));
    }
    Value::of_word(u64::from_le_bytes(word), kind, counted)
}

/// Writes `value` at `address` as a value of `kind` is held.
///
/// # Safety
///
/// `address` names at least the bytes a value of `kind` takes, writable.
pub(super) unsafe fn store(address: u64, kind: &TypeKind, value: Value) {
    let bytes = word_of(kind).bytes(POINTER) as usize;
    let bits: u128 = match value {
        Value::Int { bits, .. } => bits,
        Value::F32(x) => u128::from(x.to_bits()),
        Value::F64(x) => u128::from(x.to_bits()),
        Value::Bool(b) => u128::from(b),
        Value::Unit => return,
        Value::Addr(address) => u128::from(address),
    };
    let le = bits.to_le_bytes();
    // SAFETY: the caller names `bytes` writable bytes, at most sixteen.
    unsafe { std::ptr::copy_nonoverlapping(le.as_ptr(), address as *mut u8, bytes.min(16)) };
}

/// Copies `size` bytes from `from` to `to`.
///
/// # Safety
///
/// Both name `size` bytes, `from` readable and `to` writable; they may
/// overlap.
pub(super) unsafe fn copy(from: u64, to: u64, size: u32) {
    // SAFETY: as the caller states.
    unsafe { std::ptr::copy(from as *const u8, to as *mut u8, size as usize) };
}

/// The `size` bytes at `address`.
///
/// # Safety
///
/// `address` names `size` readable bytes.
pub(super) unsafe fn bytes_at(address: u64, size: u32) -> Vec<u8> {
    // SAFETY: as the caller states.
    unsafe { std::slice::from_raw_parts(address as *const u8, size as usize) }.to_vec()
}
