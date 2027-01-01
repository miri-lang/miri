// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Reference-counting code emission: drop/decref/clone thunk generation and
//! per-type field-walking drop logic. Runtime FFI call wrappers live in
//! `translator.rs`; this module dispatches into them.

use crate::abi::layout as abi;
use crate::ast::type_arguments::{type_arguments, TypeArguments};
use crate::ast::types::{Type, TypeKind};
use crate::codegen::cranelift::collection_header::{
    closure_payload_offset, count_offset, emit_count_is_immortal, header_offset, immortal_count,
};
use crate::codegen::cranelift::statics::StaticData;
use crate::codegen::cranelift::structural_elements::StructuralElement;
use crate::codegen::cranelift::translator::{
    empty_module_ctx, CallSite, ElementShape, FunctionTranslator, LayoutCtx, ModuleCtx,
};
use crate::codegen::cranelift::value_abi::{miri_signature, Passing, Returning};
use crate::codegen::cranelift::value_locals::uncompiled_counted_member;
use crate::error::CodegenError;
use crate::mir::option_layout::resolve_alias;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::type_facts::payload_layout;
use crate::mir::type_facts::TypeDefinition;
use crate::mir::type_facts::TypeFacts;
use crate::runtime_fns::rt;

use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Signature, Value};
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectModule;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) use crate::mir::type_facts::Release;
use crate::mir::type_facts::{
    release_plan, slot_release, CaptureHeld, ClosureEnv, CountedSlot, DropPlan, DropThunk,
    DropThunkRefusal, DroppedMembers, EnvLayout, ReleasePlan, SlotRelease, UnresolvedArgument,
};

/// How deep a release nests native frames before the rest is queued on the
/// runtime's worklist. Large enough that an ordinary object's members all
/// release in source order; small enough to fit any stack that has room to run
/// the release at all, whatever its frames cost.
const RELEASE_DEPTH_LIMIT: i64 = 256;

/// What a drop thunk releases the members of: a declared type at its
/// arguments, whose members sit where its field layout places them, or a
/// closure's environment, whose captures sit where its layout places them.
#[derive(Clone, Copy)]
enum DropSubject<'a> {
    Named {
        type_name: &'a str,
        type_args: Option<&'a [Type]>,
    },
    Environment(&'a EnvLayout),
}

/// The instance a drop thunk releases: what it is and its payload.
#[derive(Clone, Copy)]
struct PlannedDropTarget<'a> {
    subject: DropSubject<'a>,
    ptr: Value,
}

/// One drop thunk to emit: its symbol, its plan, what it releases, and the
/// type parameters its members are read at.
struct DropThunkSpec<'a> {
    thunk: Symbol,
    plan: &'a DropPlan,
    subject: DropSubject<'a>,
    open_params: &'a HashSet<String>,
    bound_params: &'a HashSet<String>,
}

/// The enum value one variant's drop guard releases fields out of.
#[derive(Clone, Copy)]
struct EnumDropSite<'a> {
    /// The discriminant, read once for every variant's guard.
    disc: Value,
    /// Where each field of the value sits, from [`payload_layout::enum_payload_layout`].
    layout: &'a payload_layout::EnumLayout,
    /// Address of the discriminant slot.
    payload_ptr: Value,
}

impl<'a> FunctionTranslator<'a> {
    /// The `clone` body a clone of a `type_name` element at `inst_args` calls:
    /// the one compiled for that instantiation, or the shared one.
    fn clone_method_symbol(
        type_name: &str,
        inst_args: Option<&[Type]>,
        facts: &TypeFacts,
    ) -> Symbol {
        facts.element_method_symbol(type_name, crate::ast::types::CLONE_METHOD_NAME, inst_args)
    }

    /// Emits a loop that DecRefs each managed value in a map's hash table.
    ///
    /// Iterates over all `capacity` slots, checks the state byte for the
    /// occupied bit, and DecRefs the value pointer in each occupied slot.
    ///
    /// MiriMap states array: 1 byte per slot — 0 empty, 2 tombstone, and an
    /// occupied slot with its high bit (0x80) set over seven bits of its key's
    /// hash.
    /// Values are stored as pointer-sized entries (managed types are always pointers).
    fn emit_map_managed_values_drop_loop(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        states: Value,
        values: Value,
        capacity: Value,
        val_kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        let ptr_size = ptr_type.bytes() as i64;

        let loop_header = builder.create_block();
        builder.append_block_param(loop_header, ptr_type);
        let check_block = builder.create_block();
        let decref_block = builder.create_block();
        let increment_block = builder.create_block();
        let after_loop = builder.create_block();

        // Enter loop with index 0
        let zero = builder.ins().iconst(ptr_type, 0);
        let zero_arg = cranelift_codegen::ir::BlockArg::Value(zero);
        builder.ins().jump(loop_header, &[zero_arg]);

        // Loop header: check i < capacity
        builder.switch_to_block(loop_header);
        let i = builder.block_params(loop_header)[0];
        let in_range = builder.ins().icmp(
            cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan,
            i,
            capacity,
        );
        builder
            .ins()
            .brif(in_range, check_block, &[], after_loop, &[]);

        // Check the occupied bit of state[i]
        builder.switch_to_block(check_block);
        builder.seal_block(check_block);
        let state_addr = builder.ins().iadd(states, i);
        let state_i8 = builder
            .ins()
            .load(cl_types::I8, MemFlagsData::new(), state_addr, 0);
        let state = builder.ins().uextend(ptr_type, state_i8);
        let occupied_bit = builder.ins().band_imm_u(state, 0x80);
        let is_occupied = builder.ins().icmp_imm_s(
            cranelift_codegen::ir::condcodes::IntCC::NotEqual,
            occupied_bit,
            0,
        );
        builder
            .ins()
            .brif(is_occupied, decref_block, &[], increment_block, &[]);

        // DecRef the value in this slot
        builder.switch_to_block(decref_block);
        builder.seal_block(decref_block);
        let byte_offset = builder.ins().imul_imm_s(i, ptr_size);
        let val_addr = builder.ins().iadd(values, byte_offset);
        Self::emit_slot_release(builder, ctx, (val_addr, 0), val_kind, layout_ctx)?;
        builder.ins().jump(increment_block, &[]);

        // Increment i and loop back
        builder.switch_to_block(increment_block);
        builder.seal_block(increment_block);
        let next_i = builder.ins().iadd_imm_s(i, 1);
        let next_i_arg = cranelift_codegen::ir::BlockArg::Value(next_i);
        builder.ins().jump(loop_header, &[next_i_arg]);

        builder.seal_block(loop_header);
        builder.seal_block(after_loop);
        builder.switch_to_block(after_loop);
        Ok(())
    }

