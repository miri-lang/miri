// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The functions a container's callback words hold, as code building the
//! container names them.
//!
//! What each word holds for one element type is planned once, in
//! `mir::type_facts` ([`TypeFacts::element_callbacks`],
//! [`TypeFacts::element_matching`]); this module reads that plan at the
//! code being translated and declares each planned function, with the
//! signature its role gives it, so its address can be written into a
//! constant table's header or handed to a runtime setter. Every container
//! built at run time is registered here, through the setters of its kind,
//! so no path asks a callback question the plan does not answer.
//!
//! [`TypeFacts::element_callbacks`]: crate::mir::type_facts::TypeFacts::element_callbacks
//! [`TypeFacts::element_matching`]: crate::mir::type_facts::TypeFacts::element_matching

use crate::ast::types::TypeKind;
use crate::codegen::cranelift::translator::{FunctionTranslator, LayoutCtx, ModuleCtx, TypeCtx};
use crate::codegen::cranelift::value_locals::uncompiled_counted_member;
use crate::error::CodegenError;
use crate::mir::type_facts::{
    slot_release, CallbackAnswer, CallbackRole, ElementCallback, ElementCallbacks, ElementOrder,
    RegisteringCode, SlotRelease,
};

use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, Value};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

/// A runtime call recording one pointer-sized setting on a container.
pub(crate) type ContainerSetter =
    fn(&mut FunctionBuilder, &mut ModuleCtx, Value, Value) -> Result<(), CodegenError>;

/// The runtime setters through which a set's elements, or a map's keys, learn
/// how two of them are matched.
#[derive(Clone, Copy)]
pub(crate) struct ElementIdentitySetters {
    /// Selects the built-in rule: raw bytes or string content.
    pub(crate) set_kind: ContainerSetter,
    /// Routes matching through a generated `equals` thunk.
    pub(crate) set_equals_fn: ContainerSetter,
    /// Routes hashing through the generated `hash` thunk consistent with it.
    pub(crate) set_hash_fn: ContainerSetter,
}

/// The runtime setters through which a list's or array's elements learn how
/// two of them are ordered.
#[derive(Clone, Copy)]
pub(crate) struct ElementOrderSetters {
    /// Selects how an element's bytes read as its value: signed, unsigned or float.
    pub(crate) set_kind: ContainerSetter,
    /// Routes ordering through a generated `compare` thunk.
    pub(crate) set_compare_fn: ContainerSetter,
}

/// The runtime setters a container of one element type is handed what the
/// element plan names for it through.
#[derive(Clone, Copy)]
pub(crate) struct ElementCallbackSetters {
    /// How the container matches its elements, for a set and a map's keys.
    pub(crate) identity: Option<ElementIdentitySetters>,
    pub(crate) set_drop: ContainerSetter,
    pub(crate) set_clone: ContainerSetter,
    /// How the container orders its elements, for a list and an array.
    pub(crate) order: Option<ElementOrderSetters>,
    /// Whether the copy is registered for an element the container never
    /// releases. A map registers a key's copy only beside the key's release.
    pub(crate) copies_unreleased: bool,
}

impl<'a> FunctionTranslator<'a> {
    /// The setters of a list's elements.
    pub(crate) const LIST_CALLBACK_SETTERS: ElementCallbackSetters = ElementCallbackSetters {
        identity: None,
        set_drop: Self::call_rt_list_set_elem_drop_fn,
        set_clone: Self::call_rt_list_set_elem_clone_fn,
        order: Some(ElementOrderSetters {
            set_kind: Self::call_rt_list_set_elem_order_kind,
            set_compare_fn: Self::call_rt_list_set_elem_compare_fn,
        }),
        copies_unreleased: true,
    };

    /// The setters of an array's elements.
    pub(crate) const ARRAY_CALLBACK_SETTERS: ElementCallbackSetters = ElementCallbackSetters {
        identity: None,
        set_drop: Self::call_rt_array_set_elem_drop_fn,
        set_clone: Self::call_rt_array_set_elem_clone_fn,
        order: Some(ElementOrderSetters {
            set_kind: Self::call_rt_array_set_elem_order_kind,
            set_compare_fn: Self::call_rt_array_set_elem_compare_fn,
        }),
        copies_unreleased: true,
    };

    /// The setters of a set's elements.
    pub(crate) const SET_CALLBACK_SETTERS: ElementCallbackSetters = ElementCallbackSetters {
        identity: Some(ElementIdentitySetters {
            set_kind: Self::call_rt_set_set_elem_kind,
            set_equals_fn: Self::call_rt_set_set_elem_equals_fn,
            set_hash_fn: Self::call_rt_set_set_elem_hash_fn,
        }),
        set_drop: Self::call_rt_set_set_elem_drop_fn,
        set_clone: Self::call_rt_set_set_elem_clone_fn,
        order: None,
        copies_unreleased: true,
    };

