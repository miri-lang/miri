// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Counting what a value held as its bytes holds.
//!
//! Such a value has no count of its own: a copy of it retains, and its end
//! releases, each counted word its [`ReleasePlan::Inline`] lists, in place. A
//! word is a member only while every optional around it is present, and a null
//! one (an absent optional held as a pointer, a member moved out) names no
//! block.
//!
//! A value whose members may lead back to another of its type — a struct
//! holding a list of itself — is released through the release thunk of its
//! type instead, which is what ends the emission and bounds the stack its
//! release takes.

use crate::ast::type_arguments::type_arguments;
use crate::ast::types::{Type, TypeKind};
use crate::codegen::cranelift::collection_header::{count_offset, emit_count_is_immortal};
use crate::codegen::cranelift::statics::StaticData;
use crate::codegen::cranelift::translator::{
    empty_module_ctx, FunctionTranslator, LayoutCtx, ModuleCtx,
};
use crate::codegen::cranelift::value_locals::{copy_value, load_at};
use crate::error::CodegenError;
use crate::mir::symbol::{Symbol, ThunkKind};
use crate::mir::type_facts::{
    release_plan, slot_release, DropPlan, InlineMember, ReleasePlan, SlotRelease, TypeFacts,
    UnresolvedArgument,
};
use crate::runtime_fns::rt;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Signature, Value};
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectModule;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Where a value held as its bytes starts: an address, and the distance from
/// it.
pub(crate) type MembersAt = (Value, i32);

/// What a thunk over a slot does with the value held there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberThunk {
    /// Retains what the slot holds, as a copy of it does.
    Retain,
    /// Releases what the slot holds, as its end does.
    Release,
}

impl MemberThunk {
    /// The thunk a container names for this.
    pub(crate) fn kind(self) -> ThunkKind {
        match self {
            MemberThunk::Retain => ThunkKind::Clone,
            MemberThunk::Release => ThunkKind::Decref,
        }
    }
}

/// The type a member thunk is generated for, and the parameters it is read at.
#[derive(Clone, Copy)]
pub(crate) struct ThunkType<'a> {
    pub(crate) kind: &'a TypeKind,
    pub(crate) open_params: &'a HashSet<String>,
    pub(crate) bound_params: &'a HashSet<String>,
}

