// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What each callback word of a list's or an array's header holds for one
//! element type: the function releasing an element, the one copying it for a
//! copy of the container, the order kind its sort reads an element's bytes
//! by, and the comparator it orders two elements through.
//!
//! This is the one plan of them. Code building a container hands each
//! planned function to a runtime setter; a constant table carries each as a
//! relocation in its header. A copy of either takes the callbacks its source
//! holds, so the two must agree on what a container of one element type
//! carries.

use crate::abi::layout as abi;
use crate::ast::types::{BuiltinCollectionKind, TypeKind};
use crate::codegen::cranelift::translator::{ElementShape, FunctionTranslator, ModuleCtx, TypeCtx};
use crate::error::CodegenError;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::type_facts::{CopiedCollection, ElementCopy, ElementQuestion, TypeFacts};
use crate::runtime_fns::rt;

use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, Value};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

/// How a container calls one of its element callbacks, which fixes the
/// callback's signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallbackRole {
    /// Handed an element; returns nothing.
    Drop,
    /// Handed an element; returns its copy.
    Clone,
    /// Handed two elements; returns their order as a word.
    Compare,
}

/// One function a container's callback word holds: the name it is linked
/// under and how the container calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ElementCallback {
    pub(crate) link_name: String,
    pub(crate) role: CallbackRole,
}

/// How a list or an array orders its elements: the order kind its sort reads
/// an element's bytes by, `None` for the runtime's signed default, and the
/// comparator it calls instead, when the element has one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ElementOrder {
    pub(crate) kind: Option<i64>,
    pub(crate) compare: Option<ElementCallback>,
}

impl ElementOrder {
    /// The order-kind word a header holds: the planned kind, or the signed
    /// default a container starts with.
    pub(crate) fn kind_word(&self) -> u64 {
        self.kind
            .map_or(abi::BY_SIGNED_VALUE as u64, |kind| kind as u64)
    }
}

/// Every callback a list or an array of one element type carries; `None`
/// where the element needs none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ElementCallbacks {
    pub(crate) drop: Option<ElementCallback>,
    pub(crate) clone: Option<ElementCallback>,
    pub(crate) order: ElementOrder,
}

impl ElementCallback {
    fn new(link_name: impl Into<String>, role: CallbackRole) -> Self {
        Self {
            link_name: link_name.into(),
            role,
        }
    }

    /// The signature the container calls this callback with.
    fn signature(&self, ptr_type: cl_types::Type, call_conv: CallConv) -> Signature {
        let (params, returns) = match self.role {
            CallbackRole::Drop => (1, 0),
            CallbackRole::Clone => (1, 1),
            CallbackRole::Compare => (2, 1),
        };
        Signature {
            params: vec![AbiParam::new(ptr_type); params],
            returns: vec![AbiParam::new(ptr_type); returns],
            call_conv,
        }
    }

    /// Declares the callback in `module` as a function linked elsewhere,
    /// called with `call_conv`.
    pub(crate) fn declare(
        &self,
        module: &mut ObjectModule,
        ptr_type: cl_types::Type,
        call_conv: CallConv,
    ) -> Result<FuncId, CodegenError> {
        let signature = self.signature(ptr_type, call_conv);
        module
            .declare_function(&self.link_name, Linkage::Import, &signature)
            .map_err(|e| CodegenError::declare_function(self.link_name.clone(), e.to_string()))
    }
}

