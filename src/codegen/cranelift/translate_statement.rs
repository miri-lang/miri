// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::abi::layout as abi;
use crate::ast::literal::Literal;
use crate::ast::type_arguments::{argument_type, TypeArguments};
use crate::ast::types::{BuiltinCollectionKind, TypeKind};
use crate::codegen::cranelift::collection_header::{
    count_offset, emit_count_is_immortal, header_offset, load_trusted_header_word,
};
use crate::codegen::cranelift::inline_strings::Append;
use crate::codegen::cranelift::rc::ElementIdentitySetters;
use crate::codegen::cranelift::translator::{
    CallSite, ElementShape, FunctionTranslator, ModuleCtx, RuntimeChecks, TypeCtx,
};
use crate::codegen::cranelift::types::{translate_type, translate_type_kind};
use crate::codegen::cranelift::value_abi::{
    call_arguments, load_lanes, miri_signature, store_lanes, CallResult, HeldResult, Passing,
    Returning,
};
use crate::codegen::cranelift::value_locals::ValueBuild;
use crate::error::CodegenError;
use crate::mir::place_type::PlaceTypes;
use crate::mir::representation::{out_handover, OutHandover, Representation};
use crate::mir::symbol::Symbol;
use crate::mir::terminator::taken_places;
use crate::mir::value_arguments::call_written_roots;
use crate::mir::{
    arg_mode, AggregateKind, ArgMode, BasicBlock, Body, Local, Operand, Place, PlaceElem, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
use crate::runtime_fns::rt;
use cranelift_codegen::ir::{
    condcodes::IntCC, Block, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind,
    TrapCode,
};
use cranelift_frontend::{FunctionBuilder, Variable};
use cranelift_module::{Linkage, Module};
use std::collections::HashMap;

/// A list `miri_rt_list_new_from_managed_array` just built from an array
/// literal, with the element type it holds.
#[derive(Clone, Copy)]
struct ListLiteral<'t> {
    list_ptr: cranelift_codegen::ir::Value,
    elem_ty: &'t crate::ast::types::Type,
}

/// What a call names: its callee when it calls one directly, its arguments
/// with the mode each is passed in, and its destination.
struct CallOperands<'c> {
    callee: Option<&'c Symbol>,
    args: &'c [Operand],
    arg_modes: &'c [ArgMode],
    destination: &'c Place,
}

/// A call's translated arguments, how each is passed, the scalar `out` slots
/// to read back after it with the caller-side local each belongs to, and where
/// its result goes.
struct PreparedCall {
    values: Vec<cranelift_codegen::ir::Value>,
    passings: Vec<Passing>,
    out_slots: Vec<(cranelift_codegen::ir::Value, Local)>,
    result: CallResult,
}

/// The fewest targets a `SwitchInt` dispatches through a jump table or a
/// search tree; fewer are compared one by one, which is as fast.
const SWITCH_TABLE_MIN_TARGETS: usize = 3;

impl PreparedCall {
    fn with_capacity(count: usize) -> Self {
        Self {
            values: Vec::with_capacity(count),
            passings: Vec::with_capacity(count),
            out_slots: Vec::new(),
            result: CallResult::nothing(),
        }
    }

    /// The signature the call is made under, `leading` passed ahead of its
    /// arguments.
    fn signature(
        &self,
        leading: &[Passing],
        call_conv: cranelift_codegen::isa::CallConv,
        ptr_type: cranelift_codegen::ir::Type,
    ) -> Signature {
        let params: Vec<Passing> = leading.iter().chain(&self.passings).copied().collect();
        miri_signature(call_conv, ptr_type, &params, self.result.returning)
    }

    /// The values the call is made with, `leading` ahead of its arguments.
    fn arguments(
        &self,
        leading: &[cranelift_codegen::ir::Value],
    ) -> Vec<cranelift_codegen::ir::Value> {
        let args: Vec<_> = leading.iter().chain(&self.values).copied().collect();
        call_arguments(self.result.return_slot(), &args)
    }
}

/// A `miri_rt_list_push` call compiled inline: the list, the address of the
/// element's bytes, the number of them as passed, and the width the element
/// is loaded and stored at.
struct ListPush {
    list: cranelift_codegen::ir::Value,
    element: cranelift_codegen::ir::Value,
    payload: cranelift_codegen::ir::Value,
    width: cranelift_codegen::ir::Type,
}

impl ListPush {
    /// The push `args` make, when the element's byte count is a constant one
    /// load and one store can move: 1, 2, 4 or 8.
    fn of(builder: &FunctionBuilder, args: &[cranelift_codegen::ir::Value]) -> Option<Self> {
        use cranelift_codegen::ir::{types, InstructionData, ValueDef};
        let [list, element, payload] = args else {
            return None;
        };
        let ValueDef::Result(inst, _) = builder.func.dfg.value_def(*payload) else {
            return None;
        };
        let InstructionData::UnaryImm { imm, .. } = builder.func.dfg.insts[inst] else {
            return None;
        };
        let width = [types::I8, types::I16, types::I32, types::I64]
            .into_iter()
            .find(|width| i64::from(width.bytes()) == imm.bits())?;
        Some(Self {
            list: *list,
            element: *element,
            payload: *payload,
            width,
        })
    }
}