impl FunctionTranslator<'_> {
    /// Retain each counted member of the value of `kind` held as its bytes at
    /// `at`, as a copy of it does.
    pub(crate) fn emit_members_retain(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        at: MembersAt,
        kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let members = counted_members(kind, layout_ctx)?;
        let ptr_type = layout_ctx.ptr_type;
        Self::emit_for_each_member(builder, at, &members, ptr_type, |builder, _, block| {
            Self::emit_incref_value(builder, ctx, block, ptr_type)
        })
    }

    /// Release each counted member of the value of `kind` held as its bytes
    /// at `at`, as its end does.
    pub(crate) fn emit_members_release(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        (base, offset): MembersAt,
        kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        match Self::recursive_release(kind, layout_ctx)? {
            Some(_) => {
                let release = Self::element_release(kind, layout_ctx)?.ok_or_else(|| {
                    CodegenError::Internal(format!(
                        "a `{kind}` whose release may reach another has no release thunk"
                    ))
                })?;
                let slot = builder.ins().iadd_imm_s(base, i64::from(offset));
                Self::call_callback(builder, ctx, &release, &[slot], layout_ctx.ptr_type)
            }
            None => Self::emit_listed_release(builder, ctx, (base, offset), kind, layout_ctx),
        }
    }

    /// Release each counted member of the value of `kind` at `at` here,
    /// whatever its members may lead back to.
    fn emit_listed_release(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        at: MembersAt,
        kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let members = counted_members(kind, layout_ctx)?;
        let ptr_type = layout_ctx.ptr_type;
        Self::emit_for_each_member(builder, at, &members, ptr_type, |builder, ty, block| {
            Self::emit_decref_value(builder, ctx, &ty.kind, block, layout_ctx)
        })
    }

    /// The drop plan of a declared type held as its bytes whose members may
    /// lead back to another value of it, with the thunk dropping a block of
    /// it; `None` for any other type, whose release ends where its members do.
    fn recursive_release<'f>(
        kind: &TypeKind,
        layout_ctx: LayoutCtx<'f>,
    ) -> Result<Option<(Symbol, &'f DropPlan)>, CodegenError> {
        let resolved =
            crate::mir::option_layout::resolve_alias(kind, layout_ctx.facts.definitions());
        let kind = resolved.as_ref().map_or(kind, |target| &target.kind);
        let TypeKind::Custom(name, args) = kind else {
            return Ok(None);
        };
        let thunk = Self::drop_thunk(name, args.as_deref(), layout_ctx)?;
        let arguments = thunk.per_instantiation();
        let plan = layout_ctx.facts.drop_plan(name, arguments.as_deref());
        let symbol = Symbol::type_thunk(ThunkKind::Drop, name, arguments.iter().flatten());
        Ok(plan
            .filter(|plan| plan.may_recurse)
            .map(|plan| (symbol, plan)))
    }

    /// Run `count` on the block each of `members` names in the value at `at`,
    /// behind the presence tags around it. Members around which the same
    /// optionals sit share one test of them.
    fn emit_for_each_member(
        builder: &mut FunctionBuilder,
        (base, offset): MembersAt,
        members: &[InlineMember],
        ptr_type: cl_types::Type,
        mut count: impl FnMut(&mut FunctionBuilder, &Type, Value) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let placed = |at: u32| {
            i32::try_from(at)
                .ok()
                .and_then(|at| offset.checked_add(at))
                .ok_or_else(|| {
                    CodegenError::Internal(format!("a member at offset {at} is past any value"))
                })
        };
        for group in members.chunk_by(|one, next| one.present_when == next.present_when) {
            let tags = group.first().map_or(&[][..], |member| &member.present_when);
            let absent = (!tags.is_empty()).then(|| builder.create_block());
            for tag in tags {
                let Some(absent) = absent else { break };
                let set = load_at(builder, cl_types::I8, base, placed(*tag)?);
                let present = builder.create_block();
                builder.ins().brif(set, present, &[], absent, &[]);
                builder.switch_to_block(present);
                builder.seal_block(present);
            }
            for member in group {
                let block = load_at(builder, ptr_type, base, placed(member.offset)?);
                count(builder, &member.ty, block)?;
            }
            if let Some(absent) = absent {
                builder.ins().jump(absent, &[]);
                builder.switch_to_block(absent);
                builder.seal_block(absent);
            }
        }
        Ok(())
    }

    /// Retain the block `ptr` names: one more in its count, unless the
    /// pointer is null or the block immortal.
    pub(crate) fn emit_incref_value(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ptr: Value,
        ptr_type: cl_types::Type,
    ) -> Result<(), CodegenError> {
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

    /// Generate the retain and the release thunk of the declared type
    /// `type_name` at `args` when a value of it is held as its bytes with
    /// counted members, and answer whether it is. A container of such values
    /// names the two in its callback words.
    pub(crate) fn generate_declared_member_thunks(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        (type_name, args): (&str, Option<&[Type]>),
        facts: &TypeFacts,
    ) -> Result<bool, CodegenError> {
        let open_params = facts.thunk_open_parameters(type_name, args);
        let kind = TypeKind::Custom(
            type_name.to_string(),
            args.map(|args| type_arguments(args.iter().cloned())),
        );
        match slot_release(&kind, facts.layout_scope().opening(&open_params)) {
            SlotRelease::Members => {}
            SlotRelease::Word | SlotRelease::Nothing => return Ok(false),
        }
        let no_bound_params = HashSet::new();
        let of = ThunkType {
            kind: &kind,
            open_params: &open_params,
            bound_params: &no_bound_params,
        };
        for thunk in [MemberThunk::Retain, MemberThunk::Release] {
            let symbol = Symbol::type_thunk(thunk.kind(), type_name, args.unwrap_or_default());
            Self::generate_member_thunk(module, ctx, isa, (thunk, &symbol), of, facts)?;
        }
        Ok(true)
    }

    /// Generate `thunk` of the type `of` names under `symbol`: a function
    /// handed the address of a slot, which retains or releases what the slot
    /// holds.
    pub(crate) fn generate_member_thunk(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        isa: &Arc<dyn TargetIsa>,
        (thunk, symbol): (MemberThunk, &Symbol),
        of: ThunkType<'_>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let name = symbol.link_name();
        let mut sig = Signature::new(isa.default_call_conv());
        sig.params.push(AbiParam::new(isa.pointer_type()));
        let func_id = module
            .declare_function(&name, Linkage::Export, &sig)
            .map_err(|e| CodegenError::declare_function(name.clone(), e.to_string()))?;
        ctx.func = cranelift_codegen::ir::Function::with_name_signature(
            cranelift_codegen::ir::UserFuncName::user(0, func_id.as_u32()),
            sig,
        );
        let mut builder_ctx = FunctionBuilderContext::new();
        Self::emit_member_thunk_body(module, ctx, &mut builder_ctx, thunk, of, facts)?;
        crate::codegen::cranelift::define_function(module, func_id, ctx)
            .map_err(|e| CodegenError::define_function(name, e.to_string()))?;
        ctx.clear();
        Ok(())
    }

    fn emit_member_thunk_body(
        module: &mut ObjectModule,
        ctx: &mut cranelift_codegen::Context,
        builder_ctx: &mut FunctionBuilderContext,
        thunk: MemberThunk,
        of: ThunkType<'_>,
        facts: &TypeFacts,
    ) -> Result<(), CodegenError> {
        let ptr_type = module.isa().pointer_type();
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);
        builder.switch_to_block(entry_block);
        builder.seal_block(entry_block);
        let slot = builder.block_params(entry_block)[0];

        let mut statics = StaticData::default();
        let empty_kernel_registry = HashMap::new();
        let mut module_ctx = empty_module_ctx(module, &mut statics, &empty_kernel_registry);
        let layout_ctx = LayoutCtx {
            facts,
            ptr_type,
            open_params: of.open_params,
            bound_params: of.bound_params,
            body: None,
        };
        match thunk {
            MemberThunk::Retain => Self::emit_members_retain(
                &mut builder,
                &mut module_ctx,
                (slot, 0),
                of.kind,
                layout_ctx,
            )?,
            MemberThunk::Release => Self::emit_release_of_slot(
                &mut builder,
                &mut module_ctx,
                slot,
                of.kind,
                layout_ctx,
            )?,
        }
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize(module.isa().frontend_config());
        Ok(())
    }

    /// The body of a release thunk: what the slot holds is released in
    /// place, or, where a release may nest as deep as the data, bounded.
    ///
    /// Past the depth limit the value is moved into a block of its own, which
    /// the runtime's worklist drops through the type's drop thunk once the
    /// release has unwound: the slot itself is gone by then, freed with the
    /// container that held it.
    fn emit_release_of_slot(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        slot: Value,
        kind: &TypeKind,
        layout_ctx: LayoutCtx,
    ) -> Result<(), CodegenError> {
        let ptr_type = layout_ctx.ptr_type;
        match slot_release(kind, layout_ctx.layout_scope()) {
            SlotRelease::Members => {}
            SlotRelease::Word | SlotRelease::Nothing => {
                return Self::emit_slot_release(builder, ctx, (slot, 0), kind, layout_ctx)
            }
        }
        let Some((drop_thunk, _)) = Self::recursive_release(kind, layout_ctx)? else {
            return Self::emit_listed_release(builder, ctx, (slot, 0), kind, layout_ctx);
        };
        let layout = layout_ctx.value_layout(kind).ok_or_else(|| {
            CodegenError::Internal(format!(
                "`{kind}` is released as the bytes it is not held as"
            ))
        })?;
        Self::emit_bounded_release(
            builder,
            ctx,
            ptr_type,
            |builder, ctx| {
                let word = ptr_type.bytes() as i32;
                let block =
                    Self::alloc_aggregate_payload(builder, ctx, ptr_type, word, layout.size)?;
                copy_value(builder, slot, block, &layout);
                let drop_fn = Self::drop_thunk_addr(builder, ctx, &drop_thunk, ptr_type)?;
                Ok((block, drop_fn))
            },
            |builder, ctx| Self::emit_listed_release(builder, ctx, (slot, 0), kind, layout_ctx),
        )
    }
}

/// The counted words among the bytes of a value of `kind`, as its release
/// plan lists them.
fn counted_members(
    kind: &TypeKind,
    layout_ctx: LayoutCtx,
) -> Result<Vec<InlineMember>, CodegenError> {
    let plan = release_plan(kind, layout_ctx.layout_scope())
        .map_err(|UnresolvedArgument(message)| CodegenError::Internal(message))?;
    match plan {
        ReleasePlan::Inline { members } => Ok(members),
        ReleasePlan::Map { .. }
        | ReleasePlan::Set
        | ReleasePlan::List { .. }
        | ReleasePlan::Array { .. }
        | ReleasePlan::Tuple { .. }
        | ReleasePlan::Optional { .. }
        | ReleasePlan::String
        | ReleasePlan::Named { .. }
        | ReleasePlan::Closure
        | ReleasePlan::Block => Err(CodegenError::Internal(format!(
            "`{kind}` is counted member by member, but is held as one block"
        ))),
    }
}