    /// Emits a loop that DecRefs each managed element in a contiguous pointer array.
    ///
    /// Used when freeing a List or Array whose inner type is managed, so that the
    /// RC of each stored element is properly decremented before the container is freed.
    ///
    /// `data` — pointer to the element buffer (pointer-sized elements assumed).
    /// `len`  — number of elements.
    fn emit_managed_elements_drop_loop(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        data: Value,
        len: Value,
        inner_kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        let ptr_size = ptr_type.bytes() as i64;

        let loop_header = builder.create_block();
        builder.append_block_param(loop_header, ptr_type);
        let loop_body = builder.create_block();
        let after_loop = builder.create_block();

        // Jump into the loop with initial index = 0
        let zero = builder.ins().iconst(ptr_type, 0);
        let zero_arg = cranelift_codegen::ir::BlockArg::Value(zero);
        builder.ins().jump(loop_header, &[zero_arg]);

        builder.switch_to_block(loop_header);
        let i = builder.block_params(loop_header)[0];
        let in_range = builder.ins().icmp(
            cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan,
            i,
            len,
        );
        builder
            .ins()
            .brif(in_range, loop_body, &[], after_loop, &[]);

        // loop_body: load element, DecRef it, increment index
        builder.switch_to_block(loop_body);
        builder.seal_block(loop_body); // only predecessor: loop_header

        let byte_offset = builder.ins().imul_imm_s(i, ptr_size);
        let elem_addr = builder.ins().iadd(data, byte_offset);
        Self::emit_slot_release(builder, ctx, (elem_addr, 0), inner_kind, layout_ctx)?;

        let next_i = builder.ins().iadd_imm_s(i, 1);
        let next_i_arg = cranelift_codegen::ir::BlockArg::Value(next_i);
        builder.ins().jump(loop_header, &[next_i_arg]);

        // Seal loop_header now that both predecessors are defined
        builder.seal_block(loop_header);

        builder.seal_block(after_loop); // only predecessor: loop_header
        builder.switch_to_block(after_loop);
        Ok(())
    }

    /// Emits the type-appropriate cleanup when an object's RC reaches zero.
    ///
    /// All heap types share the same `[RC][payload]` layout, so the RC
    /// increment/decrement logic is uniform. The only type-specific part is
    /// *what* to free when RC hits zero:
    /// - Arrays/Lists call their runtime `_free` functions (which handle internal buffers).
    /// - Structs/enums with managed fields: DecRef each managed field, then free the block.
    /// - All other types just need the `[RC][payload]` block freed.
    ///
    /// `ptr` points to the payload (past the RC header).
    /// `header_ptr` points to the RC header (`ptr - ptr_size`).
    pub(crate) fn emit_type_drop(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &TypeKind,
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let plan = release_plan(kind, layout_ctx.layout_scope())
            .map_err(|UnresolvedArgument(message)| CodegenError::Internal(message))?;
        // The plan reads an alias as the type it stands for; a tuple's slots
        // and an optional's layout are found the same way.
        let resolved = resolve_alias(kind, layout_ctx.facts.definitions());
        let kind = resolved.as_ref().map_or(kind, |target| &target.kind);
        match plan {
            ReleasePlan::Map { counted_value } => {
                Self::emit_drop_map(builder, ctx, counted_value.as_ref(), ptr, layout_ctx)
            }
            ReleasePlan::Set => Self::call_rt_set_free(builder, ctx, ptr),
            ReleasePlan::List { counted_element } => Self::emit_drop_list_or_array(
                builder,
                ctx,
                counted_element.as_ref(),
                ptr,
                layout_ctx,
                true,
            ),
            ReleasePlan::Array { counted_element } => Self::emit_drop_list_or_array(
                builder,
                ctx,
                counted_element.as_ref(),
                ptr,
                layout_ctx,
                false,
            ),
            ReleasePlan::Tuple { counted } => {
                Self::emit_drop_tuple(builder, ctx, kind, &counted, ptr, header_ptr, layout_ctx)
            }
            ReleasePlan::Optional {
                payload,
                payload_counted,
            } => {
                // An optional held as its payload's own pointer has no box: the
                // allocation reaching zero is the payload's, released as one.
                if Self::nullable_pointer_layout(kind, layout_ctx)? {
                    return Self::emit_type_drop(
                        builder,
                        ctx,
                        &payload.kind,
                        ptr,
                        header_ptr,
                        layout_ctx,
                    );
                }
                let counted_payload = payload_counted.then_some(&payload);
                Self::emit_drop_option(builder, ctx, counted_payload, ptr, header_ptr, layout_ctx)
            }
            // miri_rt_string_free takes the payload pointer (not header) — it
            // calls free_with_rc internally.
            ReleasePlan::String => Self::call_rt_string_free(builder, ctx, ptr),
            ReleasePlan::Named { name, args } => Self::emit_drop_custom(
                builder,
                ctx,
                &name,
                args.as_deref(),
                ptr,
                header_ptr,
                layout_ctx,
            ),
            ReleasePlan::Closure => {
                Self::emit_drop_closure(builder, ctx, ptr, header_ptr, layout_ctx)
            }
            ReleasePlan::Inline { .. } => Err(uncompiled_counted_member()),
            ReleasePlan::Block => Self::call_rt_block_free(builder, ctx, header_ptr),
        }
    }

    /// DecRef managed values stored in a `MiriMap`, then free the map struct.
    /// Map layout: `[states][keys][values][len][capacity]...` (ptr-sized fields).
    fn emit_drop_map(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        counted_value: Option<&Type>,
        ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        if let Some(val_ty) = counted_value {
            let ptr_type = layout_ctx.ptr_type;
            let ptr_size = ptr_type.bytes() as i32;
            let states = builder.ins().load(ptr_type, MemFlagsData::new(), ptr, 0);
            let values = builder
                .ins()
                .load(ptr_type, MemFlagsData::new(), ptr, 2 * ptr_size);
            let capacity = builder
                .ins()
                .load(ptr_type, MemFlagsData::new(), ptr, 4 * ptr_size);
            Self::emit_map_managed_values_drop_loop(
                builder,
                ctx,
                states,
                values,
                capacity,
                &val_ty.kind,
                layout_ctx,
            )?;
        }
        Self::call_rt_map_free(builder, ctx, ptr)
    }

    /// DecRef managed elements before freeing a `MiriList` or `MiriArray`.
    ///
    /// Both layouts begin `[data: ptr][len/elem_count: ptr]...`. For Array, also
    /// zeros `elem_drop_fn` (slot 3 * ptr_size) so the runtime's free path does
    /// not run the per-element decref a second time.
    fn emit_drop_list_or_array(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        counted_element: Option<&Type>,
        ptr: Value,
        layout_ctx: LayoutCtx,
        is_list: bool,
    ) -> Result<(), CodegenError> {
        if let Some(inner_ty) = counted_element {
            let ptr_type = layout_ctx.ptr_type;
            let ptr_size = ptr_type.bytes() as i32;
            let data = builder.ins().load(ptr_type, MemFlagsData::new(), ptr, 0);
            let len = builder
                .ins()
                .load(ptr_type, MemFlagsData::new(), ptr, ptr_size);
            Self::emit_managed_elements_drop_loop(
                builder,
                ctx,
                data,
                len,
                &inner_ty.kind,
                layout_ctx,
            )?;
            if !is_list {
                // Array: zero elem_drop_fn (slot 3) so the runtime's free
                // path does not call decref a second time on already-
                // dropped elements.
                let zero = builder.ins().iconst(ptr_type, 0);
                builder
                    .ins()
                    .store(MemFlagsData::new(), zero, ptr, 3 * ptr_size);
            }
        }
        if is_list {
            Self::call_rt_list_free(builder, ctx, ptr)
        } else {
            Self::call_rt_array_free(builder, ctx, ptr)
        }
    }