impl<'a> FunctionTranslator<'a> {
    /// Translate a MIR statement.
    pub(crate) fn translate_statement(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        stmt: &Statement,
        body: &Body,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        match &stmt.kind {
            StatementKind::IncRef(place) => {
                Self::refuse_count_of_value(place, "IncRef", type_ctx)?;
                Self::translate_inc_ref(builder, ctx, place, locals, type_ctx)
            }
            StatementKind::DecRef(place) => {
                Self::refuse_count_of_value(place, "DecRef", type_ctx)?;
                Self::translate_dec_ref(builder, ctx, place, locals, type_ctx)
            }
            StatementKind::Dealloc(place) => {
                Self::refuse_count_of_value(place, "Dealloc", type_ctx)?;
                Self::translate_dealloc(builder, ctx, place, locals, type_ctx)
            }
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
                Self::translate_assign(builder, ctx, place, rvalue, locals, type_ctx)
            }
            StatementKind::StorageDead(place, cause) => match cause {
                crate::mir::EndCause::Scope | crate::mir::EndCause::Consumed => {
                    Self::translate_gpu_buffer_release(builder, ctx, place, body)
                }
                // A `move` took the binding's reference, so its end releases
                // nothing, a device buffer included.
                crate::mir::EndCause::Moved => Ok(()),
            },
            StatementKind::ReadHeader(read) => {
                Self::read_stable_headers(builder, &read.collection, locals, type_ctx)
            }
            StatementKind::Nop | StatementKind::StorageLive(_) => Ok(()),
        }
    }

    /// Frees the persistent device buffer of a `gpu`-resident local at its
    /// `StorageDead` (scope exit) and closes the activation its declaration
    /// opened. The handle id is a compile-time constant on the local's decl; the
    /// runtime resolves it to the innermost live activation. A non-`gpu` local
    /// carries no handle and this is a no-op.
    ///
    /// Each release closes one activation, so a handle shared by several locals
    /// (a `gpu`-to-`gpu` move, a `gpu let` bound to a reduction's output) is
    /// released only by its first-declared owner — see
    /// [`Self::is_device_handle_owner`].
    fn translate_gpu_buffer_release(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        body: &Body,
    ) -> Result<(), CodegenError> {
        // Compiler-synthesized GPU intrinsic (never a `runtime "gpu" fn` in
        // stdlib); codegen declares the import on demand, matching the
        // `miri_gpu_readback` / `miri_gpu_launch_inline` convention. The handle
        // id is a `u64`, so the runtime ABI is a single `I64` parameter.
        const RELEASE_FN: &str = "miri_gpu_release";

        let decl = &body.local_decls[place.local.0];
        let Some(handle) = decl.device_handle else {
            return Ok(());
        };
        // A borrowed handle (residency-specialized parameter) launches on the
        // caller's buffer but does not own it; the caller's binding frees it.
        // This flag is the sole gate preventing a borrowed parameter from
        // releasing a caller-owned buffer (a double-free); it is set only by
        // `stamp_residency_param_handles`, which every residency specialization
        // routes through.
        if decl.device_handle_borrowed || !Self::is_device_handle_owner(body, place.local) {
            return Ok(());
        }
        let handle_val = builder
            .ins()
            .iconst(cranelift_codegen::ir::types::I64, handle.0 as i64);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: RELEASE_FN,
                param_types: &[cranelift_codegen::ir::types::I64],
                return_types: &[],
                args: &[handle_val],
            },
        )?;
        Ok(())
    }

    /// True when `local` is the first-declared non-borrowed local carrying its
    /// device handle. Later sharers are declared inside the owner's scope, so
    /// the owner's `StorageDead` runs on every path theirs does and closes the
    /// activation exactly once.
    fn is_device_handle_owner(body: &Body, local: Local) -> bool {
        let handle = body.local_decls[local.0].device_handle;
        !body.local_decls[..local.0]
            .iter()
            .any(|decl| !decl.device_handle_borrowed && decl.device_handle == handle)
    }

    /// `StatementKind::IncRef`: bump the RC slot at `payload - ptr_size`,
    /// unless the pointer is null (uninitialized local) or the high bit of
    /// the RC is set (immortal/constant object).
    fn translate_inc_ref(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let ptr = Self::read_place(builder, ctx, place, locals, type_ctx, None)?;

        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder.ins().icmp(IntCC::Equal, ptr, null);
        let rc_block = builder.create_block();
        let merge_block = builder.create_block();
        builder.ins().brif(is_null, merge_block, &[], rc_block, &[]);

        builder.switch_to_block(rc_block);
        let header_ptr = builder.ins().iadd_imm_s(ptr, count_offset(ptr_type));
        let rc = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), header_ptr, 0);

        let is_immortal = emit_count_is_immortal(builder, rc);
        let then_block = builder.create_block();
        builder
            .ins()
            .brif(is_immortal, merge_block, &[], then_block, &[]);

        builder.switch_to_block(then_block);
        let new_rc = builder.ins().iadd_imm_s(rc, 1);
        builder
            .ins()
            .store(MemFlagsData::new(), new_rc, header_ptr, 0);
        Self::emit_rc_stats_hook(builder, ctx, rt::RC_STATS_DUP)?;
        Self::emit_retain_check(builder, ctx, ptr)?;
        builder.ins().jump(merge_block, &[]);

        builder.seal_block(rc_block);
        builder.seal_block(then_block);
        builder.switch_to_block(merge_block);
        builder.seal_block(merge_block);
        Ok(())
    }

    /// `StatementKind::DecRef`: decrement RC; when it reaches zero, run
    /// `emit_type_drop` for the resolved place kind. Skips null pointers
    /// (uninitialized) and immortal objects (high RC bit set).
    ///
    /// Delegates to `emit_decref_value`, which carries the canonical
    /// null-guard / immortal-guard / decrement / zero-check chain. The
    /// only place-specific work is resolving the projected type kind and
    /// reading the pointer value.
    fn translate_dec_ref(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let place_kind = Self::resolve_projected_type_kind(place, type_ctx)?;
        let ptr = Self::read_place(builder, ctx, place, locals, type_ctx, None)?;
        Self::emit_decref_value(builder, ctx, &place_kind, ptr, type_ctx)
    }

    /// `StatementKind::Dealloc`: unconditional cleanup — the caller has
    /// already determined this value's RC chain is done. Skips null pointers
    /// and immortal objects (RC < 0).
    fn translate_dealloc(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let place_kind_cow = Self::resolve_projected_type_kind(place, type_ctx)?;
        let ptr = Self::read_place(builder, ctx, place, locals, type_ctx, None)?;

        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder.ins().icmp(IntCC::Equal, ptr, null);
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
        let dealloc_block = builder.create_block();
        builder
            .ins()
            .brif(is_immortal, merge_block, &[], dealloc_block, &[]);

        builder.switch_to_block(dealloc_block);
        Self::emit_type_drop(builder, ctx, &place_kind_cow, ptr, header_ptr, type_ctx)?;
        builder.ins().jump(merge_block, &[]);

        builder.seal_block(rc_block);
        builder.seal_block(dealloc_block);
        builder.switch_to_block(merge_block);
        builder.seal_block(merge_block);
        Ok(())
    }

    /// `StatementKind::Assign` / `Reassign`: translate the rvalue, cast to
    /// the destination's declared type if widths differ, and store. After an
    /// empty `Set<T>()` constructor, also register elem_drop_fn / elem_clone_fn
    /// from the destination type's element annotation.
    ///
    /// A destination inside a value held as its bytes is written in place; a
    /// word destination never receives the address of one.
    fn translate_assign(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        rvalue: &Rvalue,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        Self::refuse_word_into_held_slot(place, rvalue, type_ctx)?;
        if Self::assign_value_destination(builder, ctx, place, rvalue, locals, type_ctx)? {
            return Ok(());
        }
        Self::refuse_value_escape(rvalue, type_ctx)?;
        let ptr_type = type_ctx.ptr_type;

        // Compute destination type for potential use in operand translation.
        let dest_ty = &type_ctx.local_types[place.local.0];
        let dest_kind_to_cast = if place.projection.is_empty() {
            dest_ty.kind.clone()
        } else {
            Self::resolve_projected_type_kind(place, type_ctx)?
        };
        Self::check_optional_flow(rvalue, &dest_kind_to_cast, type_ctx)?;

        // Pass the destination type when translating Rvalue::Use and Rvalue::Aggregate
        // so field loads and aggregate payloads can resolve to the correct width for
        // enum/Option payloads.
        let expected_ty_for_rvalue = if matches!(rvalue, Rvalue::Use(_) | Rvalue::Aggregate(..)) {
            Some(dest_ty as &_)
        } else {
            None
        };

        let mut value = Self::translate_rvalue(
            builder,
            ctx,
            rvalue,
            locals,
            type_ctx,
            expected_ty_for_rvalue,
        )?;

        let dest_cl_ty = translate_type_kind(&dest_kind_to_cast, ptr_type);
        let val_ty = builder.func.dfg.value_type(value);
        if dest_cl_ty != val_ty {
            let is_unsigned = Self::is_unsigned_type_kind(&dest_kind_to_cast);
            value = Self::cast_value_with_sign(builder, value, val_ty, dest_cl_ty, is_unsigned)?;
        }
        Self::assign_to_place(builder, ctx, place, value, locals, type_ctx)?;

        if let Rvalue::Aggregate(AggregateKind::Set, ops) = rvalue {
            if ops.is_empty() {
                Self::apply_empty_set_init(builder, ctx, dest_ty, value, type_ctx)?;
            }
        }
        if let Rvalue::Aggregate(AggregateKind::Map, ops) = rvalue {
            if ops.is_empty() {
                Self::apply_empty_map_init(builder, ctx, dest_ty, value, type_ctx)?;
            }
        }
        Ok(())
    }

    /// Write `rvalue` into `place` when the place holds a value as its bytes —
    /// in a value local, or inline in a class or struct field, a collection
    /// element or a payload — and answer whether it did.
    fn assign_value_destination(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        rvalue: &Rvalue,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<bool, CodegenError> {
        if Self::assign_read_in_place(builder, ctx, (place, rvalue), locals, type_ctx)? {
            return Ok(true);
        }
        if let Some((address, spot)) = Self::value_place_address(builder, place, locals, type_ctx)?
        {
            let expected = Self::value_destination_type(place, type_ctx)?;
            Self::assign_value_place(
                builder,
                ctx,
                address,
                spot,
                rvalue,
                locals,
                type_ctx,
                Some(&expected),
            )?;
            return Ok(true);
        }
        let Some(dest_ty) = Self::held_destination_type(place, type_ctx)? else {
            return Ok(false);
        };
        Self::assign_held_place(builder, ctx, place, &dest_ty, rvalue, locals, type_ctx)?;
        Ok(true)
    }

    /// The type a destination rooted in a value local reaches, which an enum
    /// payload read into it is read as.
    fn value_destination_type(
        place: &Place,
        type_ctx: &TypeCtx,
    ) -> Result<crate::ast::types::Type, CodegenError> {
        let kind = Self::resolve_projected_type_kind(place, type_ctx)?;
        let span = type_ctx.local_types[place.local.0].span;
        Ok(crate::ast::types::Type::new(kind, span))
    }

    /// The type a projected destination outside every value local reaches,
    /// when that is a value held inline in its holder — a class or struct
    /// field, a collection element, a payload.
    fn held_destination_type(
        place: &Place,
        type_ctx: &TypeCtx,
    ) -> Result<Option<crate::ast::types::Type>, CodegenError> {
        if place.projection.is_empty() {
            return Ok(None);
        }
        let kind = Self::resolve_projected_type_kind(place, type_ctx)?;
        if type_ctx.value_layout(&kind).is_none() {
            return Ok(None);
        }
        let span = type_ctx.local_types[place.local.0].span;
        Ok(Some(crate::ast::types::Type::new(kind, span)))
    }

    /// Write `rvalue` into the value of type `dest_ty` held inline at
    /// `place`, in place: built there, or copied from where it is read.
    fn assign_held_place(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        dest_ty: &crate::ast::types::Type,
        rvalue: &Rvalue,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let layout = type_ctx.value_layout(&dest_ty.kind).ok_or_else(|| {
            CodegenError::Internal(format!("`{place}` holds no value as its bytes"))
        })?;
        let address = Self::slot_address(builder, ctx, place, locals, type_ctx)?;
        let target = ValueBuild {
            address,
            layout: &layout,
        };
        Self::assign_whole_value(
            builder,
            ctx,
            target,
            rvalue,
            locals,
            type_ctx,
            Some(dest_ty),
        )
    }

    /// Refuses an assignment that moves an optional's word into an optional laid
    /// out apart from it: a `Some` built, a value used or a value cast, where
    /// one side is its payload's own pointer and the other a box.
    ///
    /// The bits move unchanged, so the destination would open a box that is
    /// not there, or hand on a box as the payload. The MIR verifier refuses
    /// the same flow; this keeps the backend from compiling it when MIR
    /// reaches it unverified. The absent value, and an optional spelled at
    /// `void` before it met a slot, are null under every layout.
    fn check_optional_flow(
        rvalue: &Rvalue,
        dest_kind: &TypeKind,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        if !matches!(dest_kind, TypeKind::Option(_)) {
            return Ok(());
        }
        let source_kind = match rvalue {
            Rvalue::Aggregate(AggregateKind::Option(built), _) => built.kind.clone(),
            Rvalue::Use(operand) => Self::operand_projected_kind(operand, type_ctx)?,
            Rvalue::Cast(operand, _) => Self::operand_projected_kind(operand, type_ctx)?,
            Rvalue::Aggregate(..)
            | Rvalue::Ref(_)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Len(_)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => return Ok(()),
        };
        if !matches!(source_kind, TypeKind::Option(_))
            || Self::is_absent_value(rvalue)
            || crate::mir::option_layout::is_absent_placeholder(&source_kind)
            || crate::mir::option_layout::is_absent_placeholder(dest_kind)
        {
            return Ok(());
        }
        let source_is_pointer = Self::nullable_pointer_layout(&source_kind, type_ctx)?;
        if source_is_pointer == Self::nullable_pointer_layout(dest_kind, type_ctx)? {
            return Ok(());
        }
        Err(CodegenError::Internal(format!(
            "an assignment moves `{source_kind:?}` into `{dest_kind:?}`, which are laid out \
             apart (one is its payload's own pointer, the other a box)"
        )))
    }

    /// Whether `rvalue` writes the absent value, null under every layout.
    fn is_absent_value(rvalue: &Rvalue) -> bool {
        let operand = if let Rvalue::Use(operand) = rvalue {
            operand
        } else if let Rvalue::Cast(operand, _) = rvalue {
            operand.as_ref()
        } else {
            return false;
        };
        matches!(operand, Operand::Constant(constant) if matches!(constant.literal, Literal::None))
    }

    /// After an empty `Map<K,V>()` constructor: derive the key and value types
    /// from the destination annotation and register the key kind plus the drop
    /// and clone callbacks.
    ///
    /// A map literal takes all of this from its key and value operands, which an
    /// empty constructor does not have. Without the key kind the runtime hashes
    /// and compares a string key by its pointer, so two equal strings become two
    /// entries; without the drop callbacks the map never releases the references
    /// its callers donate.
    fn apply_empty_map_init(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        dest_ty: &crate::ast::types::Type,
        map_ptr: cranelift_codegen::ir::Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let Some((key_ty, value_ty)) = FunctionTranslator::map_key_value_types(&dest_ty.kind)
        else {
            return Ok(());
        };
        if let Some(key_ty) = key_ty {
            Self::register_map_key_callbacks(builder, ctx, key_ty, map_ptr, type_ctx)?;
        }
        if let Some(value_ty) = value_ty {
            Self::register_map_value_callbacks_for_type(builder, ctx, value_ty, map_ptr, type_ctx)?;
        }
        Ok(())
    }

    /// Registers how the map matches its keys and, for managed keys, the drop
    /// callback that releases each key the runtime discards and the clone
    /// callback a copy of the map makes each key with.
    ///
    /// A string key is matched by content and a class key through its own
    /// `equals`, exactly as a set of that type matches its elements.
    fn register_map_key_callbacks(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        key_ty: &crate::ast::types::Type,
        map_ptr: cranelift_codegen::ir::Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        FunctionTranslator::emit_element_identity(
            builder,
            ctx,
            &key_ty.kind,
            map_ptr,
            type_ctx,
            ElementIdentitySetters {
                set_kind: FunctionTranslator::call_rt_map_set_key_kind,
                set_equals_fn: FunctionTranslator::call_rt_map_set_key_equals_fn,
                set_hash_fn: FunctionTranslator::call_rt_map_set_key_hash_fn,
            },
        )?;

        let Some(drop_fn_addr) = FunctionTranslator::key_decref_addr_for_kind(
            builder,
            ctx,
            &key_ty.kind,
            ptr_type,
            type_ctx,
        )?
        else {
            return Ok(());
        };
        FunctionTranslator::call_rt_map_set_key_drop_fn(builder, ctx, map_ptr, drop_fn_addr)?;
        // A key is copied as a value is: by its own `clone` where the copy
        // judgement says the collection clones it.
        if let Some(clone_addr) = FunctionTranslator::elem_clone_addr_for_kind(
            builder,
            ctx,
            &key_ty.kind,
            type_ctx.facts,
            ptr_type,
        )? {
            FunctionTranslator::call_rt_map_set_key_clone_fn(builder, ctx, map_ptr, clone_addr)?;
        }
        Ok(())
    }

    /// Registers the value drop and clone callbacks for a managed value type.
    fn register_map_value_callbacks_for_type(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        value_ty: &crate::ast::types::Type,
        map_ptr: cranelift_codegen::ir::Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        if crate::mir::type_facts::is_unresolved_element(
            &value_ty.kind,
            type_ctx.facts.definitions(),
        ) {
            return Ok(());
        }

        if let Some(drop_addr) = FunctionTranslator::elem_decref_addr_for_kind(
            builder,
            ctx,
            &value_ty.kind,
            ptr_type,
            type_ctx,
        )? {
            FunctionTranslator::call_rt_map_set_val_drop_fn(builder, ctx, map_ptr, drop_addr)?;
        }

        if let Some(clone_addr) = FunctionTranslator::elem_clone_addr_for_kind(
            builder,
            ctx,
            &value_ty.kind,
            type_ctx.facts,
            ptr_type,
        )? {
            FunctionTranslator::call_rt_map_set_val_clone_fn(builder, ctx, map_ptr, clone_addr)?;
        }
        Ok(())
    }

    /// After an empty `Set<T>()` constructor: derive the element type from the
    /// destination annotation and register how elements are matched, plus
    /// `elem_drop_fn` + `elem_clone_fn`.
    fn apply_empty_set_init(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        dest_ty: &crate::ast::types::Type,
        set_ptr: cranelift_codegen::ir::Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let Some(elem_ty) = FunctionTranslator::set_element_type(&dest_ty.kind) else {
            return Ok(());
        };
        FunctionTranslator::emit_element_identity(
            builder,
            ctx,
            &elem_ty.kind,
            set_ptr,
            type_ctx,
            ElementIdentitySetters {
                set_kind: FunctionTranslator::call_rt_set_set_elem_kind,
                set_equals_fn: FunctionTranslator::call_rt_set_set_elem_equals_fn,
                set_hash_fn: FunctionTranslator::call_rt_set_set_elem_hash_fn,
            },
        )?;
        FunctionTranslator::emit_set_drop_fn_for_elem_kind(
            builder,
            ctx,
            &elem_ty.kind,
            set_ptr,
            type_ctx,
        )?;
        FunctionTranslator::emit_set_clone_fn_for_elem_kind(
            builder,
            ctx,
            &elem_ty.kind,
            set_ptr,
            ptr_type,
            type_ctx.facts,
        )?;
        Ok(())
    }
    /// Translate a terminator.
    pub(crate) fn translate_terminator(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        terminator: &Terminator,
        body: &Body,
        locals: &HashMap<Local, Variable>,
        blocks: &HashMap<BasicBlock, Block>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        match &terminator.kind {
            TerminatorKind::Return => Self::translate_return(builder, body, locals, type_ctx),
            TerminatorKind::Goto { target } => {
                builder.ins().jump(blocks[target], &[]);
                Ok(())
            }
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => Self::translate_switch_int(
                builder, ctx, discr, targets, otherwise, locals, blocks, type_ctx,
            ),
            TerminatorKind::Call {
                func,
                args,
                arg_modes,
                arg_handles: _,
                flags: _,
                destination,
                target,
            } => Self::translate_call(
                builder,
                ctx,
                func,
                args,
                arg_modes,
                destination,
                target.as_ref(),
                body,
                locals,
                blocks,
                type_ctx,
            ),
            TerminatorKind::Unreachable => {
                let trap_code = TrapCode::user(1).ok_or_else(|| {
                    CodegenError::Internal("Failed to create user trap code".to_string())
                })?;
                builder.ins().trap(trap_code);
                Ok(())
            }
            TerminatorKind::GpuLaunch {
                kernel,
                grid,
                block: grid_block,
                launch_args,
                scalar_args,
                uniform_bound_x,
                uniform_bound_y,
                uniform_bound_z,
                uniform_start_x,
                uniform_start_y,
                uniform_start_z,
                literal_grid: _,
                destination: _,
                target,
            } => {
                crate::codegen::cranelift::gpu_launch::translate(
                    builder,
                    ctx,
                    kernel,
                    grid,
                    grid_block,
                    launch_args,
                    scalar_args,
                    uniform_bound_x,
                    uniform_bound_y,
                    uniform_bound_z,
                    uniform_start_x,
                    uniform_start_y,
                    uniform_start_z,
                    locals,
                    type_ctx,
                )?;
                if let Some(t) = target {
                    builder.ins().jump(blocks[t], &[]);
                }
                Ok(())
            }
            TerminatorKind::VirtualCall {
                vtable_slot,
                args,
                arg_modes,
                param_types,
                destination,
                target,
            } => {
                Self::refuse_word_into_held_parameters(args, param_types, type_ctx)?;
                Self::translate_virtual_call(
                    builder,
                    ctx,
                    *vtable_slot,
                    args,
                    arg_modes,
                    destination,
                    target.as_ref(),
                    locals,
                    blocks,
                    type_ctx,
                )
            }
        }
    }

    /// Translate `TerminatorKind::Return`: write back scalar out params via
    /// caller stack slots, then return local(0) as the body's signature says
    /// it comes back: nothing, one word, or the members of a value held as
    /// its bytes loaded out of its slot. A value written through the
    /// caller's return slot comes back in no register.
    fn translate_return(
        builder: &mut FunctionBuilder,
        body: &Body,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        for (&param_local, &ptr_var) in type_ctx.out_param_ptr_vars {
            let ptr = builder.use_var(ptr_var);
            if let Some(&val_var) = locals.get(&param_local) {
                let val = builder.use_var(val_var);
                builder.ins().store(MemFlagsData::new(), val, ptr, 0);
            }
        }
        let returns_nothing =
            (body.local_decls.first()).is_none_or(|decl| decl.ty.kind == TypeKind::Void);
        let returned = match type_ctx.values.held_result() {
            Some(HeldResult::ThroughSlot) => Vec::new(),
            Some(HeldResult::Lanes(lanes)) => {
                let address = builder.use_var(Self::result_variable(locals)?);
                load_lanes(builder, &lanes, address)
            }
            None if returns_nothing => Vec::new(),
            None => vec![builder.use_var(Self::result_variable(locals)?)],
        };
        builder.ins().return_(&returned);
        Ok(())
    }

    /// The variable of the body's result, `_0`.
    fn result_variable(locals: &HashMap<Local, Variable>) -> Result<Variable, CodegenError> {
        locals
            .get(&Local(0))
            .copied()
            .ok_or_else(|| CodegenError::Internal("the body has no result local".to_string()))
    }

    /// Translate `TerminatorKind::SwitchInt`. One or two targets lower to a
    /// compare and branch each; more lower through Cranelift's `Switch`, which
    /// builds a jump table over dense values and a binary search over sparse
    /// ones, so a many-armed `match` does not test its cases one by one. An
    /// optional held as its bytes switches on its tag.
    #[allow(clippy::too_many_arguments)]
    fn translate_switch_int(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        discr: &Operand,
        targets: &[(crate::mir::terminator::Discriminant, BasicBlock)],
        otherwise: &BasicBlock,
        locals: &HashMap<Local, Variable>,
        blocks: &HashMap<BasicBlock, Block>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let disc_val = match Self::inline_optional_tag(builder, ctx, discr, locals, type_ctx)? {
            Some(tag) => tag,
            None => Self::translate_operand(builder, ctx, discr, locals, type_ctx, None)?,
        };
        let disc_ty = builder.func.dfg.value_type(disc_val);
        let otherwise_block = blocks[otherwise];
        if targets.len() >= SWITCH_TABLE_MIN_TARGETS && disc_ty.bits() <= 64 {
            Self::emit_switch_table(builder, disc_val, targets, otherwise_block, blocks);
        } else {
            Self::emit_switch_chain(builder, disc_val, targets, otherwise_block, blocks);
        }
        Ok(())
    }

    /// Dispatches on `disc_val` through Cranelift's `Switch`. Each case value
    /// is taken at the width of `disc_val`, the bits the comparison sees; of
    /// two targets with one value the later wins, as in the compare chain.
    fn emit_switch_table(
        builder: &mut FunctionBuilder,
        disc_val: cranelift_codegen::ir::Value,
        targets: &[(crate::mir::terminator::Discriminant, BasicBlock)],
        otherwise: Block,
        blocks: &HashMap<BasicBlock, Block>,
    ) {
        let width_mask = u128::MAX >> (128 - builder.func.dfg.value_type(disc_val).bits());
        let mut switch = cranelift_frontend::Switch::new();
        for (value, target) in targets.iter().rev() {
            let case = value.value() & width_mask;
            if !switch.entries().contains_key(&case) {
                switch.set_entry(case, blocks[target]);
            }
        }
        switch.emit(builder, disc_val, otherwise);
    }

    /// Dispatches on `disc_val` by comparing it with each case in turn, the
    /// last target first, then branching to `otherwise`.
    fn emit_switch_chain(
        builder: &mut FunctionBuilder,
        disc_val: cranelift_codegen::ir::Value,
        targets: &[(crate::mir::terminator::Discriminant, BasicBlock)],
        otherwise: Block,
        blocks: &HashMap<BasicBlock, Block>,
    ) {
        let disc_ty = builder.func.dfg.value_type(disc_val);
        let mut remaining_targets: Vec<_> = targets.iter().collect();
        if remaining_targets.is_empty() {
            builder.ins().jump(otherwise, &[]);
            return;
        }
        while let Some((value, target)) = remaining_targets.pop() {
            let target_block = blocks[target];
            let cmp_val = builder.ins().iconst(disc_ty, value.value() as i64);
            let cond = builder.ins().icmp(IntCC::Equal, disc_val, cmp_val);
            if remaining_targets.is_empty() {
                builder.ins().brif(cond, target_block, &[], otherwise, &[]);
            } else {
                let next_check = builder.create_block();
                builder.ins().brif(cond, target_block, &[], next_check, &[]);
                builder.seal_block(next_check);
                builder.switch_to_block(next_check);
            }
        }
    }

    /// Translate `TerminatorKind::Call`: direct named call or indirect closure
    /// call, with scalar-out writeback and optional collection-construction
    /// post-processing (`miri_rt_list_new`, `miri_rt_list_new_from_managed_array`).
    #[allow(clippy::too_many_arguments)]
    fn translate_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        func: &Operand,
        args: &[Operand],
        arg_modes: &[ArgMode],
        destination: &Place,
        target: Option<&BasicBlock>,
        body: &Body,
        locals: &HashMap<Local, Variable>,
        blocks: &HashMap<BasicBlock, Block>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let callee = Self::direct_callee(func)?;
        let operands = CallOperands {
            callee,
            args,
            arg_modes,
            destination,
        };
        let call = Self::prepare_call(builder, ctx, &operands, locals, type_ctx)?;

        let dest_ty = &body.local_decls[destination.local.0].ty;
        if let Some(callee) = callee {
            Self::dispatch_named_call(
                builder,
                ctx,
                callee,
                args,
                &call,
                dest_ty,
                destination,
                locals,
                type_ctx,
            )?;
        } else {
            Self::dispatch_indirect_call(builder, ctx, func, &call, destination, locals, type_ctx)?;
        }

        Self::writeback_out_arg_slots(builder, &call.out_slots, locals, type_ctx, ptr_type);
        if let Some(t) = target {
            builder.ins().jump(blocks[t], &[]);
        }
        Ok(())
    }

    /// The function a direct call names; `None` for an indirect or closure
    /// call through a place. A constant callee names no function and is an
    /// internal error rather than an indirect call.
    fn direct_callee(func: &Operand) -> Result<Option<&Symbol>, CodegenError> {
        match func {
            Operand::Function(function) => Ok(Some(&function.symbol)),
            Operand::Copy(_) | Operand::Move(_) => Ok(None),
            Operand::Constant(constant) => Err(CodegenError::Internal(format!(
                "a call's callee is the constant {constant}, not a function"
            ))),
        }
    }

    /// Read each scalar `out`-param stack slot back into its caller-side
    /// `Local`. Pairs were recorded during `prepare_call_args`.
    fn writeback_out_arg_slots(
        builder: &mut FunctionBuilder,
        out_arg_slots: &[(cranelift_codegen::ir::Value, Local)],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        ptr_type: cranelift_codegen::ir::Type,
    ) {
        for (addr, local) in out_arg_slots {
            if let Some(&var) = locals.get(local) {
                let local_ty = translate_type(type_ctx.local_types[local.0], ptr_type);
                let loaded = builder.ins().load(local_ty, MemFlagsData::new(), *addr, 0);
                builder.def_var(var, loaded);
            }
        }
    }

    /// Translate every call argument and the call's destination.
    ///
    /// A word argument is widened to the width the callee was declared with.
    /// An `out` argument naming a whole local is passed as a slot read back
    /// after the call: `out_slots` pairs each such slot with its caller-side
    /// local. One naming a field or an element is passed as the address of
    /// that slot, which the callee writes in place. A value argument held as
    /// its bytes is passed as an address, and a value result goes through a
    /// return slot.
    fn prepare_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        operands: &CallOperands,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<PreparedCall, CodegenError> {
        let is_runtime = operands
            .callee
            .is_some_and(|callee| callee.runtime_name().is_some());
        let func_name = operands.callee.map(Symbol::link_name);
        let predeclared_sig = Self::lookup_predeclared_sig(ctx, func_name.as_deref());
        let mut call = PreparedCall::with_capacity(operands.args.len());
        call.result =
            Self::call_result(builder, operands.destination, is_runtime, locals, type_ctx)?;
        // The callee was declared with its return slot ahead of the arguments.
        let first_declared = usize::from(call.result.return_slot().is_some());
        let written: Vec<Local> =
            call_written_roots(operands.args, operands.arg_modes, operands.destination).collect();

        let mut taken = taken_places(operands.args, operands.arg_modes).peekable();
        for (i, arg) in operands.args.iter().enumerate() {
            let is_value = type_ctx.values.operand_value(arg)?.is_some();
            let taken_place = taken.next_if(|(position, _)| *position == i);
            if let Some((_, place)) = taken_place {
                if !is_value {
                    let address =
                        Self::out_place_address(builder, ctx, (i, arg), place, locals, type_ctx)?;
                    call.values.push(address);
                    call.passings.push(Passing::Word(type_ctx.ptr_type));
                    continue;
                }
            }
            let val = Self::translate_operand(builder, ctx, arg, locals, type_ctx, None)?;
            if is_value {
                let mode = arg_mode(operands.arg_modes, i);
                let address = Self::value_argument(val, mode, is_runtime)?;
                Self::refuse_exposed_value_argument(
                    arg,
                    mode,
                    operands.destination,
                    &written,
                    type_ctx.values.body(),
                )?;
                call.values.push(address);
                call.passings.push(Passing::ByAddress);
                continue;
            }
            let val = match Self::out_local_for_arg(operands.arg_modes, i, arg) {
                Some(local) => {
                    let addr = Self::box_value_in_stack_slot(builder, val, type_ctx.ptr_type);
                    call.out_slots.push((addr, local));
                    addr
                }
                None if arg_mode(operands.arg_modes, i) == ArgMode::Out => {
                    return Err(unpassed_out_argument(i, arg));
                }
                None => {
                    let is_unsigned = Self::operand_is_unsigned(arg, type_ctx)?;
                    let declared = predeclared_sig.as_ref();
                    let position = first_declared + i;
                    Self::cast_arg_to_predeclared(builder, val, position, declared, is_unsigned)?
                }
            };
            call.values.push(val);
            call.passings
                .push(Passing::Word(builder.func.dfg.value_type(val)));
        }
        Ok(call)
    }

    /// The address of the slot the `out` argument `arg`, at `position`,
    /// names: the field or element `place` the callee writes in place. A
    /// place reached through a dereference is refused: its slot is not one
    /// the caller's value holds.
    fn out_place_address(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        (position, arg): (usize, &Operand),
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        if place.projection.contains(&PlaceElem::Deref) {
            return Err(unpassed_out_argument(position, arg));
        }
        // A slot holding a word nothing counts may be narrower than the word
        // the callee reads, so lowering copies such a value in and out; one
        // reaching here would be read and written at the wrong width. The
        // backend holds lowering to the answer `out_handover` gives the body
        // it compiles and decides nothing of its own.
        let body = type_ctx.values.body();
        let types = body.map(PlaceTypes::of);
        let ty = types
            .and_then(|types| types.declared(place))
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "`out` argument {position}, `{place}`, is passed by its address, but its type \
                 cannot be derived"
                ))
            })?;
        let representation = Representation::of(&ty.kind, type_ctx.layout_scope());
        let is_gpu = body.is_some_and(|body| body.is_gpu());
        match out_handover(&representation, is_gpu) {
            OutHandover::ByAddress => {}
            OutHandover::CopiedIn => {
                return Err(CodegenError::Internal(format!(
                    "`out` argument {position}, `{place}`, is passed by its address, but a slot of \
                     its type is copied in and out"
                )))
            }
        }
        Self::slot_address(builder, ctx, place, locals, type_ctx)
    }

    /// Look up `func_name`'s pre-existing module declaration so later call
    /// args can be cast to the declared param types (avoids DFG-widened
    /// mismatches like passing an `I64`-widened `u8` where `I8` is expected).
    pub(crate) fn lookup_predeclared_sig(
        ctx: &ModuleCtx,
        func_name: Option<&str>,
    ) -> Option<Signature> {
        use cranelift_module::FuncOrDataId;
        let name = func_name?;
        if let Some(FuncOrDataId::Func(id)) = ctx.module.get_name(name) {
            Some(
                ctx.module
                    .declarations()
                    .get_function_decl(id)
                    .signature
                    .clone(),
            )
        } else {
            None
        }
    }

    /// If arg `i` is passed as [`ArgMode::Out`] and names a local, return that local:
    /// the caller passes the address of a slot holding its value and reads the
    /// slot back after the call. A scalar the callee changed is copied back,
    /// and a managed value it replaced takes the place of the one it released.
    pub fn out_local_for_arg(arg_modes: &[ArgMode], i: usize, arg: &Operand) -> Option<Local> {
        match arg_mode(arg_modes, i) {
            ArgMode::Out => {}
            ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated => return None,
        }
        arg.bare_local()
    }

    /// Allocate a stack slot sized to `val`'s Cranelift type, store `val`
    /// into it, and return the slot's address as a ptr-typed value. Used to
    /// box scalar `out`-param values so the callee can write through them.
    fn box_value_in_stack_slot(
        builder: &mut FunctionBuilder,
        val: cranelift_codegen::ir::Value,
        ptr_type: cranelift_codegen::ir::Type,
    ) -> cranelift_codegen::ir::Value {
        let bytes = builder.func.dfg.value_type(val).bytes();
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            bytes,
            bytes.trailing_zeros().min(4) as u8,
        ));
        let addr = builder.ins().stack_addr(ptr_type, slot, 0);
        builder.ins().store(MemFlagsData::new(), val, addr, 0);
        addr
    }

    /// Cast a call argument to match the pre-declared parameter type when one
    /// is known, converting it numerically with `cast_value_with_sign`.
    fn cast_arg_to_predeclared(
        builder: &mut FunctionBuilder,
        val: cranelift_codegen::ir::Value,
        i: usize,
        predeclared_sig: Option<&Signature>,
        is_unsigned: bool,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let Some(pre_sig) = predeclared_sig else {
            return Ok(val);
        };
        if i >= pre_sig.params.len() {
            return Ok(val);
        }
        let expected_ty = pre_sig.params[i].value_type;
        let actual_ty = builder.func.dfg.value_type(val);
        if actual_ty == expected_ty {
            return Ok(val);
        }

        crate::codegen::cranelift::translator::FunctionTranslator::cast_value_with_sign(
            builder,
            val,
            actual_ty,
            expected_ty,
            is_unsigned,
        )
        .map_err(|e| {
            CodegenError::Internal(format!(
                "Call arg {i}: cast {actual_ty} -> {expected_ty} failed: {e}"
            ))
        })
    }

    /// Bind a call's result to the local the call names as its destination.
    fn define_call_destination(
        builder: &mut FunctionBuilder,
        locals: &HashMap<Local, Variable>,
        destination: &Place,
        result: cranelift_codegen::ir::Value,
    ) -> Result<(), CodegenError> {
        let dest_var = locals.get(&destination.local).ok_or_else(|| {
            CodegenError::Internal(format!(
                "Unknown call destination local: {:?}",
                destination.local
            ))
        })?;
        builder.def_var(*dest_var, result);
        Ok(())
    }

    /// Direct call to a named symbol: declare-import the callee, emit the
    /// `call` instruction, land the result in the destination, and
    /// register the element callbacks of a list the callee built.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_named_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        args: &[Operand],
        prepared: &PreparedCall,
        dest_ty: &crate::ast::types::Type,
        destination: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let arg_values = prepared.arguments(&[]);
        let sig = prepared.signature(&[], builder.func.signature.call_conv, ptr_type);
        if callee.runtime_name() == Some(rt::RC_IS_SHARED) {
            let shared = Self::emit_inline_is_shared(builder, ctx, callee, &arg_values, sig)?;
            return Self::define_call_destination(builder, locals, destination, shared);
        }
        if callee
            .runtime_effect()
            .is_some_and(RuntimeEffect::is_copy_on_write)
        {
            let unique = Self::emit_inline_copy_on_write(builder, ctx, callee, &arg_values, &sig)?;
            return Self::define_call_destination(builder, locals, destination, unique);
        }
        if callee.runtime_name() == Some(rt::RECEIVER_UNIQUE) {
            return Self::emit_inline_receiver_unique(builder, ctx, callee, &arg_values, &sig);
        }
        if callee.runtime_name() == Some(rt::RC_STATS_COW_COPY) {
            return Self::emit_rc_stats_hook(builder, ctx, rt::RC_STATS_COW_COPY);
        }
        if callee.runtime_name() == Some(rt::STRING_CODE_AT)
            && ctx.runtime_checks == RuntimeChecks::CompiledOut
        {
            let code = Self::emit_inline_code_at(builder, ctx, callee, &arg_values, &sig)?;
            return Self::define_call_destination(builder, locals, destination, code);
        }
        if Self::is_inline_string_append(ctx, callee) {
            if let [left, right] = arg_values[..] {
                let append = Append { left, right };
                let joined = Self::emit_inline_string_append(builder, ctx, callee, append, &sig)?;
                return Self::define_call_destination(builder, locals, destination, joined);
            }
        }
        if callee.runtime_name() == Some(rt::LIST_PUSH) {
            if let Some(push) = ListPush::of(builder, &arg_values) {
                return Self::emit_inline_list_push(builder, ctx, callee, push, &sig);
            }
        }
        let func_name = callee.link_name();
        let func_id = ctx
            .module
            .declare_function(&func_name, Linkage::Import, &sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(local_func, &arg_values);
        let maybe_result =
            Self::land_call_result(builder, call, &prepared.result, destination, locals)?;
        Self::init_constructed_list(builder, ctx, callee, maybe_result, dest_ty, args, type_ctx)
    }

    /// Registers a new list's element callbacks when `callee` built the list
    /// it handed back in `maybe_result`: a list literal's constructor, or any
    /// runtime entry point declared to build the collection it hands back
    /// (`@allocates`) — an empty `List<T>()`, or a list the runtime fills
    /// itself, such as the pieces of a string split. The runtime knows an
    /// element only by its size, so how such a list releases, clones and
    /// orders its elements comes from the element type the call is declared
    /// to hand back.
    fn init_constructed_list(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        maybe_result: Option<cranelift_codegen::ir::Value>,
        dest_ty: &crate::ast::types::Type,
        args: &[Operand],
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let runtime_name = callee.runtime_name();
        if runtime_name == Some(rt::LIST_NEW_FROM_MANAGED_ARRAY) {
            let elem_ty = Self::list_literal_element_type(dest_ty, args, type_ctx);
            if let (Some(list_ptr), Some(elem_ty)) = (maybe_result, elem_ty) {
                let literal = ListLiteral { list_ptr, elem_ty };
                Self::apply_list_from_managed_overrides(builder, ctx, &literal, type_ctx)?;
            }
        }
        let builds_a_list = callee
            .runtime_effect()
            .is_some_and(RuntimeEffect::allocates_collection)
            && Self::is_list_type(&dest_ty.kind);
        if builds_a_list {
            let ptr_type = type_ctx.ptr_type;
            Self::apply_list_new_init(builder, ctx, maybe_result, dest_ty, type_ctx, ptr_type)?;
        }
        Ok(())
    }

    /// Answers `miri_rt_string_code_at(string, index)` for an ASCII string and
    /// an index inside it by loading the byte, and calls the runtime for
    /// everything else: a null or non-ASCII string, or an index outside it,
    /// which an unsigned compare against the length also catches when it is
    /// negative. Emitted only in a build with the runtime's checks compiled
    /// out, so a build that keeps them still has the heap guard see every
    /// string the runtime is handed.
    ///
    /// Placement exception: the runtime owns `miri_rt_string_code_at`; this copies its ASCII
    /// case because a call into the runtime library cannot be inlined. A `code_at` loop over
    /// 5.5 million characters went from 41 ms to 26 ms on x86-64; nothing is allocated on the
    /// path, so peak memory is unchanged. Guarded by the test `inline_fast_paths`.
    fn emit_inline_code_at(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        arg_values: &[cranelift_codegen::ir::Value],
        sig: &Signature,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let [string, index] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "{} takes a string and an index, got {} arguments",
                rt::STRING_CODE_AT,
                arg_values.len()
            )));
        };
        let code_type = sig
            .returns
            .first()
            .map(|param| param.value_type)
            .ok_or_else(|| {
                CodegenError::Internal(format!("{} returns nothing", rt::STRING_CODE_AT))
            })?;
        let header = builder.create_block();
        let byte_read = builder.create_block();
        let runtime_call = builder.create_block();
        let join = builder.create_block();
        builder.append_block_param(join, code_type);
        builder.ins().brif(*string, header, &[], runtime_call, &[]);

        builder.switch_to_block(header);
        builder.seal_block(header);
        let word = i32::try_from(code_type.bytes()).map_err(|_| {
            CodegenError::Internal(format!("{} returns a {code_type}", rt::STRING_CODE_AT))
        })?;
        let flags = MemFlagsData::new();
        let ascii = builder.ins().uload8(
            cranelift_codegen::ir::types::I32,
            flags,
            *string,
            header_offset(abi::STRING_ASCII, word),
        );
        let len = builder.ins().load(
            code_type,
            flags,
            *string,
            header_offset(abi::STRING_LEN, word),
        );
        let inside = builder.ins().icmp(IntCC::UnsignedLessThan, *index, len);
        let is_ascii = builder.ins().icmp_imm_u(IntCC::NotEqual, ascii, 0);
        let fast = builder.ins().band(inside, is_ascii);
        builder.ins().brif(fast, byte_read, &[], runtime_call, &[]);

        builder.switch_to_block(byte_read);
        builder.seal_block(byte_read);
        let data = builder.ins().load(
            code_type,
            flags,
            *string,
            header_offset(abi::STRING_DATA, word),
        );
        let at = builder.ins().iadd(data, *index);
        let byte = builder.ins().uload8(code_type, flags, at, 0);
        builder.ins().jump(join, &[byte.into()]);

        builder.switch_to_block(runtime_call);
        builder.seal_block(runtime_call);
        let func_name = callee.link_name();
        let func_id = ctx
            .module
            .declare_function(&func_name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(local_func, arg_values);
        let answer = builder.inst_results(call)[0];
        builder.ins().jump(join, &[answer.into()]);

        builder.seal_block(join);
        builder.switch_to_block(join);
        Ok(builder.block_params(join)[0])
    }

    /// Answers `miri_rt_rc_is_shared(ptr)` without the call while nothing is
    /// tracking the heap: a null pointer is not shared, and otherwise the count
    /// in the word before the payload is compared with 1, so an immortal
    /// value's negative count reads as shared, as in the runtime. In a build
    /// that keeps the runtime's checks, the runtime answers while the heap
    /// guard or another tracking mode is on, so the guard still checks that
    /// the block is live.
    ///
    /// Placement exception: the runtime owns `miri_rt_rc_is_shared`; this copies it because a
    /// call into the runtime library cannot be inlined. nbody at size S went from 0.87 s to
    /// 0.77 s; nothing is allocated on the path, so peak memory is unchanged. Guarded by the
    /// test `inline_fast_paths`.
    fn emit_inline_is_shared(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        arg_values: &[cranelift_codegen::ir::Value],
        sig: Signature,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let [ptr] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "{} takes one pointer, got {} arguments",
                rt::RC_IS_SHARED,
                arg_values.len()
            )));
        };
        let answer_type = sig
            .returns
            .first()
            .map(|param| param.value_type)
            .ok_or_else(|| {
                CodegenError::Internal(format!("{} returns nothing", rt::RC_IS_SHARED))
            })?;

        let check_block = builder.create_block();
        let join_block = builder.create_block();
        builder.append_block_param(join_block, answer_type);

        let not_shared = builder.ins().iconst(answer_type, 0);
        builder
            .ins()
            .brif(*ptr, check_block, &[], join_block, &[not_shared.into()]);

        builder.switch_to_block(check_block);
        builder.seal_block(check_block);
        let answer = match ctx.runtime_checks {
            RuntimeChecks::CompiledOut => Self::emit_count_is_shared(builder, *ptr, answer_type),
            RuntimeChecks::Observable => {
                Self::emit_observable_is_shared(builder, ctx, callee, *ptr, &sig, answer_type)?
            }
        };
        builder.ins().jump(join_block, &[answer.into()]);

        builder.seal_block(join_block);
        builder.switch_to_block(join_block);
        Ok(builder.block_params(join_block)[0])
    }

    /// Answers whether `ptr` is shared inline while the runtime's tracking state
    /// reads off, and through the runtime otherwise, so the heap guard still
    /// checks that the block is live.
    fn emit_observable_is_shared(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        ptr: cranelift_codegen::ir::Value,
        sig: &Signature,
        answer_type: cranelift_codegen::ir::Type,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let count_block = builder.create_block();
        let runtime_block = builder.create_block();
        let join_block = builder.create_block();
        builder.append_block_param(join_block, answer_type);

        let tracking_off = Self::emit_tracking_is_off(builder, ctx)?;
        builder
            .ins()
            .brif(tracking_off, count_block, &[], runtime_block, &[]);

        builder.switch_to_block(count_block);
        let shared = Self::emit_count_is_shared(builder, ptr, answer_type);
        builder.ins().jump(join_block, &[shared.into()]);

        builder.switch_to_block(runtime_block);
        let answer = Self::call_pointer_runtime(builder, ctx, callee, ptr, sig)?;
        builder.ins().jump(join_block, &[answer.into()]);

        builder.seal_block(count_block);
        builder.seal_block(runtime_block);
        builder.seal_block(join_block);
        builder.switch_to_block(join_block);
        Ok(builder.block_params(join_block)[0])
    }

    /// Calls a collection's copy-on-write entry point only when its answer is
    /// not already known: a null pointer and a value whose count is 1 come
    /// back unchanged, as the runtime would hand them back, without the call.
    /// Every other count — shared, or the negative count of an immortal value —
    /// takes the call, which hands back a copy. In a build that keeps the
    /// runtime's checks, the call is also taken whenever the runtime's tracking
    /// state does not read off, so the heap guard still validates the block
    /// before the write, and the call settles a state not yet read.
    ///
    /// Placement exception: the runtime owns each collection's copy-on-write; this copies the
    /// case where it hands the value back, because a call into the runtime library cannot be
    /// inlined. Hot time at size S fell 26% on sieve and 30% on fannkuch-redux, with peak
    /// memory unchanged. Guarded by the test `inline_fast_paths`.
    fn emit_inline_copy_on_write(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        arg_values: &[cranelift_codegen::ir::Value],
        sig: &Signature,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let [ptr] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "{} takes one pointer, got {} arguments",
                callee.link_name(),
                arg_values.len()
            )));
        };
        let ptr_type = builder.func.dfg.value_type(*ptr);
        let count_block = builder.create_block();
        let runtime_block = builder.create_block();
        let join_block = builder.create_block();
        builder.append_block_param(join_block, ptr_type);

        builder
            .ins()
            .brif(*ptr, count_block, &[], join_block, &[(*ptr).into()]);

        builder.switch_to_block(count_block);
        builder.seal_block(count_block);
        Self::branch_to_runtime_while_observed(builder, ctx, runtime_block)?;
        let shared = Self::emit_count_is_shared(builder, *ptr, cranelift_codegen::ir::types::I8);
        builder
            .ins()
            .brif(shared, runtime_block, &[], join_block, &[(*ptr).into()]);

        builder.switch_to_block(runtime_block);
        builder.seal_block(runtime_block);
        let copy = Self::call_pointer_runtime(builder, ctx, callee, *ptr, sig)?;
        builder.ins().jump(join_block, &[copy.into()]);

        builder.seal_block(join_block);
        builder.switch_to_block(join_block);
        Ok(builder.block_params(join_block)[0])
    }

    /// Checks inline that a writing method's receiver is held by the call
    /// alone: a null pointer and a count of 1 pass without the call. Every
    /// other count — shared, or the negative count of an immortal value —
    /// takes the call, which stops the program. In a build that keeps the
    /// runtime's checks, the call is also taken whenever the runtime's
    /// tracking state does not read off, so the heap guard still validates
    /// the receiver before the write.
    ///
    /// Placement exception: the runtime owns the receiver check; this copies its passing case
    /// because a call into the runtime library cannot be inlined. Runs got about 7% faster,
    /// with peak memory unchanged. Guarded by the test `inline_fast_paths`.
    fn emit_inline_receiver_unique(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        arg_values: &[cranelift_codegen::ir::Value],
        sig: &Signature,
    ) -> Result<(), CodegenError> {
        let [ptr] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "{} takes one pointer, got {} arguments",
                rt::RECEIVER_UNIQUE,
                arg_values.len()
            )));
        };
        let count_block = builder.create_block();
        let runtime_block = builder.create_block();
        let join_block = builder.create_block();

        builder.ins().brif(*ptr, count_block, &[], join_block, &[]);

        builder.switch_to_block(count_block);
        builder.seal_block(count_block);
        Self::branch_to_runtime_while_observed(builder, ctx, runtime_block)?;
        let shared = Self::emit_count_is_shared(builder, *ptr, cranelift_codegen::ir::types::I8);
        builder
            .ins()
            .brif(shared, runtime_block, &[], join_block, &[]);

        builder.switch_to_block(runtime_block);
        builder.seal_block(runtime_block);
        Self::call_void_pointer_runtime(builder, ctx, callee, *ptr, sig)?;
        builder.ins().jump(join_block, &[]);

        builder.seal_block(join_block);
        builder.switch_to_block(join_block);
        Ok(())
    }

    /// In a build that keeps the runtime's checks, branches to
    /// `runtime_block` while the runtime's tracking state does not read off,
    /// so the heap guard sees the block, and continues in a new current block
    /// otherwise. A build without the checks emits nothing.
    fn branch_to_runtime_while_observed(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        runtime_block: Block,
    ) -> Result<(), CodegenError> {
        match ctx.runtime_checks {
            RuntimeChecks::CompiledOut => return Ok(()),
            RuntimeChecks::Observable => {}
        }
        let tracking_off = Self::emit_tracking_is_off(builder, ctx)?;
        let unobserved_block = builder.create_block();
        builder
            .ins()
            .brif(tracking_off, unobserved_block, &[], runtime_block, &[]);
        builder.switch_to_block(unobserved_block);
        builder.seal_block(unobserved_block);
        Ok(())
    }

    /// Appends an element to a list without the call while the list has room
    /// for it: the element's bytes are stored into the next slot and the
    /// length is bumped. A null list, a full one, a slot wider than the
    /// element, and — in a build that keeps the runtime's checks — any push
    /// while the runtime is tracking take the call, which grows the buffer,
    /// zeroes a slot's spare bytes and lets the heap guard see the list.
    ///
    /// Placement exception: the runtime owns `miri_rt_list_push`; this copies the push into a
    /// list with room because a call into the runtime library cannot be inlined. Hot time at
    /// size S fell 2.07x on closures and 1.86x on sieve, with peak memory unchanged or lower.
    /// Guarded by the test `inline_fast_paths`.
    fn emit_inline_list_push(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        push: ListPush,
        sig: &Signature,
    ) -> Result<(), CodegenError> {
        let ptr_type = builder.func.dfg.value_type(push.list);
        let word = ptr_type.bytes() as i32;
        let header_block = builder.create_block();
        let store_block = builder.create_block();
        let runtime_block = builder.create_block();
        let join_block = builder.create_block();

        builder
            .ins()
            .brif(push.list, header_block, &[], runtime_block, &[]);
        builder.switch_to_block(header_block);
        builder.seal_block(header_block);
        Self::branch_to_runtime_while_observed(builder, ctx, runtime_block)?;
        let header = MemFlagsData::trusted();
        let len = load_trusted_header_word(builder, ptr_type, push.list, abi::LIST_LEN);
        let capacity = load_trusted_header_word(builder, ptr_type, push.list, abi::LIST_CAPACITY);
        let slot = load_trusted_header_word(builder, ptr_type, push.list, abi::LIST_SLOT_SIZE);
        let has_room = builder.ins().icmp(IntCC::UnsignedLessThan, len, capacity);
        let fills_slot = builder
            .ins()
            .icmp_imm_s(IntCC::Equal, slot, push.width.bytes() as i64);
        let fast = builder.ins().band(has_room, fills_slot);
        builder
            .ins()
            .brif(fast, store_block, &[], runtime_block, &[]);

        builder.switch_to_block(store_block);
        builder.seal_block(store_block);
        let data = load_trusted_header_word(builder, ptr_type, push.list, abi::LIST_DATA);
        let offset = builder.ins().imul_imm_s(len, push.width.bytes() as i64);
        let dest = builder.ins().iadd(data, offset);
        let element = builder
            .ins()
            .load(push.width, MemFlagsData::new(), push.element, 0);
        builder
            .ins()
            .store(MemFlagsData::trusted(), element, dest, 0);
        let grown = builder.ins().iadd_imm_s(len, 1);
        builder
            .ins()
            .store(header, grown, push.list, header_offset(abi::LIST_LEN, word));
        builder.ins().jump(join_block, &[]);

        builder.switch_to_block(runtime_block);
        builder.seal_block(runtime_block);
        let func_name = callee.link_name();
        let func_id = ctx
            .module
            .declare_function(&func_name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        builder
            .ins()
            .call(local_func, &[push.list, push.element, push.payload]);
        builder.ins().jump(join_block, &[]);

        builder.seal_block(join_block);
        builder.switch_to_block(join_block);
        Ok(())
    }

    /// Whether the count in the word before the payload at `ptr` is other than
    /// 1, as a value of `answer_type`.
    ///
    /// Placement exception: the runtime owns the shared-count rule; this copies it for the
    /// inline paths above, whose measurements it carries. Guarded by the test
    /// `inline_fast_paths`.
    fn emit_count_is_shared(
        builder: &mut FunctionBuilder,
        ptr: cranelift_codegen::ir::Value,
        answer_type: cranelift_codegen::ir::Type,
    ) -> cranelift_codegen::ir::Value {
        let ptr_type = builder.func.dfg.value_type(ptr);
        let count = builder.ins().load(
            ptr_type,
            MemFlagsData::trusted(),
            ptr,
            count_offset(ptr_type) as i32,
        );
        let shared = builder.ins().icmp_imm_s(IntCC::NotEqual, count, 1);
        if answer_type == cranelift_codegen::ir::types::I8 {
            shared
        } else {
            builder.ins().uextend(answer_type, shared)
        }
    }

    /// Calls the one-pointer runtime entry point `callee` on `ptr` and returns
    /// its answer.
    fn call_pointer_runtime(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        ptr: cranelift_codegen::ir::Value,
        sig: &Signature,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let func_name = callee.link_name();
        let func_id = ctx
            .module
            .declare_function(&func_name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(local_func, &[ptr]);
        Ok(builder.inst_results(call)[0])
    }

    /// Calls the one-pointer runtime entry point `callee`, which answers
    /// nothing, on `ptr`.
    fn call_void_pointer_runtime(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        callee: &Symbol,
        ptr: cranelift_codegen::ir::Value,
        sig: &Signature,
    ) -> Result<(), CodegenError> {
        let func_name = callee.link_name();
        let func_id = ctx
            .module
            .declare_function(&func_name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        builder.ins().call(local_func, &[ptr]);
        Ok(())
    }

    /// Indirect call through a closure pointer. Loads fn_ptr from
    /// `payload[0]`, passes env_ptr (= closure_ptr) ahead of the arguments,
    /// and invokes via `call_indirect`.
    fn dispatch_indirect_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        func: &Operand,
        call: &PreparedCall,
        destination: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let closure_ptr = Self::translate_operand(builder, ctx, func, locals, type_ctx, None)?;
        let function_word = header_offset(abi::CLOSURE_FUNCTION, ptr_type.bytes() as i32);
        let fn_ptr = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), closure_ptr, function_word);

        let call_conv = builder.func.signature.call_conv;
        let full_sig = call.signature(&[Passing::Word(ptr_type)], call_conv, ptr_type);
        let full_args = call.arguments(&[closure_ptr]);

        let sig_ref = builder.import_signature(full_sig);
        let inst = builder.ins().call_indirect(sig_ref, fn_ptr, &full_args);
        Self::land_call_result(builder, inst, &call.result, destination, locals)?;
        Ok(())
    }

    /// After `miri_rt_list_new_from_managed_array`: the runtime preset is
    /// `elem_drop_fn = miri_rt_list_decref_element`, which reads each element as
    /// a list. Every other element kind — a string, a collection, a class, a
    /// structural value — gets the decref its own kind names, so the per-element
    /// release dispatched on clear/remove/remove_at matches the element. Also
    /// registers the clone helper for Cloneable user classes and the order.
    fn apply_list_from_managed_overrides(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        literal: &ListLiteral,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ListLiteral { list_ptr, elem_ty } = *literal;
        Self::override_list_literal_drop_fn(builder, ctx, literal, type_ctx)?;
        let ptr_type = type_ctx.ptr_type;
        if let Some(addr) = FunctionTranslator::elem_clone_addr_for_kind(
            builder,
            ctx,
            &elem_ty.kind,
            type_ctx.facts,
            ptr_type,
        )? {
            FunctionTranslator::call_rt_list_set_elem_clone_fn(builder, ctx, list_ptr, addr)?;
        }
        FunctionTranslator::emit_element_order(
            builder,
            ctx,
            &elem_ty.kind,
            list_ptr,
            type_ctx,
            FunctionTranslator::LIST_ORDER_SETTERS,
        )?;
        Ok(())
    }

    /// The element type of a list built from an array literal.
    ///
    /// The list the call produces carries the element type the program asked
    /// for, so it comes first. The literal's own type is inferred from its
    /// elements and can leave an argument none of them fixes open — a
    /// lone `Result.Err(s)` is a `Result<T, String>` — which would name the
    /// shared release helper, blind to the payload. It answers only when the
    /// destination names no element.
    fn list_literal_element_type<'t>(
        dest_ty: &'t crate::ast::types::Type,
        args: &[Operand],
        type_ctx: &'t TypeCtx,
    ) -> Option<&'t crate::ast::types::Type> {
        let element_of = FunctionTranslator::collection_element_type;
        element_of(&dest_ty.kind).or_else(|| match args.first()? {
            Operand::Copy(p) | Operand::Move(p) if p.projection.is_empty() => {
                element_of(&type_ctx.local_types[p.local.0].kind)
            }
            Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => {
                None
            }
        })
    }

    /// Replace the runtime's list-shaped `elem_drop_fn` preset for any element
    /// that is not itself a list. Where the element's kind names no release
    /// helper, the drop function is cleared rather than left reading the
    /// element as a list: an element released through the wrong layout is
    /// freed at the wrong size, where one that is not released only leaks.
    fn override_list_literal_drop_fn(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        literal: &ListLiteral,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ListLiteral { list_ptr, elem_ty } = *literal;
        let shape = FunctionTranslator::classify_element_shape(&elem_ty.kind);
        let is_list = match shape {
            ElementShape::Builtin(BuiltinCollectionKind::List) => true,
            ElementShape::Builtin(
                BuiltinCollectionKind::Array
                | BuiltinCollectionKind::Set
                | BuiltinCollectionKind::Map,
            )
            | ElementShape::String
            | ElementShape::UserClass(_)
            | ElementShape::Other => false,
        };
        if is_list {
            return Ok(());
        }
        let ptr_type = type_ctx.ptr_type;
        // Route through `elem_decref_addr_for_kind` (not the shape-only helper):
        // a generic-class element (`Box<String>`) resolves to its
        // per-instantiation `miri.Box$String.$decref` thunk, and a structural
        // element to the thunk made for its structure.
        let addr = match FunctionTranslator::elem_decref_addr_for_kind(
            builder,
            ctx,
            &elem_ty.kind,
            ptr_type,
            type_ctx,
        )? {
            Some(addr) => addr,
            // Every managed element resolves a release address; a list literal
            // of one that does not would free nothing, or free it at the wrong
            // layout, so it is refused rather than compiled.
            None => {
                return Err(CodegenError::Internal(format!(
                    "a list literal of `{}` elements has no release function for them",
                    elem_ty
                )))
            }
        };
        FunctionTranslator::call_rt_list_set_elem_drop_fn(builder, ctx, list_ptr, addr)
    }

    /// After a call that built a list (`@allocates`): set `elem_drop_fn`,
    /// `elem_clone_fn` and the element order from the destination type's
    /// element annotation, since the call has no element operands to inspect.
    fn apply_list_new_init(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        maybe_result: Option<cranelift_codegen::ir::Value>,
        dest_ty: &crate::ast::types::Type,
        type_ctx: &TypeCtx,
        ptr_type: cranelift_codegen::ir::Type,
    ) -> Result<(), CodegenError> {
        let Some(list_ptr) = maybe_result else {
            return Ok(());
        };
        let Some(elem_ty) = FunctionTranslator::collection_element_type(&dest_ty.kind) else {
            return Ok(());
        };
        FunctionTranslator::emit_list_drop_fn_for_elem_kind(
            builder,
            ctx,
            &elem_ty.kind,
            list_ptr,
            type_ctx,
        )?;
        FunctionTranslator::emit_list_clone_fn_for_elem_kind(
            builder,
            ctx,
            &elem_ty.kind,
            list_ptr,
            ptr_type,
            type_ctx.facts,
        )?;
        FunctionTranslator::emit_element_order(
            builder,
            ctx,
            &elem_ty.kind,
            list_ptr,
            type_ctx,
            FunctionTranslator::LIST_ORDER_SETTERS,
        )?;
        Ok(())
    }

    /// Translate `TerminatorKind::VirtualCall`: load fn-ptr from receiver's
    /// vtable slot and invoke via `call_indirect`. Scalar `out` params use the
    /// same copy-in/copy-out stack-slot ABI as direct `Call`.
    #[allow(clippy::too_many_arguments)]
    fn translate_virtual_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        vtable_slot: usize,
        args: &[Operand],
        arg_modes: &[ArgMode],
        destination: &Place,
        target: Option<&BasicBlock>,
        locals: &HashMap<Local, Variable>,
        blocks: &HashMap<BasicBlock, Block>,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let operands = CallOperands {
            callee: None,
            args,
            arg_modes,
            destination,
        };
        let prepared = Self::prepare_call(builder, ctx, &operands, locals, type_ctx)?;
        let receiver = prepared.values.first().copied().ok_or_else(|| {
            CodegenError::Internal("a virtual call carries no receiver".to_string())
        })?;

        let fn_ptr = Self::load_vtable_fn_ptr(builder, receiver, vtable_slot, ptr_type);
        let sig = prepared.signature(&[], builder.func.signature.call_conv, ptr_type);
        let sig_ref = builder.import_signature(sig);
        let call = builder
            .ins()
            .call_indirect(sig_ref, fn_ptr, &prepared.arguments(&[]));

        Self::land_call_result(builder, call, &prepared.result, destination, locals)?;
        Self::writeback_out_arg_slots(builder, &prepared.out_slots, locals, type_ctx, ptr_type);
        if let Some(t) = target {
            builder.ins().jump(blocks[t], &[]);
        }
        Ok(())
    }

    /// Load `vtable[slot]` from the receiver. Layout: receiver[0] = vtable ptr,
    /// then `vtable[slot * ptr_size]` holds the resolved function pointer.
    fn load_vtable_fn_ptr(
        builder: &mut FunctionBuilder,
        receiver_ptr: cranelift_codegen::ir::Value,
        vtable_slot: usize,
        ptr_type: cranelift_codegen::ir::Type,
    ) -> cranelift_codegen::ir::Value {
        let vtable_ptr = builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), receiver_ptr, 0);
        let slot_offset = (vtable_slot as i32) * ptr_type.bytes() as i32;
        builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), vtable_ptr, slot_offset)
    }

    /// Land what `call` returned in `destination`, as `result` says it comes
    /// back: a word becomes the destination local's value, and each member
    /// of a value held as its bytes is stored at its offset in the
    /// destination's bytes. A void result, or one written through a return
    /// slot, comes back in no register. Answers the word, when there is one;
    /// a call signed to return one that returns none is refused.
    fn land_call_result(
        builder: &mut FunctionBuilder,
        call: cranelift_codegen::ir::Inst,
        result: &CallResult,
        destination: &Place,
        locals: &HashMap<Local, Variable>,
    ) -> Result<Option<cranelift_codegen::ir::Value>, CodegenError> {
        match result.returning {
            Returning::Nothing | Returning::ThroughSlot => Ok(None),
            Returning::Word(_) => {
                let word = builder.inst_results(call).first().copied().ok_or_else(|| {
                    CodegenError::Internal(format!(
                        "the call into `{destination}` is signed to return a word, but \
                         returned none"
                    ))
                })?;
                Self::define_call_destination(builder, locals, destination, word)?;
                Ok(Some(word))
            }
            Returning::Lanes(lanes) => {
                let address = result.address.ok_or_else(|| {
                    CodegenError::Internal(format!(
                        "the call into `{destination}` returns a value held as its bytes, \
                         but its destination has no address"
                    ))
                })?;
                let values = builder.inst_results(call).to_vec();
                store_lanes(builder, &lanes, &values, address)?;
                Ok(None)
            }
        }
    }

    /// Resolve the `TypeKind` of a place after following its projections.
    ///
    /// For an unprojected local, returns the local's type kind directly. A
    /// `Field(i)` projection on a struct or class reads the field's type at
    /// the instance's own type arguments through [`TypeFacts::field_types`],
    /// so callers like `emit_type_drop` receive the kind the field actually
    /// stores (e.g. `List([int])`) instead of the container's kind.
    ///
    /// [`TypeFacts::field_types`]: crate::mir::type_facts::TypeFacts::field_types
    pub(crate) fn resolve_projected_type_kind(
        place: &Place,
        type_ctx: &TypeCtx,
    ) -> Result<TypeKind, CodegenError> {
        let mut walk = ProjectedKind::new(place, type_ctx);
        for proj in &place.projection {
            walk.step(proj, type_ctx)?;
        }
        Ok(walk.kind)
    }

    /// The kind of field `idx` of a value of kind `container`.
    ///
    /// A declared type answers from its fields, and a tuple from the element
    /// type it spells. A following projection is laid out by this answer:
    /// read as the tuple instead, a struct field of a tuple element (`p.0.n`)
    /// would load at the tuple's own field offset. An optional's one field is
    /// its payload, so a release or a following projection through it sees
    /// the payload's own type — the difference between opening a box and
    /// reading a nullable pointer as itself. The rest — a result's payload —
    /// have no declared field to read, and resolve to `Error`: their reader
    /// loads at the width of the binding it fills.
    ///
    /// A closure's captures are read only where its body opens its
    /// environment, so a field projection on a closure is a lowering
    /// invariant broken and is reported.
    fn projected_field_kind(
        container: &TypeKind,
        idx: usize,
        place: &Place,
        type_ctx: &TypeCtx,
    ) -> Result<TypeKind, CodegenError> {
        match container {
            TypeKind::Custom(name, type_args) => {
                Self::declared_field_kind(name, type_args.as_deref(), idx, type_ctx)
            }
            TypeKind::Function(_) => Err(CodegenError::Internal(format!(
                "`{place}` reads capture {idx} of a closure through a field projection; a \
                 closure's environment is read only where its body opens it"
            ))),
            TypeKind::Tuple(elements) => Ok(elements
                .get(idx)
                .and_then(argument_type)
                .map(|ty| ty.kind.clone())
                .unwrap_or(TypeKind::Error)),
            TypeKind::Option(payload) => Ok(payload.kind.clone()),
            TypeKind::Int
            | TypeKind::I8
            | TypeKind::I16
            | TypeKind::I32
            | TypeKind::I64
            | TypeKind::I128
            | TypeKind::U8
            | TypeKind::U16
            | TypeKind::U32
            | TypeKind::U64
            | TypeKind::U128
            | TypeKind::Float
            | TypeKind::F16
            | TypeKind::F32
            | TypeKind::F64
            | TypeKind::String
            | TypeKind::Boolean
            | TypeKind::Identifier
            | TypeKind::RawPtr
            | TypeKind::List(_)
            | TypeKind::Array(_, _)
            | TypeKind::Map(_, _)
            | TypeKind::Set(_)
            | TypeKind::Result(_, _)
            | TypeKind::Future(_)
            | TypeKind::Generic(_, _)
            | TypeKind::OneOf(_)
            | TypeKind::Meta(_)
            | TypeKind::Void
            | TypeKind::Error
            | TypeKind::Linear(_) => Ok(TypeKind::Error),
        }
    }

    /// The kind of field `idx` of the declared type `name`, read at the type
    /// arguments the value carries.
    ///
    /// A struct and a class both read their field at the instance's arguments:
    /// `value T` at a scalar stores at that scalar's width, and `items List<T>`
    /// at `String` holds managed elements, so a store through the field
    /// releases what it replaces. An inherited field is read at the type the
    /// `extends` chain binds it to.
    ///
    /// An enum reaches its payload by matching, not by field index, and its
    /// reader loads at the width of the binding it fills; a name declaring no
    /// fields at all answers the same way, with `Error`. A field index past the
    /// fields a struct or class stores means MIR and the definition disagree
    /// about the type, and is reported rather than read at a guessed width.
    fn declared_field_kind(
        name: &str,
        type_args: Option<&TypeArguments>,
        idx: usize,
        type_ctx: &TypeCtx,
    ) -> Result<TypeKind, CodegenError> {
        let Some(fields) = type_ctx.facts.field_types(name, type_args) else {
            return Ok(TypeKind::Error);
        };
        fields.get(idx).map(|ty| ty.kind.clone()).ok_or_else(|| {
            CodegenError::Internal(format!(
                "field {idx} is projected from `{name}`, which stores {} fields",
                fields.len()
            ))
        })
    }

    /// Resolves the element type of a collection kind, returning an owned
    /// clone of the TypeKind. Uses the same logic as other resolvers (see
    /// predicates.rs) to ensure consistency across all element-type resolution.
    /// Element kind of `collection_kind`, or `TypeKind::Error` when it is not a
    /// collection or its element kind cannot be read.
    ///
    /// Delegates to the single element-type resolver rather than matching over
    /// collection kinds again: this walker and the address walker disagreeing
    /// about what an index projection yields is what silently corrupted indexed
    /// writes, so there is one home for that answer and this is a view onto it.
    /// `Error` is the fail-closed choice — it carries no width a store could be
    /// emitted against, where a plausible-looking kind would write the wrong
    /// number of bytes.
    fn extract_collection_elem_type_kind(collection_kind: &TypeKind) -> TypeKind {
        Self::resolve_collection_elem_type_kind_impl(collection_kind)
            .cloned()
            .unwrap_or(TypeKind::Error)
    }
}