impl<'a> FunctionTranslator<'a> {
    /// Every callback a list or an array of `elem_kind` carries. A bare
    /// generic parameter has no concrete type here and so no function to
    /// name: it carries none, and its instantiation carries the real ones.
    pub(crate) fn element_callbacks(
        elem_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<ElementCallbacks, CodegenError> {
        if crate::mir::type_facts::is_unresolved_element(elem_kind, type_ctx.facts.definitions()) {
            return Ok(ElementCallbacks::default());
        }
        Ok(ElementCallbacks {
            drop: Self::element_drop_callback(elem_kind, type_ctx)?,
            clone: Self::element_clone_callback(elem_kind, type_ctx.facts),
            order: Self::element_order(elem_kind, type_ctx),
        })
    }

    /// The function releasing one element of `elem_kind`, or `None` when the
    /// element holds no reference to release.
    ///
    /// A recorded generic-class instantiation (`Box<String>`) routes to its
    /// per-instantiation `miri.Box$String.$decref` wrapper so the concrete
    /// managed field is released. A structural element — a tuple, an
    /// option, a function value — routes to the thunk generated for its
    /// structure, since it has no declaration to name. A string or a
    /// built-in collection routes to the runtime's helper for its shape.
    pub(crate) fn element_drop_callback(
        elem_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<Option<ElementCallback>, CodegenError> {
        // A value held as its bytes holds no reference to release.
        if type_ctx.value_layout(elem_kind).is_some() {
            return Ok(None);
        }
        if let Some(thunk) = Symbol::structural_thunk_of(ThunkKind::Decref, elem_kind) {
            return Ok(Some(ElementCallback::new(
                thunk.link_name(),
                CallbackRole::Drop,
            )));
        }
        let runtime_helper = match Self::classify_element_shape(elem_kind) {
            ElementShape::UserClass(class_name) => {
                return Self::class_drop_callback(class_name, elem_kind, type_ctx).map(Some);
            }
            ElementShape::String => rt::STRING_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::List) => rt::LIST_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Array) => rt::ARRAY_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Set) => rt::SET_DECREF_ELEMENT,
            ElementShape::Builtin(BuiltinCollectionKind::Map) => rt::MAP_DECREF_ELEMENT,
            ElementShape::Other => return Ok(None),
        };
        Ok(Some(ElementCallback::new(
            runtime_helper,
            CallbackRole::Drop,
        )))
    }

    /// The decref thunk releasing an element of the class `class_name`, at
    /// the instantiation `elem_kind` spells.
    fn class_drop_callback(
        class_name: &str,
        elem_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<ElementCallback, CodegenError> {
        // Every caller is expected to have screened the element already. If
        // one has not, refuse here rather than name a release helper for a
        // parameter that has no concrete type yet: that symbol is defined
        // nowhere, so emitting it turns a compile into a link failure
        // reporting a mangled name instead of the program.
        if crate::mir::type_facts::is_unresolved_element(elem_kind, type_ctx.facts.definitions()) {
            return Err(CodegenError::Internal(format!(
                "refusing to register a release helper named for the unresolved generic \
                 parameter '{class_name}': the registration site must skip an element whose \
                 type is not yet concrete, as the others do"
            )));
        }
        let per_instantiation =
            Self::drop_thunk(class_name, Self::custom_type_args(elem_kind), type_ctx)?
                .per_instantiation();
        let thunk = Symbol::type_thunk(
            ThunkKind::Decref,
            class_name,
            per_instantiation.iter().flatten(),
        );
        Ok(ElementCallback::new(thunk.link_name(), CallbackRole::Drop))
    }

    /// The function copying one element of `elem_kind` for a copy of its
    /// container, as [`TypeFacts::element_copy`] plans it: a class's clone
    /// thunk, the runtime's copy of an inner list, set or map, or `None`, so
    /// the copy shares the element.
    ///
    /// A recorded instantiation of a generic class is cloned through the
    /// `clone` compiled for its concrete type, and one whose `clone` lowering
    /// withheld keeps the default path too: nothing that runs copies it.
    pub(crate) fn element_clone_callback(
        elem_kind: &TypeKind,
        facts: &TypeFacts,
    ) -> Option<ElementCallback> {
        let name = match facts.element_copy(elem_kind) {
            ElementCopy::Shared => return None,
            ElementCopy::Collection(collection) => {
                let copy = Self::runtime_collection_copy(collection);
                return Some(ElementCallback::new(copy, CallbackRole::Clone));
            }
            ElementCopy::Class(name) => name,
        };
        let recorded = facts.element_method_instantiation(name, Self::custom_type_args(elem_kind));
        // Invariant: a withheld `clone` is never one a reached copy calls.
        // The type checker pins an element class's `clone` wherever the
        // program builds a collection of it or copies one, so a `clone` whose
        // obligations fail at the instance is refused there, and the copy
        // judgement (`copy_judgement::element_copy`) has already accepted
        // only what the thunk below copies.
        if facts.is_withheld(&Self::clone_method_symbol(name, recorded.as_deref(), facts)) {
            return None;
        }
        let thunk = Symbol::type_thunk(ThunkKind::Clone, name, recorded.iter().flatten());
        Some(ElementCallback::new(thunk.link_name(), CallbackRole::Clone))
    }

    /// The runtime entry point copying a `collection` held as an element,
    /// which copies each of its own elements through the callback it was
    /// built with.
    fn runtime_collection_copy(collection: CopiedCollection) -> &'static str {
        match collection {
            CopiedCollection::List => rt::LIST_CLONE,
            CopiedCollection::Map => rt::MAP_CLONE,
            CopiedCollection::Set => rt::SET_CLONE,
        }
    }

    /// How a list or an array orders its elements of `elem_kind`: a class,
    /// string or ordered tuple through its own `compare`, an unsigned integer
    /// or a float by the value its bytes hold, anything else by the runtime's
    /// signed reading of those bytes (the default).
    ///
    /// An element held as its bytes, such as a tuple, has no word for a
    /// comparator to be handed, so its comparator is handed its slot's
    /// address, as a set's equality callback is.
    pub(crate) fn element_order(elem_kind: &TypeKind, type_ctx: &TypeCtx) -> ElementOrder {
        let compare = (type_ctx.facts)
            .element_method_thunk(ElementQuestion::Compare, elem_kind)
            .map(|thunk| ElementCallback::new(thunk.link_name(), CallbackRole::Compare));
        let held_inline = type_ctx.value_layout(elem_kind).is_some();
        let kind = if compare.is_some() && held_inline {
            Some(Self::by_slot_address(
                Self::element_order_kind(elem_kind).unwrap_or(abi::BY_SIGNED_VALUE as i64),
            ))
        } else {
            Self::element_order_kind(elem_kind)
        };
        ElementOrder { kind, compare }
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
        let func_id = callback.declare(ctx.module, ptr_type, call_conv)?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        Ok(builder.ins().func_addr(ptr_type, local_func))
    }
}