    /// Release each counted slot of a tuple, then `free()` the RC block.
    /// Layout: `[elem_count: ptr][field0][field1]...` (payload_ptr = `ptr`).
    fn emit_drop_tuple(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        tuple_kind: &TypeKind,
        counted: &[CountedSlot],
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        for slot in counted {
            let (offset, _) = payload_layout::field_layout(
                tuple_kind,
                slot.index,
                layout_ctx.layout_scope(),
                ptr_type.bytes(),
            )
            .map_err(CodegenError::Internal)?;
            Self::emit_slot_release(builder, ctx, (ptr, offset), &slot.ty.kind, layout_ctx)?;
        }
        Self::call_rt_block_free(builder, ctx, header_ptr)
    }

    /// DecRef a boxed Option's inner value (when managed), then free the box.
    /// An optional held as its payload's pointer never reaches here: it has no
    /// box to free.
    fn emit_drop_option(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        counted_payload: Option<&Type>,
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        if let Some(inner) = counted_payload {
            Self::emit_slot_release(builder, ctx, (ptr, 0), &inner.kind, layout_ctx)?;
        }
        Self::call_rt_block_free(builder, ctx, header_ptr)
    }

    /// Drop a custom struct/class/enum or trait value.
    ///
    /// A value whose static type another class may stand for — a trait, or a
    /// class something extends — is released as its runtime class, through
    /// the drop slot of the vtable it points at; one pointing at none is of
    /// the static class and takes the static path below.
    fn emit_drop_custom(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        type_args: Option<&TypeArguments>,
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let release = layout_ctx.facts.release(name);
        if release == Release::Exact {
            return Self::emit_drop_custom_static(
                builder, ctx, name, type_args, ptr, header_ptr, layout_ctx,
            );
        }
        Self::emit_release_by_runtime_class(
            builder,
            ctx,
            ptr,
            layout_ctx.ptr_type,
            |builder, ctx| match release {
                Release::Trait => Self::call_rt_block_free(builder, ctx, header_ptr),
                Release::Exact | Release::ByRuntimeClass => Self::emit_drop_custom_static(
                    builder, ctx, name, type_args, ptr, header_ptr, layout_ctx,
                ),
            },
        )
    }

