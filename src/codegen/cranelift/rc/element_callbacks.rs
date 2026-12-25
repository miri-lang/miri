// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The functions a container's callback words hold, as code building the
//! container names them.
//!
//! What each word holds for one element type is planned once, in
//! `mir::type_facts` ([`TypeFacts::element_callbacks`],
//! [`TypeFacts::element_matching`]); this module reads that plan at the
//! code being translated and declares each planned function, with the
//! signature its role gives it, so its address can be handed to a runtime
//! setter or written into a constant table's header.
//!
//! [`TypeFacts::element_callbacks`]: crate::mir::type_facts::TypeFacts::element_callbacks
//! [`TypeFacts::element_matching`]: crate::mir::type_facts::TypeFacts::element_matching

use crate::ast::types::TypeKind;
use crate::codegen::cranelift::translator::{FunctionTranslator, ModuleCtx, TypeCtx};
use crate::error::CodegenError;
use crate::mir::type_facts::{
    CallbackAnswer, ElementCallback, ElementCallbacks, ElementOrder, RegisteringCode, TypeFacts,
};

use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, Value};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

/// The signature a container calls `callback` with.
fn callback_signature(
    callback: &ElementCallback,
    ptr_type: cl_types::Type,
    call_conv: CallConv,
) -> Signature {
    let returns = match callback.role.answer() {
        CallbackAnswer::Nothing => Vec::new(),
        CallbackAnswer::Word => vec![AbiParam::new(ptr_type)],
        CallbackAnswer::Byte => vec![AbiParam::new(cl_types::I8)],
        CallbackAnswer::Int64 => vec![AbiParam::new(cl_types::I64)],
    };
    Signature {
        params: vec![AbiParam::new(ptr_type); callback.role.arity()],
        returns,
        call_conv,
    }
}

/// Declares `callback` in `module` as a function linked elsewhere, called
/// with `call_conv`.
pub(crate) fn declare_callback(
    callback: &ElementCallback,
    module: &mut ObjectModule,
    ptr_type: cl_types::Type,
    call_conv: CallConv,
) -> Result<FuncId, CodegenError> {
    let signature = callback_signature(callback, ptr_type, call_conv);
    module
        .declare_function(&callback.link_name, Linkage::Import, &signature)
        .map_err(|e| CodegenError::declare_function(callback.link_name.clone(), e.to_string()))
}

impl<'a> FunctionTranslator<'a> {
    /// The code being translated, as the element plan reads it.
    fn registering_code<'t>(type_ctx: &'t TypeCtx) -> RegisteringCode<'t> {
        RegisteringCode {
            open: type_ctx.open_params,
            bound: type_ctx.bound_params,
        }
    }

    /// Every callback a list or an array of `elem_kind` carries, as
    /// [`TypeFacts::element_callbacks`] plans it.
    pub(crate) fn element_callbacks(
        elem_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<ElementCallbacks, CodegenError> {
        (type_ctx.facts)
            .element_callbacks(elem_kind, Self::registering_code(type_ctx))
            .map_err(CodegenError::Internal)
    }

    /// The function releasing one element of `elem_kind`, as
    /// [`TypeFacts::element_drop_callback`] plans it.
    pub(crate) fn element_drop_callback(
        elem_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<Option<ElementCallback>, CodegenError> {
        (type_ctx.facts)
            .element_drop_callback(elem_kind, Self::registering_code(type_ctx))
            .map_err(CodegenError::Internal)
    }

    /// The function copying one element of `elem_kind`, as
    /// [`TypeFacts::element_clone_callback`] plans it.
    pub(crate) fn element_clone_callback(
        elem_kind: &TypeKind,
        facts: &TypeFacts,
    ) -> Option<ElementCallback> {
        facts.element_clone_callback(elem_kind)
    }

    /// How a list or an array orders its elements of `elem_kind`, as
    /// [`TypeFacts::element_order`] plans it.
    pub(crate) fn element_order(elem_kind: &TypeKind, type_ctx: &TypeCtx) -> ElementOrder {
        type_ctx
            .facts
            .element_order(elem_kind, type_ctx.open_params)
    }

    /// The address of `callback`, as a pointer-sized value of the function
    /// being built.
    pub(crate) fn callback_addr(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callback: &ElementCallback,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let call_conv = builder.func.signature.call_conv;
        let func_id = declare_callback(callback, ctx.module, ptr_type, call_conv)?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        Ok(builder.ins().func_addr(ptr_type, local_func))
    }
}