    /// The setters of a map's keys.
    pub(crate) const MAP_KEY_CALLBACK_SETTERS: ElementCallbackSetters = ElementCallbackSetters {
        identity: Some(ElementIdentitySetters {
            set_kind: Self::call_rt_map_set_key_kind,
            set_equals_fn: Self::call_rt_map_set_key_equals_fn,
            set_hash_fn: Self::call_rt_map_set_key_hash_fn,
        }),
        set_drop: Self::call_rt_map_set_key_drop_fn,
        set_clone: Self::call_rt_map_set_key_clone_fn,
        order: None,
        copies_unreleased: false,
    };

    /// The setters of a map's values.
    pub(crate) const MAP_VALUE_CALLBACK_SETTERS: ElementCallbackSetters = ElementCallbackSetters {
        identity: None,
        set_drop: Self::call_rt_map_set_val_drop_fn,
        set_clone: Self::call_rt_map_set_val_clone_fn,
        order: None,
        copies_unreleased: true,
    };

    /// The code registering a container, as the element plan reads it.
    fn registering_code(layout: LayoutCtx<'_>) -> RegisteringCode<'_> {
        RegisteringCode {
            open: layout.open_params,
            bound: layout.bound_params,
        }
    }

    /// Every callback a container of `elem_kind` carries, as
    /// [`TypeFacts::element_callbacks`](crate::mir::type_facts::TypeFacts::element_callbacks)
    /// plans it.
    pub(crate) fn element_callbacks(
        elem_kind: &TypeKind,
        layout: LayoutCtx,
    ) -> Result<ElementCallbacks, CodegenError> {
        Self::refuse_counted_members(elem_kind, layout)?;
        (layout.facts)
            .element_callbacks(elem_kind, Self::registering_code(layout))
            .map_err(CodegenError::Internal)
    }

    /// The function releasing one element of `elem_kind`, as
    /// [`TypeFacts::element_drop_callback`](crate::mir::type_facts::TypeFacts::element_drop_callback)
    /// plans it for the container's release callback, or `None` when the
    /// element holds no reference to release.
    pub(crate) fn element_release(
        elem_kind: &TypeKind,
        layout: LayoutCtx,
    ) -> Result<Option<ElementCallback>, CodegenError> {
        Self::refuse_counted_members(elem_kind, layout)?;
        (layout.facts)
            .element_drop_callback(elem_kind, Self::registering_code(layout))
            .map_err(CodegenError::Internal)
    }

    /// Refuses an element of `elem_kind` held as its bytes with counted
    /// members among them, whose thunks are not compiled yet.
    fn refuse_counted_members(elem_kind: &TypeKind, layout: LayoutCtx) -> Result<(), CodegenError> {
        match slot_release(elem_kind, layout.layout_scope()) {
            SlotRelease::Members => Err(uncompiled_counted_member()),
            SlotRelease::Word | SlotRelease::Nothing => Ok(()),
        }
    }

    /// Registers on the container at `container_ptr`, through `setters`,
    /// everything the element plan names for its elements of `elem_kind`:
    /// how they are matched first, for a set or a map's keys, since the
    /// runtime places each element by the hash of the rule in force when it
    /// arrives; then their release, their copy and their order.
    pub(crate) fn register_element_callbacks(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        elem_kind: &TypeKind,
        container_ptr: Value,
        type_ctx: &TypeCtx,
        setters: ElementCallbackSetters,
    ) -> Result<(), CodegenError> {
        if let Some(identity) = setters.identity {
            Self::register_element_identity(
                builder,
                ctx,
                elem_kind,
                container_ptr,
                type_ctx,
                identity,
            )?;
        }
        let callbacks = Self::element_callbacks(elem_kind, type_ctx.layout())?;
        Self::hand_element_callbacks(builder, ctx, &callbacks, container_ptr, type_ctx, setters)
    }

    /// Hands the release, the copy and the order `callbacks` names to the
    /// container at `container_ptr`, through `setters`; a callback the plan
    /// does not name is left as the container starts.
    pub(crate) fn hand_element_callbacks(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callbacks: &ElementCallbacks,
        container_ptr: Value,
        type_ctx: &TypeCtx,
        setters: ElementCallbackSetters,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        if let Some(drop) = &callbacks.drop {
            let addr = Self::callback_addr(builder, ctx, drop, ptr_type)?;
            (setters.set_drop)(builder, ctx, container_ptr, addr)?;
        } else if !setters.copies_unreleased {
            return Ok(());
        }
        if let Some(clone) = &callbacks.clone {
            let addr = Self::callback_addr(builder, ctx, clone, ptr_type)?;
            (setters.set_clone)(builder, ctx, container_ptr, addr)?;
        }
        match setters.order {
            Some(order) => Self::hand_element_order(
                builder,
                ctx,
                &callbacks.order,
                container_ptr,
                ptr_type,
                order,
            ),
            None => Ok(()),
        }
    }

    /// Registers how a set recognises two elements, or a map two keys, of
    /// `elem_kind` as the same one, as
    /// [`TypeFacts::element_matching`](crate::mir::type_facts::TypeFacts::element_matching)
    /// plans it: the `equals` callback and the `hash` consistent with it
    /// first, then the element kind word.
    fn register_element_identity(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        elem_kind: &TypeKind,
        container_ptr: Value,
        type_ctx: &TypeCtx,
        setters: ElementIdentitySetters,
    ) -> Result<(), CodegenError> {
        let pointer = type_ctx.ptr_type.bytes();
        let Some(matching) = (type_ctx.facts)
            .element_matching(elem_kind, type_ctx.open_params, pointer)
            .map_err(CodegenError::Internal)?
        else {
            return Ok(());
        };
        let ptr_type = type_ctx.ptr_type;
        if let Some(equals) = &matching.equals {
            let addr = Self::callback_addr(builder, ctx, equals, ptr_type)?;
            (setters.set_equals_fn)(builder, ctx, container_ptr, addr)?;
        }
        if let Some(hash) = &matching.hash {
            let addr = Self::callback_addr(builder, ctx, hash, ptr_type)?;
            (setters.set_hash_fn)(builder, ctx, container_ptr, addr)?;
        }
        let Some(word) = matching.kind else {
            return Ok(());
        };
        let kind = builder.ins().iconst(ptr_type, word);
        (setters.set_kind)(builder, ctx, container_ptr, kind)
    }

    /// Hands `order` to the container at `container_ptr` through `setters`:
    /// the order kind when it is not the runtime's signed default, and the
    /// comparator when the element has one.
    fn hand_element_order(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        order: &ElementOrder,
        container_ptr: Value,
        ptr_type: cl_types::Type,
        setters: ElementOrderSetters,
    ) -> Result<(), CodegenError> {
        if let Some(kind) = order.kind {
            let kind = builder.ins().iconst(ptr_type, kind);
            (setters.set_kind)(builder, ctx, container_ptr, kind)?;
        }
        if let Some(compare) = &order.compare {
            let addr = Self::callback_addr(builder, ctx, compare, ptr_type)?;
            (setters.set_compare_fn)(builder, ctx, container_ptr, addr)?;
        }
        Ok(())
    }

    /// Calls `callback` with `args`, the words its container would hand it
    /// for its role.
    pub(crate) fn call_callback(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callback: &ElementCallback,
        args: &[Value],
        ptr_type: cl_types::Type,
    ) -> Result<(), CodegenError> {
        let call_conv = builder.func.signature.call_conv;
        let func_id = declare_callback(callback, ctx.module, ptr_type, call_conv)?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        builder.ins().call(local_func, args);
        Ok(())
    }

    /// The address of `callback`, as a pointer-sized value of the function
    /// being built.
    pub(crate) fn callback_addr(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callback: &ElementCallback,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        Self::role_function_addr(builder, ctx, &callback.link_name, callback.role, ptr_type)
    }

    /// The address of the function `link_name`, which a header word holds
    /// and the runtime calls as a callback of `role`, as a pointer-sized
    /// value of the function being built.
    pub(crate) fn role_function_addr(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        link_name: &str,
        role: CallbackRole,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let call_conv = builder.func.signature.call_conv;
        let func_id = declare_role_function(link_name, role, ctx.module, ptr_type, call_conv)?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        Ok(builder.ins().func_addr(ptr_type, local_func))
    }
}

/// The signature a container calls a callback of `role` with.
fn callback_signature(
    role: CallbackRole,
    ptr_type: cl_types::Type,
    call_conv: CallConv,
) -> Signature {
    let returns = match role.answer() {
        CallbackAnswer::Nothing => Vec::new(),
        CallbackAnswer::Word => vec![AbiParam::new(ptr_type)],
        CallbackAnswer::Byte => vec![AbiParam::new(cl_types::I8)],
        CallbackAnswer::Int64 => vec![AbiParam::new(cl_types::I64)],
    };
    Signature {
        params: vec![AbiParam::new(ptr_type); role.arity()],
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
    declare_role_function(
        &callback.link_name,
        callback.role,
        module,
        ptr_type,
        call_conv,
    )
}

/// Declares the function `link_name`, linked elsewhere, with the signature a
/// callback of `role` has, called with `call_conv`.
fn declare_role_function(
    link_name: &str,
    role: CallbackRole,
    module: &mut ObjectModule,
    ptr_type: cl_types::Type,
    call_conv: CallConv,
) -> Result<FuncId, CodegenError> {
    let signature = callback_signature(role, ptr_type, call_conv);
    module
        .declare_function(link_name, Linkage::Import, &signature)
        .map_err(|e| CodegenError::declare_function(link_name.to_string(), e.to_string()))
}