    /// Release the instance at `ptr` through the drop slot of the vtable it
    /// points at, or, when its vtable word is null, through `static_release`.
    fn emit_release_by_runtime_class(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ptr: Value,
        ptr_type: cl_types::Type,
        static_release: impl FnOnce(&mut FunctionBuilder, &mut ModuleCtx) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let vtable = Self::load_class_word(builder, ptr, ptr_type);
        let has_vtable_block = builder.create_block();
        let static_block = builder.create_block();
        let done_block = builder.create_block();
        builder
            .ins()
            .brif(vtable, has_vtable_block, &[], static_block, &[]);

        builder.switch_to_block(has_vtable_block);
        builder.seal_block(has_vtable_block);
        let slot_offset = (crate::mir::dispatch::DROP_SLOT * ptr_type.bytes() as usize) as i32;
        let drop_fn = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), vtable, slot_offset);
        let mut signature = Signature::new(builder.func.signature.call_conv);
        signature.params.push(AbiParam::new(ptr_type));
        let signature_ref = builder.import_signature(signature);
        builder.ins().call_indirect(signature_ref, drop_fn, &[ptr]);
        builder.ins().jump(done_block, &[]);

        builder.switch_to_block(static_block);
        builder.seal_block(static_block);
        static_release(builder, ctx)?;
        builder.ins().jump(done_block, &[]);

        builder.switch_to_block(done_block);
        builder.seal_block(done_block);
        Ok(())
    }

    /// Drop a custom struct/class/enum known to be of exactly `name`.
    ///
    /// A concrete instantiation is released through its own drop thunk
    /// (`miri.Box$String.$drop`), and any other value through its type's
    /// shared thunk when that thunk's plan does anything beyond freeing the
    /// block. Otherwise the block is freed in place, after releasing what the
    /// plan for this value's own arguments names — the counted payloads of a
    /// generic enum held in a shared generic body.
    fn emit_drop_custom_static(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        type_args: Option<&TypeArguments>,
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let facts = layout_ctx.facts;
        let per_instantiation = Self::drop_thunk(name, type_args, layout_ctx)?.per_instantiation();
        let needs_thunk = per_instantiation.is_some()
            || facts
                .drop_plan(name, None)
                .is_some_and(DropPlan::releases_anything);
        if needs_thunk {
            let thunk =
                Symbol::type_thunk(ThunkKind::Drop, name, per_instantiation.iter().flatten());
            return Self::call_drop_thunk(builder, ctx, &thunk, ptr, layout_ctx.ptr_type);
        }
        if let Some(args) = type_args.and_then(crate::mir::instantiation::type_arguments) {
            let members = facts.dropped_members_in(name, Some(&args), layout_ctx.open_params);
            Self::emit_planned_members(builder, ctx, name, Some(&args), &members, ptr, layout_ctx)?;
        }
        Self::call_rt_block_free(builder, ctx, header_ptr)
    }

    /// Which drop thunk releases a `name` value carrying `type_args` in the
    /// code being translated, as [`TypeFacts::drop_thunk`] decides it.
    fn drop_thunk(
        name: &str,
        type_args: Option<&TypeArguments>,
        layout_ctx: LayoutCtx,
    ) -> Result<DropThunk, CodegenError> {
        (layout_ctx.facts)
            .drop_thunk(
                name,
                type_args,
                layout_ctx.open_params,
                layout_ctx.bound_params,
            )
            .map_err(|DropThunkRefusal(message)| CodegenError::Internal(message))
    }

    /// Drop a closure whose count reached zero: call the drop thunk its
    /// header's drop word names, which releases its captures and frees it,
    /// or, when that word is null, free it in place. The thunk bounds its own
    /// release when its plan may recurse.
    fn emit_drop_closure(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ptr: Value,
        header_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        let drop_word = header_offset(abi::CLOSURE_DROP, ptr_type.bytes() as i32);
        let drop_fn = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), ptr, drop_word);
        let thunk_block = builder.create_block();
        let free_block = builder.create_block();
        let done_block = builder.create_block();
        builder
            .ins()
            .brif(drop_fn, thunk_block, &[], free_block, &[]);

        builder.switch_to_block(thunk_block);
        builder.seal_block(thunk_block);
        let mut signature = Signature::new(builder.func.signature.call_conv);
        signature.params.push(AbiParam::new(ptr_type));
        let signature_ref = builder.import_signature(signature);
        builder.ins().call_indirect(signature_ref, drop_fn, &[ptr]);
        builder.ins().jump(done_block, &[]);

        builder.switch_to_block(free_block);
        builder.seal_block(free_block);
        Self::call_rt_block_free(builder, ctx, header_ptr)?;
        builder.ins().jump(done_block, &[]);

        builder.switch_to_block(done_block);
        builder.seal_block(done_block);
        Ok(())
    }

    /// Release the counted members a drop plan names, out of the `name`
    /// value at `payload_ptr` carrying `inst_args`.
    ///
    /// Offsets come from the layout of the instance at its own arguments, so
    /// an inherited field lands at its slot and a field after one a wide
    /// argument binds is found where construction wrote it.
    pub(crate) fn emit_planned_members(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        inst_args: Option<&[Type]>,
        members: &DroppedMembers,
        payload_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        let arg_exprs = inst_args.map(|args| type_arguments(args.iter().cloned()));
        match members {
            DroppedMembers::Fields(fields) => {
                let custom_kind = TypeKind::Custom(name.to_string(), arg_exprs);
                for slot in fields {
                    let (offset, _) = payload_layout::field_layout(
                        &custom_kind,
                        slot.index,
                        layout_ctx.layout_scope(),
                        ptr_type.bytes(),
                    )
                    .map_err(CodegenError::Internal)?;
                    let at = (payload_ptr, offset);
                    Self::emit_slot_release(builder, ctx, at, &slot.ty.kind, layout_ctx)?;
                }
                Ok(())
            }
            DroppedMembers::Variants(variants) => {
                let Some(TypeDefinition::Enum(enum_def)) = layout_ctx.facts.definitions().get(name)
                else {
                    return Err(CodegenError::Internal(format!(
                        "the drop plan of `{name}` releases enum payloads, but `{name}` is no enum"
                    )));
                };
                let disc = builder
                    .ins()
                    .load(ptr_type, MemFlagsData::new(), payload_ptr, 0);
                let enum_layout = payload_layout::enum_payload_layout(
                    enum_def,
                    arg_exprs.as_deref(),
                    layout_ctx.layout_scope(),
                    ptr_type.bytes(),
                );
                for (variant_idx, slots) in variants {
                    let site = EnumDropSite {
                        disc,
                        layout: &enum_layout,
                        payload_ptr,
                    };
                    Self::emit_enum_variant_drop_guard(
                        builder,
                        ctx,
                        site,
                        *variant_idx,
                        slots,
                        layout_ctx,
                    )?;
                }
                Ok(())
            }
        }
    }

    /// Emit `if disc == variant_idx { decref each managed field }`. Caller
    /// continues in the merge block after this returns.
    fn emit_enum_variant_drop_guard(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        site: EnumDropSite<'_>,
        variant_idx: usize,
        slots: &[CountedSlot],
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let EnumDropSite {
            disc,
            layout: enum_layout,
            payload_ptr,
        } = site;
        let ptr_type = layout_ctx.ptr_type;
        let variant_val = builder.ins().iconst(ptr_type, variant_idx as i64);
        let is_this_variant = builder.ins().icmp(
            cranelift_codegen::ir::condcodes::IntCC::Equal,
            disc,
            variant_val,
        );

        let drop_block = builder.create_block();
        let merge_block = builder.create_block();
        builder
            .ins()
            .brif(is_this_variant, drop_block, &[], merge_block, &[]);

        builder.switch_to_block(drop_block);
        for slot in slots {
            let field_idx = slot.index;
            // Payload field `k` is enum field `k + 1`: the discriminant
            // occupies the first column.
            let field_offset = enum_layout
                .columns
                .get(field_idx + 1)
                .ok_or_else(|| {
                    CodegenError::Internal(format!(
                        "variant {variant_idx} releases payload field {field_idx}, past the \
                         enum's last column"
                    ))
                })?
                .offset;
            let at = (payload_ptr, field_offset);
            Self::emit_slot_release(builder, ctx, at, &slot.ty.kind, layout_ctx)?;
        }
        builder.ins().jump(merge_block, &[]);
        builder.seal_block(drop_block);
        builder.switch_to_block(merge_block);
        builder.seal_block(merge_block);
        Ok(())
    }

    /// Decrements the RC of the existing element at `elem_addr` when the element
    /// type is a managed heap object (String, List, Array, Set, Map, user-defined
    /// class, Tuple, or Option).
    ///
    /// Called by `translate_collection_index_write` before the new value is stored
    /// so that overwriting an existing slot does not leak the old value.
    ///
    /// Routing: a string, a built-in collection and a class are released
    /// through the function the element plan names for an element of their
    /// type, the one their container's release callback holds; Tuple, Option
    /// and function values (the only `ElementShape::Other` variants that MIR
    /// releases, [`slot_release`]) inline through `emit_decref_value`, which
    /// dispatches to `emit_type_drop` and recursively releases nested managed
    /// fields. Primitive `Other` shapes are the explicit no-op branch.
    pub(crate) fn emit_managed_elem_decref(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        elem_addr: Value,
        elem_type_kind: &TypeKind,
        ptr_type: cl_types::Type,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let is_named_release = match Self::classify_element_shape(elem_type_kind) {
            ElementShape::String | ElementShape::Builtin(_) | ElementShape::UserClass(_) => true,
            ElementShape::Other => false,
        };
        if is_named_release {
            let Some(release) = Self::element_release(elem_type_kind, layout_ctx)? else {
                return Ok(());
            };
            Self::call_callback(builder, ctx, &release, &[elem_addr], ptr_type)?;
            return Ok(());
        }
        // `Other` shapes the classifier counts (a boxed tuple or optional, a
        // function value) are heap-allocated with an RC header. Route through the inline
        // decref-and-drop emitter so nested managed payloads are released.
        match slot_release(elem_type_kind, layout_ctx.layout_scope()) {
            SlotRelease::Word | SlotRelease::Members => {
                Self::emit_slot_release(builder, ctx, (elem_addr, 0), elem_type_kind, layout_ctx)
            }
            SlotRelease::Nothing => Ok(()),
        }
    }

    /// Address of the runtime data word `name`.
    fn runtime_word_addr(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &'static str,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let data_id = ctx
            .module
            .declare_data(name, Linkage::Import, true, false)
            .map_err(|e| CodegenError::declare_function(name.to_string(), e.to_string()))?;
        let global = ctx.module.declare_data_in_func(data_id, builder.func);
        Ok(builder.ins().symbol_value(ptr_type, global))
    }

    /// Run `release` with the release depth raised, or, past
    /// [`RELEASE_DEPTH_LIMIT`], queue `ptr` for the runtime's worklist under
    /// the function `deferred` names and skip `release`.
    ///
    /// This is what bounds the stack a release takes. The outermost release
    /// drains the worklist once it is done, so everything queued is dropped
    /// before it returns.
    fn emit_bounded_release(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ptr: Value,
        ptr_type: cl_types::Type,
        deferred: impl FnOnce(&mut FunctionBuilder, &mut ModuleCtx) -> Result<Value, CodegenError>,
        release: impl FnOnce(&mut FunctionBuilder, &mut ModuleCtx) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let depth_addr = Self::runtime_word_addr(builder, ctx, rt::RELEASE_DEPTH, ptr_type)?;
        let depth = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), depth_addr, 0);
        let too_deep = builder.ins().icmp_imm_s(
            cranelift_codegen::ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
            depth,
            RELEASE_DEPTH_LIMIT,
        );
        let defer_block = builder.create_block();
        let release_block = builder.create_block();
        let done_block = builder.create_block();
        builder
            .ins()
            .brif(too_deep, defer_block, &[], release_block, &[]);

        builder.switch_to_block(defer_block);
        builder.seal_block(defer_block);
        let deferred_fn = deferred(builder, ctx)?;
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: rt::RELEASE_DEFER,
                param_types: &[ptr_type, ptr_type],
                return_types: &[],
                args: &[ptr, deferred_fn],
            },
        )?;
        builder.ins().jump(done_block, &[]);

        builder.switch_to_block(release_block);
        builder.seal_block(release_block);
        let nested = builder.ins().iadd_imm_s(depth, 1);
        builder
            .ins()
            .store(MemFlagsData::new(), nested, depth_addr, 0);
        release(builder, ctx)?;
        builder
            .ins()
            .store(MemFlagsData::new(), depth, depth_addr, 0);
        Self::emit_drain_when_outermost(builder, ctx, depth, ptr_type, done_block)?;

        builder.switch_to_block(done_block);
        builder.seal_block(done_block);
        Ok(())
    }

    /// Terminate the current block: on to `done_block`, by way of the
    /// runtime's worklist when this was the outermost release (`depth` zero)
    /// and something waits there.
    fn emit_drain_when_outermost(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        depth: Value,
        ptr_type: cl_types::Type,
        done_block: cranelift_codegen::ir::Block,
    ) -> Result<(), CodegenError> {
        let check_block = builder.create_block();
        builder.ins().brif(depth, done_block, &[], check_block, &[]);

        builder.switch_to_block(check_block);
        builder.seal_block(check_block);
        let pending_addr = Self::runtime_word_addr(builder, ctx, rt::RELEASE_PENDING, ptr_type)?;
        let pending = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), pending_addr, 0);
        let drain_block = builder.create_block();
        builder
            .ins()
            .brif(pending, drain_block, &[], done_block, &[]);

        builder.switch_to_block(drain_block);
        builder.seal_block(drain_block);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: rt::RELEASE_DRAIN,
                param_types: &[],
                return_types: &[],
                args: &[],
            },
        )?;
        builder.ins().jump(done_block, &[]);
        Ok(())
    }

    /// Emits a call to the type-specific drop thunk `thunk(ptr)`.
    ///
    /// This is the sole call site for dropping a Custom type once RC reaches zero.
    /// The thunk function is declared as `Import` here and must be defined elsewhere
    /// (via `generate_drop_function`) before the final link.
    fn call_drop_thunk(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        thunk: &Symbol,
        ptr: Value,
        ptr_type: cranelift_codegen::ir::Type,
    ) -> Result<(), CodegenError> {
        let thunk_name = thunk.link_name();
        let mut sig = Signature::new(builder.func.signature.call_conv);
        sig.params.push(AbiParam::new(ptr_type));
        let func_id = ctx
            .module
            .declare_function(&thunk_name, Linkage::Import, &sig)
            .map_err(|e| CodegenError::declare_function(thunk_name.clone(), e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        builder.ins().call(local_func, &[ptr]);
        Ok(())
    }

    /// Release what the counted slot `offset` bytes from `base` holds of a
    /// value of `kind`. Every release plan names only counted slots, so one
    /// whose bytes hold no reference never reaches here.
    fn emit_slot_release(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        (base, offset): (Value, i32),
        kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        match slot_release(kind, layout_ctx.layout_scope()) {
            SlotRelease::Word | SlotRelease::Nothing => {
                let word =
                    builder
                        .ins()
                        .load(layout_ctx.ptr_type, MemFlagsData::new(), base, offset);
                Self::emit_decref_value(builder, ctx, kind, word, layout_ctx)
            }
            SlotRelease::Members => Err(uncompiled_counted_member()),
        }
    }

    /// Emits an inline DecRef sequence for a managed value.
    ///
    /// Checks the RC header, decrements it, and if zero calls emit_type_drop
    /// recursively. This is the same logic as `StatementKind::DecRef` but for
    /// an arbitrary `Value` (not tied to a MIR local).
    pub(crate) fn emit_decref_value(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &TypeKind,
        ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;

        // Guard: skip if pointer is null
        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder
            .ins()
            .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, ptr, null);
        let rc_block = builder.create_block();
        let merge_block = builder.create_block();
        builder.ins().brif(is_null, merge_block, &[], rc_block, &[]);

        builder.switch_to_block(rc_block);
        Self::emit_release_check(builder, ctx, ptr)?;

        let header_ptr = builder.ins().iadd_imm_s(ptr, count_offset(ptr_type));
        let rc = builder.ins().load(
            ptr_type,
            cranelift_codegen::ir::MemFlagsData::new(),
            header_ptr,
            0,
        );

        let is_immortal = emit_count_is_immortal(builder, rc);
        let dec_block = builder.create_block();
        builder
            .ins()
            .brif(is_immortal, merge_block, &[], dec_block, &[]);

        builder.switch_to_block(dec_block);
        let new_rc = builder.ins().iadd_imm_s(rc, -1);
        builder.ins().store(
            cranelift_codegen::ir::MemFlagsData::new(),
            new_rc,
            header_ptr,
            0,
        );

        let zero = builder.ins().iconst(ptr_type, 0);
        let is_zero =
            builder
                .ins()
                .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, new_rc, zero);

        let free_block = builder.create_block();
        builder
            .ins()
            .brif(is_zero, free_block, &[], merge_block, &[]);

        builder.switch_to_block(free_block);
        Self::emit_rc_stats_hook(builder, ctx, rt::RC_STATS_FREE)?;
        Self::emit_type_drop(builder, ctx, kind, ptr, header_ptr, layout_ctx)?;
        builder.ins().jump(merge_block, &[]);

        builder.seal_block(rc_block);
        builder.seal_block(dec_block);
        builder.seal_block(free_block);
        builder.switch_to_block(merge_block);
        builder.seal_block(merge_block);

        Ok(())
    }

    /// Generates the `miri.{type_name}.$drop(ptr)` function in the given module.
    ///
    /// The generated function implements the three-step destructor pipeline:
    /// 1. User-defined drop hook — invoked when the type defines `fn drop(self)`.
    /// 2. Recursively DecRef all managed fields.
    /// 3. Free the RC allocation via `libc::free`.
    ///
    /// This function is called once per managed concrete type during codegen,
    /// before any user functions are compiled, so the thunk symbols are available
    /// when user code later references them via Import declarations.
    /// `type_args = None` generates the bare `miri.TypeName.$drop`; `Some(args)`
    /// generates a per-instantiation thunk (`miri.Box$String.$drop`) whose body
    /// resolves each bare-generic field against `args`. This function emits only
    /// the bare thunk's matching `miri.TypeName.$decref` wrapper; the caller emits
    /// the per-instantiation `miri.Box$String.$decref` wrapper separately (via
    /// `generate_decref_function`) so a `List<Box<String>>` element's runtime
    /// decref helper routes through the per-instantiation drop.
    pub(crate) fn generate_drop_function(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        type_name: &str,
        type_args: Option<&[Type]>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let thunk = Symbol::type_thunk(ThunkKind::Drop, type_name, type_args.unwrap_or_default());
        let plan = facts.drop_plan(type_name, type_args).ok_or_else(|| {
            CodegenError::Internal(format!(
                "a drop thunk is emitted for {}, which has no drop plan",
                thunk.written()
            ))
        })?;
        let open_params = facts.thunk_open_parameters(type_name, type_args);
        let no_bound_params = HashSet::new();
        let spec = DropThunkSpec {
            thunk,
            plan,
            subject: DropSubject::Named {
                type_name,
                type_args,
            },
            open_params: &open_params,
            bound_params: &no_bound_params,
        };
        Self::define_drop_thunk(module, ctx, isa, &spec, facts)?;

        if type_args.is_some() {
            // The per-instantiation `miri.Box$String.$decref` wrapper is emitted by
            // the caller after this thunk is defined, keyed by the mangled name.
            return Ok(());
        }
        // Generate miri.TypeName.$decref: the RC-decrement wrapper used as
        // elem_drop_fn for collections holding custom-type elements.
        Self::generate_decref_function(module, ctx, isa, type_name, &[], facts.release(type_name))
    }

    /// Generates the drop thunk of the environment of `closure`, which its
    /// values name in their header's drop word: it releases the counted
    /// captures `env` plans and frees the block.
    pub(crate) fn generate_environment_drop_function(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        closure: &Symbol,
        env: &ClosureEnv,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let spec = DropThunkSpec {
            thunk: Symbol::environment_thunk(ThunkKind::Drop, closure),
            plan: &env.plan,
            subject: DropSubject::Environment(&env.layout),
            open_params: &env.open_params,
            bound_params: &env.bound_params,
        };
        Self::define_drop_thunk(module, ctx, isa, &spec, facts)
    }

    /// Declare and define the drop thunk `spec` describes, exported under its
    /// symbol.
    fn define_drop_thunk(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        spec: &DropThunkSpec<'_>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let func_name = spec.thunk.link_name();
        let mut sig = Signature::new(isa.default_call_conv());
        sig.params.push(AbiParam::new(isa.pointer_type()));
        let func_id = module
            .declare_function(&func_name, Linkage::Export, &sig)
            .map_err(|e| CodegenError::declare_function(func_name.clone(), e.to_string()))?;

        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            cranelift_codegen::ir::UserFuncName::user(0, func_id.as_u32()),
            sig,
        );
        let mut builder_ctx = FunctionBuilderContext::new();
        Self::emit_drop_body(module, ctx, &mut builder_ctx, spec, facts)?;

        crate::codegen::cranelift::define_function(module, func_id, ctx)
            .map_err(|e| CodegenError::define_function(func_name, e.to_string()))?;
        ctx.clear();
        Ok(())
    }

    /// Emit the body of a drop thunk from its plan:
    ///   1. run the `fn drop(self)` hook the plan names,
    ///   2. release every counted member the plan names,
    ///   3. free the RC allocation.
    ///
    /// A plan that may recurse bounds the stack its release takes, deferring
    /// past the depth limit to the thunk itself.
    fn emit_drop_body(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        builder_ctx: &mut FunctionBuilderContext,
        spec: &DropThunkSpec<'_>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let ptr_type = module.isa().pointer_type();
        let call_conv = module.isa().default_call_conv();
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);
        builder.switch_to_block(entry_block);
        builder.seal_block(entry_block);
        let ptr = builder.block_params(entry_block)[0];

        let mut statics = StaticData::default();
        let empty_kernel_registry = HashMap::new();
        let mut module_ctx = empty_module_ctx(module, &mut statics, &empty_kernel_registry);
        let layout_ctx = LayoutCtx {
            facts,
            ptr_type,
            open_params: spec.open_params,
            bound_params: spec.bound_params,
            body: None,
        };

        let target = PlannedDropTarget {
            subject: spec.subject,
            ptr,
        };
        let emit_body = |builder: &mut FunctionBuilder,
                         module_ctx: &mut ModuleCtx|
         -> Result<(), CodegenError> {
            Self::emit_planned_drop(
                builder, module_ctx, spec.plan, target, layout_ctx, call_conv,
            )
        };
        if spec.plan.may_recurse {
            Self::emit_bounded_release(
                &mut builder,
                &mut module_ctx,
                ptr,
                ptr_type,
                |builder, ctx| Self::drop_thunk_addr(builder, ctx, &spec.thunk, ptr_type),
                emit_body,
            )?;
        } else {
            emit_body(&mut builder, &mut module_ctx)?;
        }

        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize(module.isa().frontend_config());
        Ok(())
    }

    /// Emit what `plan` drops of the instance `target` names: its hook, its
    /// counted members, and the free of its block.
    fn emit_planned_drop(
        builder: &mut FunctionBuilder,
        module_ctx: &mut ModuleCtx,
        plan: &DropPlan,
        target: PlannedDropTarget<'_>,
        layout_ctx: LayoutCtx,
        call_conv: cranelift_codegen::isa::CallConv,
    ) -> Result<(), CodegenError> {
        let PlannedDropTarget { subject, ptr } = target;
        let ptr_type = layout_ctx.ptr_type;
        if let Some(hook) = &plan.hook {
            // The instance's count is already zero. The hook borrows `self`,
            // but a body that reads it as a whole value (`match self`) retains
            // and releases it, and that release would drop it again from
            // inside its own hook. Marked immortal, both leave it alone.
            let header_ptr = builder.ins().iadd_imm_s(ptr, count_offset(ptr_type));
            let immortal = builder
                .ins()
                .iconst(ptr_type, immortal_count(ptr_type.bits()) as i64);
            builder
                .ins()
                .store(MemFlagsData::new(), immortal, header_ptr, 0);
            Self::call_user_drop_hook(
                builder,
                module_ctx,
                &hook.link_name(),
                ptr,
                ptr_type,
                call_conv,
            )?;
        }

        match subject {
            DropSubject::Named {
                type_name,
                type_args,
            } => Self::emit_planned_members(
                builder,
                module_ctx,
                type_name,
                type_args,
                &plan.members,
                ptr,
                layout_ctx,
            )?,
            DropSubject::Environment(layout) => {
                Self::emit_environment_members(
                    builder,
                    module_ctx,
                    layout,
                    &plan.members,
                    ptr,
                    layout_ctx,
                )?;
            }
        }

        let header_ptr = builder.ins().iadd_imm_s(ptr, count_offset(ptr_type));
        Self::call_rt_block_free(builder, module_ctx, header_ptr)
    }

    /// Release the counted captures `members` names out of the closure
    /// payload at `payload_ptr`, each from where `layout` places it.
    fn emit_environment_members(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        layout: &EnvLayout,
        members: &DroppedMembers,
        payload_ptr: Value,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let captures = match members {
            DroppedMembers::Fields(captures) => captures,
            DroppedMembers::Variants(_) => {
                return Err(CodegenError::Internal(
                    "a closure's environment is planned to release enum payloads".to_string(),
                ))
            }
        };
        let word = layout_ctx.ptr_type.bytes() as i32;
        for capture in captures {
            let slot = layout.slots.get(capture.index).ok_or_else(|| {
                CodegenError::Internal(format!(
                    "capture {} of a closure is released, but its environment holds no such \
                     capture",
                    capture.index
                ))
            })?;
            if slot.held != CaptureHeld::Word {
                return Err(CodegenError::Internal(format!(
                    "capture {} of a closure is released, but its slot holds {:?}, not a \
                     counted word",
                    capture.index, slot.held
                )));
            }
            let offset = closure_payload_offset(slot.offset, word)?;
            let value = builder.ins().load(
                layout_ctx.ptr_type,
                MemFlagsData::new(),
                payload_ptr,
                offset,
            );
            Self::emit_decref_value(builder, ctx, &capture.ty.kind, value, layout_ctx)?;
        }
        Ok(())
    }

    /// Emit a call to the user-defined drop hook `hook_name(self, allocator)`
    /// declared by `fn drop(self)`. ABI mirrors a method body lowered with its
    /// receiver and no explicit parameters: `(self: ptr, allocator: ptr) -> void`,
    /// with a null allocator placeholder.
    fn call_user_drop_hook(
        builder: &mut FunctionBuilder,
        module_ctx: &mut ModuleCtx,
        hook_name: &str,
        self_ptr: Value,
        ptr_type: cl_types::Type,
        call_conv: cranelift_codegen::isa::CallConv,
    ) -> Result<(), CodegenError> {
        let receiver_and_allocator = [Passing::Word(ptr_type), Passing::Word(ptr_type)];
        let user_sig = miri_signature(
            call_conv,
            ptr_type,
            &receiver_and_allocator,
            Returning::Nothing,
        );
        let user_drop_id = module_ctx
            .module
            .declare_function(hook_name, Linkage::Import, &user_sig)
            .map_err(|e| CodegenError::declare_function(hook_name.to_string(), e.to_string()))?;
        let local_user_drop = module_ctx
            .module
            .declare_func_in_func(user_drop_id, builder.func);
        let zero = builder.ins().iconst(ptr_type, 0);
        builder.ins().call(local_user_drop, &[self_ptr, zero]);
        Ok(())
    }

    /// Generates the decref thunk of `type_name` at `type_args` — empty for the
    /// shared one — in the given module.
    ///
    /// Emits the RC-decrement pattern:
    ///   1. Load the instance's pointer from the slot.
    ///   2. Guard: skip if it is null.
    ///   3. Guard: skip if RC < 0 (immortal).
    ///   4. Decrement RC.
    ///   5. If RC reaches zero, call the drop thunk of the same instantiation.
    ///
    /// Used as `elem_drop_fn` for List/Set/Map holding custom-type elements, so
    /// every operation letting go of an element (clear, remove_at, remove)
    /// releases its instance.
    pub(crate) fn generate_decref_function(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        type_name: &str,
        type_args: &[Type],
        release: Release,
    ) -> Result<(), CodegenError> {
        let ptr_type = isa.pointer_type();
        let call_conv = isa.default_call_conv();

        let decref_name = Symbol::type_thunk(ThunkKind::Decref, type_name, type_args).link_name();
        let drop_thunk = match release {
            Release::Trait => None,
            Release::Exact | Release::ByRuntimeClass => {
                Some(Symbol::type_thunk(ThunkKind::Drop, type_name, type_args))
            }
        };
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(ptr_type));
        let func_id = module
            .declare_function(&decref_name, Linkage::Export, &sig)
            .map_err(|e| CodegenError::declare_function(decref_name.clone(), e.to_string()))?;

        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            cranelift_codegen::ir::UserFuncName::user(0, func_id.as_u32()),
            sig.clone(),
        );

        let mut builder_ctx = FunctionBuilderContext::new();
        Self::emit_decref_body(
            module,
            ctx,
            &mut builder_ctx,
            drop_thunk.as_ref(),
            release,
            ptr_type,
            &sig,
        )?;

        crate::codegen::cranelift::define_function(module, func_id, ctx)
            .map_err(|e| CodegenError::define_function(decref_name, e.to_string()))?;
        ctx.clear();
        Ok(())
    }

    /// Generates the decref thunk of a structural type — a tuple, an option or
    /// a function value, which carries managed payload but has no declaration
    /// whose name could be mangled into a symbol. `encoding` comes from
    /// [`crate::mir::symbol::structural_thunk_encoding`], which encodes the
    /// type's structure so distinct types get distinct thunks.
    ///
    /// The body is the same inline decref-and-drop sequence a direct release
    /// emits, so the structural payload is released exactly as it would be at a
    /// binding's scope exit. Used as a map's `key_drop_fn`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn generate_structural_decref_function(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        element: &StructuralElement,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let ptr_type = isa.pointer_type();
        let decref_name = Symbol::structural_thunk(ThunkKind::Decref, &element.symbol).link_name();
        let mut sig = Signature::new(isa.default_call_conv());
        sig.params.push(AbiParam::new(ptr_type));
        let func_id = module
            .declare_function(&decref_name, Linkage::Export, &sig)
            .map_err(|e| CodegenError::declare_function(decref_name.clone(), e.to_string()))?;

        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            cranelift_codegen::ir::UserFuncName::user(0, func_id.as_u32()),
            sig,
        );
        let mut builder_ctx = FunctionBuilderContext::new();
        Self::emit_structural_decref_body(module, ctx, &mut builder_ctx, element, facts, ptr_type)?;

        crate::codegen::cranelift::define_function(module, func_id, ctx)
            .map_err(|e| CodegenError::define_function(decref_name, e.to_string()))?;
        ctx.clear();
        Ok(())
    }

    /// Emit the body of a structural decref thunk: release the value the slot
    /// it is handed refers to, which drops and frees it when its count reaches
    /// zero, then return. A null one is released by doing nothing.
    fn emit_structural_decref_body(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        builder_ctx: &mut FunctionBuilderContext,
        element: &StructuralElement,
        facts: &TypeFacts,
        ptr_type: cl_types::Type,
    ) -> Result<(), CodegenError> {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);
        builder.switch_to_block(entry_block);
        builder.seal_block(entry_block);
        let slot = builder.block_params(entry_block)[0];
        let ptr = builder.ins().load(ptr_type, MemFlagsData::new(), slot, 0);

        let mut statics = StaticData::default();
        let empty_kernel_registry = HashMap::new();
        let mut module_ctx = empty_module_ctx(module, &mut statics, &empty_kernel_registry);
        let layout_ctx = LayoutCtx {
            facts,
            ptr_type,
            open_params: &element.open_params,
            bound_params: &element.bound_params,
            body: None,
        };

        Self::emit_decref_value(
            &mut builder,
            &mut module_ctx,
            &element.kind,
            ptr,
            layout_ctx,
        )?;
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize(module.isa().frontend_config());
        Ok(())
    }

    /// Emit the body of a decref thunk: load the pointer the slot holds → null
    /// guard → heap-guard release check → immortal guard → decrement RC → when
    /// RC hits zero call `drop_thunk(ptr)` → return.
    #[allow(clippy::too_many_arguments)]
    fn emit_decref_body(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        builder_ctx: &mut FunctionBuilderContext,
        drop_thunk: Option<&Symbol>,
        release: Release,
        ptr_type: cl_types::Type,
        sig: &Signature,
    ) -> Result<(), CodegenError> {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);

        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);
        builder.switch_to_block(entry_block);
        builder.seal_block(entry_block);
        let slot = builder.block_params(entry_block)[0];
        let ptr = builder.ins().load(ptr_type, MemFlagsData::new(), slot, 0);

        let mut statics = StaticData::default();
        let empty_kernel_registry = HashMap::new();
        let mut module_ctx = empty_module_ctx(module, &mut statics, &empty_kernel_registry);

        // Null guard.
        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder
            .ins()
            .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, ptr, null);
        let rc_block = builder.create_block();
        let merge_block = builder.create_block();
        builder.ins().brif(is_null, merge_block, &[], rc_block, &[]);

        // Report the release to the heap guard, then load RC + check immortal
        // flag (high bit set).
        builder.switch_to_block(rc_block);
        builder.seal_block(rc_block);
        Self::emit_release_check(&mut builder, &mut module_ctx, ptr)?;
        let header_ptr = builder.ins().iadd_imm_s(ptr, count_offset(ptr_type));
        let rc = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), header_ptr, 0);
        let is_immortal = emit_count_is_immortal(&mut builder, rc);
        let dec_block = builder.create_block();
        builder
            .ins()
            .brif(is_immortal, merge_block, &[], dec_block, &[]);

        // Decrement RC; branch to `__drop` thunk when it reaches zero.
        builder.switch_to_block(dec_block);
        builder.seal_block(dec_block);
        let new_rc = builder.ins().iadd_imm_s(rc, -1);
        builder
            .ins()
            .store(MemFlagsData::new(), new_rc, header_ptr, 0);
        let zero = builder.ins().iconst(ptr_type, 0);
        let is_zero =
            builder
                .ins()
                .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, new_rc, zero);
        let free_block = builder.create_block();
        builder
            .ins()
            .brif(is_zero, free_block, &[], merge_block, &[]);

        builder.switch_to_block(free_block);
        builder.seal_block(free_block);
        Self::emit_rc_stats_hook(&mut builder, &mut module_ctx, rt::RC_STATS_FREE)?;
        let static_release =
            |builder: &mut FunctionBuilder, module_ctx: &mut ModuleCtx| match drop_thunk {
                Some(thunk) => Self::call_type_drop(builder, module_ctx.module, thunk, sig, ptr),
                None => Self::call_rt_block_free(builder, module_ctx, header_ptr),
            };
        match release {
            Release::Exact => static_release(&mut builder, &mut module_ctx)?,
            Release::ByRuntimeClass | Release::Trait => Self::emit_release_by_runtime_class(
                &mut builder,
                &mut module_ctx,
                ptr,
                ptr_type,
                static_release,
            )?,
        }
        builder.ins().jump(merge_block, &[]);

        builder.switch_to_block(merge_block);
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize(module.isa().frontend_config());
        Ok(())
    }

    /// Emit the call `drop_thunk(ptr)`, which runs the type's drop hook,
    /// releases its managed fields and frees it. `sig` is the drop thunk's
    /// `(ptr) -> void` signature.
    fn call_type_drop(
        builder: &mut FunctionBuilder,
        module: &mut ObjectModule,
        drop_thunk: &Symbol,
        sig: &Signature,
        ptr: Value,
    ) -> Result<(), CodegenError> {
        let drop_name = drop_thunk.link_name();
        let drop_func_id = module
            .declare_function(&drop_name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(drop_name.clone(), e.to_string()))?;
        let local_drop = module.declare_func_in_func(drop_func_id, builder.func);
        builder.ins().call(local_drop, &[ptr]);
        Ok(())
    }

    /// Generates `miri.{type_name}.$clone(slot)` for each concrete class that
    /// implements the copy trait.
    ///
    /// This function is used as `elem_clone_fn` in Array/List/Set so that
    /// `miri_rt_XXX_clone` produces independent element copies instead of just
    /// IncRef-ing shared pointers.  It delegates to the user's compiled `clone()`
    /// method (`{TypeName}_clone`), which already encodes any deep-copy logic.
    ///
    /// Only generated for a concrete (non-abstract) class implementing the
    /// copy trait, the trait declared `@copy_trait`
    /// ([`TypeFacts::has_clone_thunk`]), and, for a generic class's shared
    /// thunk, only where the shared `clone` is compiled
    /// ([`TypeFacts::has_shared_element_thunk`]).
    pub(crate) fn generate_clone_function(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        type_name: &str,
        inst_args: Option<&[Type]>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        // Abstract classes may have an abstract clone() with no compiled body;
        // a thunk for them would reference an undefined symbol at link time.
        let is_shared_unreached = inst_args.is_none()
            && !facts.has_shared_element_thunk(type_name, crate::ast::types::CLONE_METHOD_NAME);
        if !facts.has_clone_thunk(type_name) || is_shared_unreached {
            return Ok(());
        }
        let clone_method = Self::clone_method_symbol(type_name, inst_args, facts);
        if facts.is_withheld(&clone_method) {
            return Ok(());
        }

        let ptr_type = isa.pointer_type();
        let call_conv = isa.default_call_conv();

        let clone_name =
            Symbol::type_thunk(ThunkKind::Clone, type_name, inst_args.unwrap_or_default())
                .link_name();

        // Signature: (slot: *mut *TypeName)
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(ptr_type));

        let func_id = module
            .declare_function(&clone_name, Linkage::Export, &sig)
            .map_err(|e| CodegenError::declare_function(clone_name.clone(), e.to_string()))?;

        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            cranelift_codegen::ir::UserFuncName::user(0, func_id.as_u32()),
            sig.clone(),
        );

        let mut builder_ctx = FunctionBuilderContext::new();
        Self::emit_clone_body(
            module,
            ctx,
            &mut builder_ctx,
            clone_method.link_name(),
            ptr_type,
            call_conv,
        )?;

        crate::codegen::cranelift::define_function(module, func_id, ctx)
            .map_err(|e| CodegenError::define_function(clone_name, e.to_string()))?;
        ctx.clear();
        Ok(())
    }

    /// Emit the body of `miri.TypeName.$clone(slot)`: load the pointer the slot
    /// holds → null guard → call the `clone()` body `clone_method_name` names,
    /// resolved through the inheritance chain at the instantiation the thunk is
    /// for → store the result in the slot.
    #[allow(clippy::too_many_arguments)]
    fn emit_clone_body(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        builder_ctx: &mut FunctionBuilderContext,
        clone_method_name: String,
        ptr_type: cl_types::Type,
        call_conv: cranelift_codegen::isa::CallConv,
    ) -> Result<(), CodegenError> {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);

        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);
        builder.switch_to_block(entry_block);
        builder.seal_block(entry_block);
        let slot = builder.block_params(entry_block)[0];
        let ptr = builder.ins().load(ptr_type, MemFlagsData::new(), slot, 0);

        // Null guard: a slot holding null keeps it.
        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder
            .ins()
            .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, ptr, null);
        let null_ret_block = builder.create_block();
        let call_block = builder.create_block();
        builder
            .ins()
            .brif(is_null, null_ret_block, &[], call_block, &[]);

        builder.switch_to_block(null_ret_block);
        builder.seal_block(null_ret_block);
        builder.ins().return_(&[]);

        builder.switch_to_block(call_block);
        builder.seal_block(call_block);

        let receiver_and_allocator = [Passing::Word(ptr_type), Passing::Word(ptr_type)];
        let user_clone_sig = miri_signature(
            call_conv,
            ptr_type,
            &receiver_and_allocator,
            Returning::Word(ptr_type),
        );

        let user_clone_id = module
            .declare_function(&clone_method_name, Linkage::Import, &user_clone_sig)
            .map_err(|e| CodegenError::declare_function(clone_method_name, e.to_string()))?;
        let local_fn = module.declare_func_in_func(user_clone_id, builder.func);
        let zero = builder.ins().iconst(ptr_type, 0);
        let inst = builder.ins().call(local_fn, &[ptr, zero]);
        let result = builder.inst_results(inst)[0];
        builder.ins().store(MemFlagsData::new(), result, slot, 0);
        builder.ins().return_(&[]);

        builder.seal_all_blocks();
        builder.finalize(module.isa().frontend_config());
        Ok(())
    }

    /// Resolves the mangled name of the shared `clone()` body for `type_name`.
    ///
    /// The symbol is the one a static call to `clone` on a `type_name`
    /// receiver names, as [`TypeFacts::element_method_symbol`] answers it.
    pub fn resolve_clone_method_name(type_name: &str, facts: &TypeFacts) -> String {
        Self::clone_method_symbol(type_name, None, facts).link_name()
    }
}

mod element_callbacks;

pub(crate) use crate::mir::type_facts::ElementCallbacks;
pub(crate) use element_callbacks::declare_callback;

#[cfg(test)]
mod tests;
