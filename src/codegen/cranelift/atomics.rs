// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Atomic operations on the host.
//!
//! An atomic builtin is one read-modify-write of one buffer element, so the
//! host runs it as a CPU atomic instruction on the element's address,
//! sequentially consistent, and yields the element it found, as the device
//! does. The element's address is the one an index write reaches, checked
//! against the buffer's length unless the index is proven in range.

use crate::ast::types::{atomic_inner_kind, TypeKind};
use crate::codegen::cranelift::translator::{FunctionTranslator, ModuleCtx, TypeCtx};
use crate::codegen::cranelift::types::translate_type_kind;
use crate::error::CodegenError;
use crate::mir::backend::gpu::GpuAtomicOp;
use crate::mir::{Local, Operand, Place};
use cranelift_codegen::ir::{types as cl_types, AtomicRmwOp, InstBuilder, MemFlagsData, Value};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::collections::HashMap;

/// What an atomic operation acts on: the element, the value it combines
/// with the element, and the value `compare_exchange` expects to find.
pub(crate) struct AtomicOperands<'r> {
    pub(crate) element: &'r Place,
    pub(crate) value: &'r Operand,
    pub(crate) expected: Option<&'r Operand>,
}

/// The scalar an atomic element holds, as the instruction acting on it
/// reads it: its machine type and whether it compares without a sign.
#[derive(Clone, Copy)]
struct AtomicWord {
    ty: cl_types::Type,
    is_unsigned: bool,
}

impl FunctionTranslator<'_> {
    /// Run `op` on the element `operands` names and yield the element it
    /// found there.
    pub(crate) fn translate_atomic_op(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: GpuAtomicOp,
        operands: AtomicOperands,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let word = Self::atomic_word(operands.element, type_ctx)?;
        let address = Self::slot_address(builder, ctx, operands.element, locals, type_ctx)?;
        let value = Self::atomic_operand(builder, ctx, operands.value, word, locals, type_ctx)?;
        let flags = MemFlagsData::new();
        let Some(rmw) = read_modify_write(op, word.is_unsigned) else {
            let expected = operands.expected.ok_or_else(|| {
                CodegenError::Internal(format!("atomic {op} has no expected value"))
            })?;
            let expected = Self::atomic_operand(builder, ctx, expected, word, locals, type_ctx)?;
            return Ok(builder.ins().atomic_cas(flags, address, expected, value));
        };
        Ok(builder
            .ins()
            .atomic_rmw(word.ty, flags, rmw, address, value))
    }

    /// The scalar the atomic element `element` holds.
    fn atomic_word(element: &Place, type_ctx: &TypeCtx) -> Result<AtomicWord, CodegenError> {
        let kind = Self::resolve_projected_type_kind(element, type_ctx)?;
        let scalar = atomic_inner_kind(&kind).ok_or_else(|| {
            CodegenError::Internal(format!(
                "`{element}` is the element of an atomic operation but holds `{kind:?}`"
            ))
        })?;
        if !matches!(scalar, TypeKind::I32 | TypeKind::U32) {
            return Err(CodegenError::Internal(format!(
                "`{element}` is an atomic element holding `{scalar:?}`, not a 32-bit integer"
            )));
        }
        Ok(AtomicWord {
            ty: translate_type_kind(scalar, type_ctx.ptr_type),
            is_unsigned: Self::is_unsigned_type_kind(scalar),
        })
    }

    /// `operand` at the width of the atomic element it combines with.
    fn atomic_operand(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        operand: &Operand,
        word: AtomicWord,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let value = Self::translate_operand(builder, ctx, operand, locals, type_ctx, None)?;
        let ty = builder.func.dfg.value_type(value);
        Self::cast_value_with_sign(builder, value, ty, word.ty, word.is_unsigned)
    }
}

/// The read-modify-write instruction `op` is on an element that compares
/// without a sign when `is_unsigned`; `None` for `compare_exchange`, which
/// is a compare-and-swap.
fn read_modify_write(op: GpuAtomicOp, is_unsigned: bool) -> Option<AtomicRmwOp> {
    match op {
        GpuAtomicOp::Add => Some(AtomicRmwOp::Add),
        GpuAtomicOp::Sub => Some(AtomicRmwOp::Sub),
        GpuAtomicOp::And => Some(AtomicRmwOp::And),
        GpuAtomicOp::Or => Some(AtomicRmwOp::Or),
        GpuAtomicOp::Xor => Some(AtomicRmwOp::Xor),
        GpuAtomicOp::Min if is_unsigned => Some(AtomicRmwOp::Umin),
        GpuAtomicOp::Min => Some(AtomicRmwOp::Smin),
        GpuAtomicOp::Max if is_unsigned => Some(AtomicRmwOp::Umax),
        GpuAtomicOp::Max => Some(AtomicRmwOp::Smax),
        GpuAtomicOp::Exchange => Some(AtomicRmwOp::Xchg),
        GpuAtomicOp::CompareExchange => None,
    }
}