/// The kind [`FunctionTranslator::resolve_projected_type_kind`] gives each
/// prefix of a place, advanced one projection at a time. A walk over a place's
/// projections that needs the type at every depth steps this along with it,
/// rather than re-resolving each prefix from the root.
pub(crate) struct ProjectedKind<'p> {
    place: &'p Place,
    pub(crate) kind: TypeKind,
    /// A `Deref` ends the resolution: what lies behind it keeps the kind of
    /// the pointer's own place.
    stopped: bool,
}

impl<'p> ProjectedKind<'p> {
    pub(crate) fn new(place: &'p Place, type_ctx: &TypeCtx) -> Self {
        ProjectedKind {
            place,
            kind: type_ctx.local_types[place.local.0].kind.clone(),
            stopped: false,
        }
    }

    /// Applies one more projection of the place and returns the kind reached.
    pub(crate) fn step(
        &mut self,
        proj: &PlaceElem,
        type_ctx: &TypeCtx,
    ) -> Result<&TypeKind, CodegenError> {
        if !self.stopped {
            match proj {
                PlaceElem::Field(idx) => {
                    self.kind = FunctionTranslator::projected_field_kind(
                        &self.kind, *idx, self.place, type_ctx,
                    )?;
                }
                PlaceElem::Index(_, _) => {
                    self.kind = FunctionTranslator::extract_collection_elem_type_kind(&self.kind);
                }
                PlaceElem::Deref => self.stopped = true,
            }
        }
        Ok(&self.kind)
    }
}

/// The internal error for the `out` argument `arg`, at `position`, that is
/// neither a whole local, passed as a slot read back after the call, nor a
/// place the backend hands over by address. Passing its value instead would
/// let the callee's write land in a copy the caller never reads.
fn unpassed_out_argument(position: usize, arg: &Operand) -> CodegenError {
    CodegenError::Internal(format!(
        "`out` argument {position}, `{arg}`, is neither a whole local nor a place passed by \
         its address"
    ))
}
