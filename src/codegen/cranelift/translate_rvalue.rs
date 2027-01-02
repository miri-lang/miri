// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::abi::layout as abi;
use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::ast::type_arguments::TypeArguments;
use crate::ast::types::TypeKind;
use crate::codegen::cranelift::atomics::AtomicOperands;
use crate::codegen::cranelift::collection_header::{
    capture_slot_type, closure_payload_offset, header_offset,
};
use crate::codegen::cranelift::constant_tables;
use crate::codegen::cranelift::layout::machine_type;
use crate::codegen::cranelift::translator::{CallSite, FunctionTranslator, ModuleCtx, TypeCtx};
use crate::codegen::cranelift::types::translate_type;
use crate::codegen::cranelift::value_abi::{
    function_type_signature, miri_signature, Passing, Returning,
};
use crate::codegen::cranelift::value_locals::{clear_value, copy_value, zero_scalar};
use crate::error::CodegenError;
use crate::mir::dispatch::VtableInstance;
use crate::mir::symbol::{StringLiteralPart, Symbol, ThunkKind};
use crate::mir::type_facts::payload_layout::{
    aggregate_layout, boxed_optional_layout, class_payload_layout, enum_payload_field_kind,
    enum_payload_layout, EnumLayout, Member, PayloadLayout, CLASS_WORD_OFFSET,
};
use crate::mir::type_facts::{
    CaptureHeld, CaptureSlot, ClosureEnv, FieldRepr, LayoutShape, ScalarKind, TypeDefinition,
    ValueLayout,
};
use crate::mir::{
    fitting_operator, AggregateKind, BinOp, Constant, FilledFields, FunctionConstant, Local,
    MathIntrinsic, Operand, Place, Rvalue, UnOp,
};
use crate::runtime_fns::rt;
use cranelift_codegen::ir::{
    condcodes::{FloatCC, IntCC},
    types as cl_types, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, TrapCode, Value,
};
use cranelift_codegen::ir::{AbiParam, Signature};
use cranelift_frontend::{FunctionBuilder, Variable};
use cranelift_module::{Linkage, Module};
use std::collections::HashMap;

/// User trap code raised on heap allocation failure (the runtime returning null).
///
/// Built via `TrapCode::unwrap_user`, a `const fn` whose invalid-code branch
/// fails to compile rather than panic at run time — so this constant is
/// evaluated entirely at compile time.
const OOM_TRAP_CODE: TrapCode = TrapCode::unwrap_user(2);

impl<'a> FunctionTranslator<'a> {
    fn emit_libm_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        func_name: &str,
        ty: cl_types::Type,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        let mut sig = Signature::new(builder.func.signature.call_conv);
        for _ in arg_values {
            sig.params.push(AbiParam::new(ty));
        }
        sig.returns.push(AbiParam::new(ty));

        let func_id = ctx
            .module
            .declare_function(func_name, Linkage::Import, &sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(local_func, arg_values);
        Ok(builder.inst_results(call)[0])
    }

    /// Check that an offset fits into i32 for memory operations. Returns error if the
    /// offset exceeds i32::MAX, preventing silent truncation of large aggregate layouts
    /// (>2 GiB).
    fn store_offset_i32(offset: i64) -> Result<i32, CodegenError> {
        i32::try_from(offset).map_err(|_| {
            CodegenError::Internal("aggregate layout exceeds 2 GiB addressable space".to_string())
        })
    }

    /// Translate a MIR rvalue to a Cranelift value.
    ///
    /// When `expected_ty` is Some, it is passed to operand translation for
    /// Rvalue::Use to resolve enum/Option field load widths.
    pub(crate) fn translate_rvalue(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        rvalue: &Rvalue,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;

        match rvalue {
            Rvalue::Use(operand) => {
                Self::translate_operand(builder, ctx, operand, locals, type_ctx, expected_ty)
            }

            Rvalue::BinaryOp(op, lhs, rhs) => {
                Self::translate_binary_op(builder, ctx, *op, lhs, rhs, locals, type_ctx)
            }

            Rvalue::UnaryOp(op, operand) => {
                let val = Self::translate_operand(builder, ctx, operand, locals, type_ctx, None)?;
                if *op == UnOp::Neg && !builder.func.dfg.value_type(val).is_float() {
                    let is_unsigned = Self::operand_is_unsigned(operand, type_ctx)?;
                    return Self::emit_checked_negate(builder, ctx, val, is_unsigned);
                }
                Self::translate_unop(builder, *op, val)
            }

            Rvalue::Ref(place) => Self::translate_ref(builder, ctx, place, locals, type_ctx),

            Rvalue::Aggregate(kind, operands) => Self::translate_aggregate(
                builder,
                ctx,
                kind,
                operands,
                locals,
                type_ctx,
                expected_ty,
            ),

            Rvalue::Cast(operand, ty) => {
                let value = Self::translate_operand(builder, ctx, operand, locals, type_ctx, None)?;
                let dest_ty = translate_type(ty, ptr_type);
                let src_ty = builder.func.dfg.value_type(value);
                // Signedness follows the integer side of the cast: the source for
                // int→float and int→int (so a `u32` zero-extends and converts as
                // unsigned), the destination for float→int. Keying off the
                // destination alone wrongly treats a `u32` with its top bit set as
                // a negative value when converting to float.
                // The projected kind, because a field or element read has the
                // type of what it reaches: judging by the base local reports a
                // class or a list, which is not an integer at all, and the cast
                // then falls back to signed and widens `200` in a `u8` to `-56`.
                let src_kind = Self::operand_projected_kind(operand, type_ctx)?;
                let is_unsigned = if Self::is_integer_kind(&src_kind) {
                    Self::is_unsigned_type_kind(&src_kind)
                } else {
                    Self::is_unsigned_type_kind(&ty.kind)
                };

                if Self::is_int128_float_pair(src_ty, dest_ty) {
                    Self::emit_int128_float_cast(builder, ctx, value, dest_ty, is_unsigned)
                } else {
                    Self::cast_value_with_sign(builder, value, src_ty, dest_ty, is_unsigned)
                }
            }

            Rvalue::Len(place) => Self::translate_len(builder, ctx, place, locals, type_ctx),

            Rvalue::SameClass(left, right) => {
                Self::translate_same_class(builder, ctx, (left, right), locals, type_ctx)
            }

            Rvalue::GpuIntrinsic(_intrinsic) => Err(CodegenError::Internal(
                "GPU intrinsics not supported in CPU backend".to_string(),
            )),

            Rvalue::MathIntrinsic(intrinsic, args) => {
                Self::translate_math_rvalue(builder, ctx, *intrinsic, args, locals, type_ctx)
            }

            Rvalue::AtomicOp {
                op,
                element,
                value,
                compare_expected,
            } => {
                let operands = AtomicOperands {
                    element,
                    value,
                    expected: compare_expected.as_deref(),
                };
                Self::translate_atomic_op(builder, ctx, *op, operands, locals, type_ctx)
            }

            Rvalue::ConstantTable(table) => {
                Self::translate_constant_table(builder, ctx, table, ptr_type)
            }
        }
    }

    /// The address of `place`. A value held as its bytes already lives at one —
    /// in a value local, or inline in its holder, where a read of it yields
    /// that address; anything else is read and spilled to a stack slot.
    fn translate_ref(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        if let Some((address, _)) = Self::value_place_address(builder, place, locals, type_ctx)? {
            return Ok(address);
        }
        let value = Self::read_place(builder, ctx, place, locals, type_ctx, None)?;
        if Self::operand_held_layout(&Operand::Copy(place.clone()), type_ctx)?.is_some() {
            return Ok(value);
        }
        let val_ty = builder.func.dfg.value_type(value);
        let size = val_ty.bytes();
        let align = size; // Simplification for scalars
        let slot_data = StackSlotData::new(StackSlotKind::ExplicitSlot, size, align as u8);
        let slot = builder.create_sized_stack_slot(slot_data);
        let addr = builder.ins().stack_addr(type_ctx.ptr_type, slot, 0);
        builder.ins().store(MemFlagsData::new(), value, addr, 0);
        Ok(addr)
    }

    /// Translate an `Rvalue::BinaryOp` to a Cranelift value, taking the
    /// structural-equality path for tuples / structs and falling back to
    /// `translate_binop` for primitive ops.
    fn translate_binary_op(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            if let Some(equal) =
                Self::try_optional_equality(builder, ctx, (lhs, rhs), locals, type_ctx)?
            {
                return Ok(Self::negate_unless_equality(builder, op, equal));
            }
        }
        // A whole tuple or struct never reaches here: only a projected read
        // does, and a `Copy(t.0)` is a field load even though
        // `operand_type_kind` reports the base local's tuple type.
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && Self::operand_has_no_projection(lhs)
            && Self::operand_has_no_projection(rhs)
        {
            Self::refuse_aggregate_equality(lhs, type_ctx)?;
        }

        let lhs_val = Self::translate_operand(builder, ctx, lhs, locals, type_ctx, None)?;
        let rhs_val = Self::translate_operand(builder, ctx, rhs, locals, type_ctx, None)?;
        let lhs_unsigned = Self::operand_is_unsigned(lhs, type_ctx)?;
        let rhs_unsigned = Self::operand_is_unsigned(rhs, type_ctx)?;
        let is_comparison = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        );
        let both_integers = builder.func.dfg.value_type(lhs_val).is_int()
            && builder.func.dfg.value_type(rhs_val).is_int();
        if is_comparison && both_integers && lhs_unsigned != rhs_unsigned {
            return Ok(Self::compare_across_signedness(
                builder,
                op,
                (lhs_val, lhs_unsigned),
                (rhs_val, rhs_unsigned),
            ));
        }
        Self::translate_binop(
            builder,
            ctx,
            op,
            lhs_val,
            rhs_val,
            lhs_unsigned || rhs_unsigned,
        )
    }

    /// `equal`, or its negation when `op` is `!=`.
    fn negate_unless_equality(builder: &mut FunctionBuilder, op: BinOp, equal: Value) -> Value {
        if op == BinOp::Ne {
            let one = builder.ins().iconst(cranelift_codegen::ir::types::I8, 1);
            builder.ins().bxor(equal, one)
        } else {
            equal
        }
    }

    /// Whether two operands are equal when either reads an optional held as
    /// its bytes: against the absent value, its tag is zero; against another
    /// such optional, the tags agree and so do the payloads of present ones.
    /// `None` when neither operand reads one.
    fn try_optional_equality(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        (lhs, rhs): (&Operand, &Operand),
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Option<Value>, CodegenError> {
        let is_absent = crate::codegen::cranelift::inline_optionals::is_absent;
        let (held, other) = if is_absent(rhs) {
            (lhs, rhs)
        } else {
            (rhs, lhs)
        };
        if is_absent(other) {
            let Some(tag) = Self::inline_optional_tag(builder, ctx, held, locals, type_ctx)? else {
                return Ok(None);
            };
            return Ok(Some(builder.ins().icmp_imm_s(IntCC::Equal, tag, 0)));
        }
        let kind = Self::operand_projected_kind(lhs, type_ctx)?;
        let Some(layout) = type_ctx
            .value_layout(&kind)
            .filter(|layout| layout.is_optional())
        else {
            return Ok(None);
        };
        let lhs = Self::value_operand_address(builder, ctx, lhs, locals, type_ctx, None)?;
        let rhs = Self::value_operand_address(builder, ctx, rhs, locals, type_ctx, None)?;
        Self::held_value_equality(builder, lhs, rhs, &layout, 0).map(Some)
    }

    /// Compare an unsigned and a signed integer by the numbers they hold:
    /// `u64::MAX > -1` is true, where comparing their bits either way is not.
    ///
    /// Each operand is widened to 128 bits by its own signedness. Where the
    /// unsigned one is narrower than that, both values fit a signed 128-bit
    /// integer and are compared there. A 128-bit unsigned operand does not
    /// fit, but then a negative signed operand is below it whatever it holds,
    /// and a non-negative one compares with it as an unsigned value.
    fn compare_across_signedness(
        builder: &mut FunctionBuilder,
        op: BinOp,
        (lhs, lhs_unsigned): (Value, bool),
        (rhs, rhs_unsigned): (Value, bool),
    ) -> Value {
        let wide = cl_types::I128;
        let unsigned_width = if lhs_unsigned {
            builder.func.dfg.value_type(lhs).bits()
        } else {
            builder.func.dfg.value_type(rhs).bits()
        };
        let mut widen = |value: Value, unsigned: bool| {
            if builder.func.dfg.value_type(value) == wide {
                value
            } else if unsigned {
                builder.ins().uextend(wide, value)
            } else {
                builder.ins().sextend(wide, value)
            }
        };
        let lhs = widen(lhs, lhs_unsigned);
        let rhs = widen(rhs, rhs_unsigned);
        if unsigned_width < wide.bits() {
            return Self::translate_binop_cmp(builder, op, lhs, rhs, false, false);
        }
        let signed = if lhs_unsigned { rhs } else { lhs };
        let negative = builder.ins().icmp_imm_s(IntCC::SignedLessThan, signed, 0);
        let as_unsigned = Self::translate_binop_cmp(builder, op, lhs, rhs, false, true);
        // A negative signed operand is below the unsigned one.
        let lhs_is_below = !lhs_unsigned;
        let when_negative = match op {
            BinOp::Ne => true,
            BinOp::Lt | BinOp::Le => lhs_is_below,
            BinOp::Gt | BinOp::Ge => !lhs_is_below,
            BinOp::Eq
            | BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Offset => false,
        };
        let settled = builder.ins().iconst(cl_types::I8, i64::from(when_negative));
        builder.ins().select(negative, settled, as_unsigned)
    }

    /// Refuses `==` or `!=` on two whole tuples or structs. MIR lowering
    /// compares those member by member, each at its own type, so an enum
    /// member is compared by its payload and a class through its `equals`;
    /// comparing the two words here would compare where the values live.
    fn refuse_aggregate_equality(lhs: &Operand, type_ctx: &TypeCtx) -> Result<(), CodegenError> {
        let is_aggregate = match Self::operand_type_kind(lhs, type_ctx) {
            TypeKind::Tuple(_) => true,
            TypeKind::Custom(name, _) => matches!(
                type_ctx.facts.definitions().get(name),
                Some(TypeDefinition::Struct(_))
            ),
            _ => false,
        };
        if is_aggregate {
            return Err(CodegenError::Internal(format!(
                "equality of two whole {} values reached codegen; MIR lowering compares them member by member",
                Self::operand_type_kind(lhs, type_ctx)
            )));
        }
        Ok(())
    }

    /// Translate an `Rvalue::Aggregate` to a Cranelift value.
    /// `expected_ty` is the destination type at the assignment site, used to resolve
    /// Option<T> inner types and generic type parameters for payload field coercion.
    pub(crate) fn translate_aggregate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &AggregateKind,
        operands: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        // Handle closure allocation separately.
        if let AggregateKind::Closure(lambda_name, fn_type) = kind {
            return Self::translate_closure_aggregate(
                builder,
                ctx,
                lambda_name,
                fn_type,
                operands,
                locals,
                type_ctx,
            );
        }

        if let AggregateKind::Option(optional) = kind {
            if Self::builds_nullable_pointer(optional, type_ctx)? {
                return Self::translate_nullable_pointer_some(
                    builder, ctx, optional, operands, locals, type_ctx,
                );
            }
        }

        let is_collection = matches!(
            kind,
            AggregateKind::Array | AggregateKind::List | AggregateKind::Map | AggregateKind::Set
        );

        if is_collection {
            return Self::build_collection_aggregate(
                builder,
                ctx,
                kind,
                operands,
                locals,
                type_ctx,
                expected_ty,
            );
        }
        Self::build_struct_like_aggregate(
            builder,
            ctx,
            kind,
            operands,
            locals,
            type_ctx,
            expected_ty,
        )
    }

    /// Whether the optional an aggregate builds is held as its payload's own
    /// pointer rather than a box.
    ///
    /// The aggregate names the optional type it builds; one that names anything
    /// else leaves the layout undecidable, and guessing it would hand a box to
    /// a reader expecting the bare pointer, or the reverse.
    fn builds_nullable_pointer(
        optional: &crate::ast::types::Type,
        type_ctx: &TypeCtx,
    ) -> Result<bool, CodegenError> {
        if !matches!(optional.kind, TypeKind::Option(_)) {
            return Err(CodegenError::Internal(format!(
                "an optional aggregate carries `{:?}`, which is not an optional type; its \
                 layout cannot be decided",
                optional.kind
            )));
        }
        Self::nullable_pointer_layout(&optional.kind, type_ctx.layout())
    }

    /// Build `Some(r)` for an optional held as its payload's own pointer: the
    /// value is `r`'s pointer, with no box around it. The reference the
    /// optional holds is the one the operand hands over.
    fn translate_nullable_pointer_some(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        optional: &crate::ast::types::Type,
        operands: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let [payload] = operands else {
            return Err(CodegenError::Internal(format!(
                "an optional `{:?}` is built from {} values; `Some` holds exactly one",
                optional.kind,
                operands.len()
            )));
        };
        Self::translate_operand(builder, ctx, payload, locals, type_ctx, None)
    }

    /// Build a heap-allocated `Array`, `List`, `Map`, or `Set` aggregate from `operands`.
    ///
    /// Only an array is built from its elements here. A list, set or map literal
    /// is lowered as its empty collection followed by one element-ABI call per
    /// element, so the aggregate that reaches codegen for a set or a map is the
    /// empty collection alone, and a list is allocated by `miri_rt_list_new`.
    fn build_collection_aggregate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &AggregateKind,
        operands: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        match kind {
            AggregateKind::Array => {
                Self::build_array_from_operands(builder, ctx, operands, locals, type_ctx)
            }
            AggregateKind::Map if operands.is_empty() => {
                Self::allocate_empty_map(builder, ctx, type_ctx, expected_ty)
            }
            AggregateKind::Set if operands.is_empty() => {
                Self::allocate_empty_set(builder, ctx, type_ctx, expected_ty)
            }
            AggregateKind::List | AggregateKind::Map | AggregateKind::Set => {
                Err(CodegenError::Internal(format!(
                    "internal codegen error: a {kind:?} aggregate with {} element(s) reached \
                     codegen; MIR lowering fills collection literals through element-ABI calls",
                    operands.len()
                )))
            }
            AggregateKind::Tuple(_)
            | AggregateKind::Struct(_)
            | AggregateKind::Class(..)
            | AggregateKind::FormattedString
            | AggregateKind::Enum(_, _)
            | AggregateKind::Option(_)
            | AggregateKind::Closure(_, _) => Err(CodegenError::Internal(format!(
                "internal codegen error: non-collection AggregateKind {:?} reached collection branch",
                kind
            ))),
        }
    }

    /// Translate an array literal's elements and build the array from them.
    ///
    /// Each element occupies the array's slot width
    /// ([`array_slot_size`](crate::codegen::cranelift::translator::array_slot_size)):
    /// an element held as its bytes its stride, even though the operand value
    /// is the address of the source value.
    fn build_array_from_operands(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        operands: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let translated: Vec<Value> = operands
            .iter()
            .map(|op| Self::translate_operand(builder, ctx, op, locals, type_ctx, None))
            .collect::<Result<_, _>>()?;
        let element_kind = operands
            .first()
            .map(|op| Self::operand_projected_kind(op, type_ctx))
            .transpose()?;
        let elem_size = element_kind
            .as_ref()
            .map_or(i64::from(ptr_type.bytes()), |kind| {
                crate::codegen::cranelift::translator::array_slot_size(kind, type_ctx.layout())
            });
        let elem_size_val = builder.ins().iconst(ptr_type, elem_size);
        Self::build_array_aggregate(
            builder,
            ctx,
            operands,
            &translated,
            elem_size,
            elem_size_val,
            type_ctx,
        )
    }

    /// Build a heap-allocated `Array` aggregate populated from `translated`.
    fn build_array_aggregate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        operands: &[Operand],
        translated: &[Value],
        elem_size: i64,
        elem_size_val: Value,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let count_val = builder.ins().iconst(ptr_type, operands.len() as i64);
        let array_ptr = Self::call_rt_array_new(builder, ctx, count_val, elem_size_val)?;

        let first_op_direct_kind = operands
            .first()
            .and_then(|op| Self::direct_operand_kind(op, type_ctx));
        // An element held as its bytes is copied from the source (`val` is
        // its address); pointer-sized elements store the operand value
        // directly.
        let inline_kind = operands
            .first()
            .map(|op| Self::operand_projected_kind(op, type_ctx))
            .transpose()?
            .filter(|k| {
                crate::codegen::cranelift::translator::inline_stride(k, type_ctx.layout()).is_some()
            });

        if !translated.is_empty() {
            // Read data pointer from MiriArray.data (offset 0)
            let data_ptr = builder
                .ins()
                .load(ptr_type, MemFlagsData::new(), array_ptr, 0);
            for (i, val) in translated.iter().enumerate() {
                let offset = (i as i64) * elem_size;
                match &inline_kind {
                    Some(kind) => {
                        let dest = builder.ins().iadd_imm_s(data_ptr, offset);
                        Self::copy_inline_element(builder, *val, dest, kind, type_ctx)?;
                    }
                    None => {
                        let store_offset = Self::store_offset_i32(offset)?;
                        builder
                            .ins()
                            .store(MemFlagsData::new(), *val, data_ptr, store_offset);
                    }
                }
            }
        }
        if let Some(elem_kind) = first_op_direct_kind {
            Self::register_element_callbacks(
                builder,
                ctx,
                elem_kind,
                array_ptr,
                type_ctx,
                Self::ARRAY_CALLBACK_SETTERS,
            )?;
        }
        Ok(array_ptr)
    }

    /// Allocate the empty map a `Map<K, V>()` or a map literal starts from,
    /// with key and value slots as wide as the declared types.
    ///
    /// How the map matches, releases and clones its entries is registered from
    /// the same declared type once the value is bound (`apply_empty_map_init`).
    fn allocate_empty_map(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let word = ptr_type.bytes();
        let (key_size, value_size) =
            Self::declared_map_entry_bytes(expected_ty, type_ctx).unwrap_or((word, word));
        let key_size_val = builder.ins().iconst(ptr_type, i64::from(key_size));
        let value_size_val = builder.ins().iconst(ptr_type, i64::from(value_size));
        let bytes_key_kind = builder.ins().iconst(ptr_type, 0);
        Self::call_rt_map_new(builder, ctx, key_size_val, value_size_val, bytes_key_kind)
    }

    /// The byte widths a map declared as `expected_ty` gives its key and value
    /// slots, or `None` when the destination is not a map spelled with both.
    fn declared_map_entry_bytes(
        expected_ty: Option<&crate::ast::types::Type>,
        type_ctx: &TypeCtx,
    ) -> Option<(u32, u32)> {
        use crate::codegen::cranelift::translator::declared_element_bytes;
        let (key, value) = FunctionTranslator::map_key_value_types(&expected_ty?.kind)?;
        Some((
            declared_element_bytes(&key?.kind, type_ctx),
            declared_element_bytes(&value?.kind, type_ctx),
        ))
    }

    /// Allocate the empty set a `Set<T>()` or a set literal starts from, with
    /// element slots as wide as the declared element type — a value word when
    /// the destination spells none.
    ///
    /// How the set matches, releases and clones its elements is registered from
    /// the same declared type once the value is bound (`apply_empty_set_init`).
    fn allocate_empty_set(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        use crate::codegen::cranelift::translator::declared_element_bytes;
        let ptr_type = type_ctx.ptr_type;
        let elem_size = expected_ty
            .and_then(|ty| FunctionTranslator::set_element_type(&ty.kind))
            .map_or(ptr_type.bytes(), |elem| {
                declared_element_bytes(&elem.kind, type_ctx)
            });
        let elem_size_val = builder.ins().iconst(ptr_type, i64::from(elem_size));
        Self::call_rt_set_new(builder, ctx, elem_size_val)
    }

    /// The type an operand reads, when the operand names a whole local or a
    /// constant.
    ///
    /// A projected operand answers `None`: the local's declared type is not the
    /// type reached through the projection (`child.value` where `child: Tree`
    /// reads an `int`, not a `Tree`), and reading it as one would size a buffer
    /// or pick a drop helper for the wrong type.
    pub(crate) fn direct_operand_kind<'op>(
        operand: &'op Operand,
        type_ctx: &'op TypeCtx,
    ) -> Option<&'op TypeKind> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) if place.projection.is_empty() => {
                Some(&type_ctx.local_types[place.local.0].kind)
            }
            Operand::Constant(constant) => Some(&constant.ty.kind),
            Operand::Function(function) => Some(&function.ty.kind),
            Operand::Copy(_) | Operand::Move(_) => None,
        }
    }

    /// Build a non-collection aggregate (Tuple / Struct / Class / Enum / Option /
    /// FormattedString). Lays out fields, heap-allocates with `[size][RC][payload]`
    /// header, and writes operand values into payload slots.
    fn build_struct_like_aggregate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &AggregateKind,
        operands: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let ptr_size = ptr_type.bytes() as i32;

        let vtable_symbol = Self::class_vtable_symbol(kind, type_ctx);
        let needs_vtable_alloc = vtable_symbol.is_some();
        // A class instance is always allocated, fields or none: it is what a
        // release finds to run the class's drop hook on, and a null one is
        // skipped by every release.
        let is_class = matches!(kind, AggregateKind::Class(..));
        if operands.is_empty() && !needs_vtable_alloc && !is_class {
            return Ok(builder.ins().iconst(ptr_type, 0));
        }

        let is_tuple = matches!(kind, AggregateKind::Tuple(_));
        let needs_pointer_layout = matches!(
            kind,
            AggregateKind::Struct(_)
                | AggregateKind::Class(..)
                | AggregateKind::Enum(_, _)
                | AggregateKind::Tuple(_)
                | AggregateKind::Option(_)
        );
        if operands.len() == 1 && !needs_pointer_layout {
            return Self::translate_operand(builder, ctx, &operands[0], locals, type_ctx, None);
        }

        let translated: Vec<Value> = operands
            .iter()
            .map(|op| Self::translate_operand(builder, ctx, op, locals, type_ctx, None))
            .collect::<Result<_, _>>()?;
        let held = operands
            .iter()
            .map(|op| Self::operand_held_layout(op, type_ctx))
            .collect::<Result<Vec<_>, _>>()?;
        let translated =
            Self::coerce_payload_values(builder, kind, translated, type_ctx, expected_ty)?;
        let (field_offsets, total_size) =
            Self::member_offsets(builder, kind, (&translated, &held), type_ctx, expected_ty)?;

        let payload_ptr =
            Self::alloc_aggregate_payload(builder, ctx, ptr_type, ptr_size, total_size)?;
        Self::mark_hooked_block(builder, ctx, kind, payload_ptr, type_ctx)?;
        if is_tuple {
            let count = builder.ins().iconst(ptr_type, translated.len() as i64);
            builder
                .ins()
                .store(MemFlagsData::new(), count, payload_ptr, 0);
        }
        if let Some(symbol) = vtable_symbol {
            Self::store_vtable_pointer(builder, ctx, &symbol, payload_ptr, ptr_type)?;
        } else if matches!(kind, AggregateKind::Class(..)) {
            let null = builder.ins().iconst(ptr_type, 0);
            builder
                .ins()
                .store(MemFlagsData::new(), null, payload_ptr, CLASS_WORD_OFFSET);
        }

        Self::clear_unset_fields(builder, kind, payload_ptr, type_ctx)?;

        let members = translated.into_iter().zip(&field_offsets).zip(&held);
        for ((val, offset), held) in members {
            Self::store_payload_member(builder, payload_ptr, *offset, val, held.as_ref())?;
        }
        Ok(payload_ptr)
    }

    /// Store one member of an aggregate's payload at `offset`: a word as the
    /// word `val` is, a value held as its bytes — `held` its layout, `val`
    /// the address of its bytes — copied in inline.
    fn store_payload_member(
        builder: &mut FunctionBuilder,
        payload_ptr: Value,
        offset: u32,
        val: Value,
        held: Option<&ValueLayout>,
    ) -> Result<(), CodegenError> {
        let store_offset = Self::store_offset_i32(i64::from(offset))?;
        match held {
            Some(layout) => {
                let dest = builder
                    .ins()
                    .iadd_imm_s(payload_ptr, i64::from(store_offset));
                copy_value(builder, val, dest, layout);
            }
            None => {
                builder
                    .ins()
                    .store(MemFlagsData::new(), val, payload_ptr, store_offset);
            }
        }
        Ok(())
    }

    /// Where each member of an aggregate of `kind` is stored in its payload,
    /// and how many bytes the payload needs, from the translated members and
    /// the layout of each one held as its bytes.
    fn member_offsets(
        builder: &FunctionBuilder,
        kind: &AggregateKind,
        (translated, held): (&[Value], &[Option<ValueLayout>]),
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        if let AggregateKind::Option(optional) = kind {
            return Self::boxed_option_payload(builder, optional, (translated, held), type_ctx);
        }
        match Self::declared_aggregate_type(kind) {
            Some(built) => Self::declared_payload(builder, built, (translated, held), type_ctx),
            None => Self::payload_layout(builder, kind, (translated, held), type_ctx, expected_ty),
        }
    }

    /// The layout of the value `operand` reads when it reads a whole value
    /// held as its bytes — in a value local or inline in a holder — which a
    /// translation of it yields as the address of those bytes.
    pub(crate) fn operand_held_layout(
        operand: &Operand,
        type_ctx: &TypeCtx,
    ) -> Result<Option<ValueLayout>, CodegenError> {
        if let Some(layout) = type_ctx.values.operand_value(operand)? {
            return Ok(Some(layout.clone()));
        }
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return Ok(None);
        };
        let kind = Self::resolve_projected_type_kind(place, type_ctx)?;
        Ok(type_ctx.value_layout(&kind))
    }

    /// Where the box of the optional `optional` holds its payload, and how
    /// many bytes the box needs, as [`boxed_optional_layout`] lays it out
    /// from the optional's type.
    fn boxed_option_payload(
        builder: &FunctionBuilder,
        optional: &crate::ast::types::Type,
        values: (&[Value], &[Option<ValueLayout>]),
        type_ctx: &TypeCtx,
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        let layout = boxed_optional_layout(
            &optional.kind,
            type_ctx.layout_scope(),
            type_ctx.ptr_type.bytes(),
        )
        .map_err(CodegenError::Internal)?;
        Self::placed_member_offsets(builder, &layout, values, (&optional.kind, type_ctx))
    }

    /// The struct or tuple type an aggregate of `kind` builds, when it builds
    /// one: those are laid out by their declaration, the way every read of
    /// them is.
    fn declared_aggregate_type(kind: &AggregateKind) -> Option<&crate::ast::types::Type> {
        match kind {
            AggregateKind::Struct(built) | AggregateKind::Tuple(built) => Some(built),
            AggregateKind::Class(..)
            | AggregateKind::Enum(_, _)
            | AggregateKind::Option(_)
            | AggregateKind::FormattedString
            | AggregateKind::Closure(_, _)
            | AggregateKind::Array
            | AggregateKind::List
            | AggregateKind::Map
            | AggregateKind::Set => None,
        }
    }

    /// Where each value of a struct or tuple of type `built` is stored, as
    /// [`aggregate_layout`] places it, and the payload size.
    ///
    /// The layout comes from the type, never from the values: a value is
    /// stored at the width its field is declared at, so the bytes written are
    /// the bytes every field read, equality and drop path finds. A value of
    /// any other width means the aggregate and its type disagree, and storing
    /// it would write a field where none of them reads it.
    fn declared_payload(
        builder: &FunctionBuilder,
        built: &crate::ast::types::Type,
        (translated, held): (&[Value], &[Option<ValueLayout>]),
        type_ctx: &TypeCtx,
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        let scope = type_ctx.layout_scope();
        let Some(layout) = aggregate_layout(&built.kind, scope, type_ctx.ptr_type.bytes()) else {
            return Err(CodegenError::Internal(format!(
                "an aggregate building `{}` has no struct or tuple layout",
                built.kind
            )));
        };
        Self::placed_member_offsets(
            builder,
            &layout,
            (translated, held),
            (&built.kind, type_ctx),
        )
    }

    /// Where each value of an aggregate building `built` is stored, as
    /// `layout` places its fields, and the payload size `layout` answers.
    ///
    /// A value is stored at the width its field is laid out at, so the bytes
    /// written are the bytes every read finds; a value count or a value of
    /// any other width means the aggregate and its type disagree.
    fn placed_member_offsets(
        builder: &FunctionBuilder,
        layout: &PayloadLayout,
        (translated, held): (&[Value], &[Option<ValueLayout>]),
        (built, type_ctx): (&TypeKind, &TypeCtx),
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        if layout.fields.len() != translated.len() {
            return Err(CodegenError::Internal(format!(
                "an aggregate building `{built}` carries {} values for {} fields",
                translated.len(),
                layout.fields.len()
            )));
        }
        let offsets = translated
            .iter()
            .zip(held)
            .zip(&layout.fields)
            .map(|((&value, held), (offset, member))| {
                let field = DeclaredField {
                    offset: *offset,
                    member,
                    is_held: held.is_some(),
                };
                Self::declared_field_offset(builder, value, field, (built, type_ctx.ptr_type))
            })
            .collect::<Result<_, _>>()?;
        Ok((offsets, layout.size))
    }

    /// Where a field of a struct, a tuple or an optional's box is stored, after
    /// checking that `value` fits it: a word field takes a value of its own
    /// width, and a field held inline as its bytes takes exactly an operand
    /// that reads such a value.
    fn declared_field_offset(
        builder: &FunctionBuilder,
        value: Value,
        field: DeclaredField,
        (built, ptr_type): (&TypeKind, cl_types::Type),
    ) -> Result<u32, CodegenError> {
        let DeclaredField {
            offset,
            member,
            is_held,
        } = field;
        let value_ty = builder.func.dfg.value_type(value);
        let fits = match member {
            Member::Word(word) => !is_held && value_ty == machine_type(*word, ptr_type),
            Member::Inline(_) => is_held,
        };
        if !fits {
            return Err(CodegenError::Internal(format!(
                "a `{value_ty}` value is built into the {member:?} field at offset {offset} of \
                 `{built}`"
            )));
        }
        u32::try_from(offset).map_err(|_| {
            CodegenError::Internal(format!("field offset {offset} of `{built}` is negative"))
        })
    }

    /// Where each translated value of a class instance or an enum value is
    /// stored inside the payload, and how many bytes the payload needs.
    ///
    /// A class instance is laid out by its declared fields, because that is
    /// what every later read and write of one reaches through. The values a
    /// constructor hands over say nothing about how much room the instance
    /// needs: a field the constructor leaves to `init` has none, and sizing the
    /// allocation from the rest hands out an object smaller than its own
    /// fields. An enum value takes the columns every match reads it from.
    ///
    /// A formatted string of several parts is refused: MIR lowering joins its
    /// parts with runtime calls, so a block of parts would be no string any
    /// reader knows. Every other aggregate is laid out before this is asked.
    fn payload_layout(
        builder: &FunctionBuilder,
        kind: &AggregateKind,
        (translated, held): (&[Value], &[Option<ValueLayout>]),
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        match kind {
            AggregateKind::Class(ty, filled) => match Self::declared_class_layout(kind, type_ctx) {
                Some(layout) => Self::class_field_offsets(&layout, filled, translated.len()),
                // Every class instance is laid out from its declaration, vtable
                // word first; a guessed layout would put a field where the word
                // goes.
                None => Err(CodegenError::Internal(format!(
                    "class constructor names no registered class: {:?}",
                    ty.kind
                ))),
            },
            AggregateKind::Enum(enum_name, _) => {
                let columns =
                    Self::enum_value_columns(enum_name, translated.len(), type_ctx, expected_ty);
                Self::enum_value_layout(builder, &columns, (translated, held))
            }
            AggregateKind::FormattedString => Err(CodegenError::Internal(format!(
                "a formatted string of {} parts reached codegen as one block; MIR lowering \
                 joins the parts of a formatted string with runtime calls",
                translated.len()
            ))),
            AggregateKind::Tuple(_)
            | AggregateKind::Struct(_)
            | AggregateKind::Option(_)
            | AggregateKind::Closure(_, _)
            | AggregateKind::Array
            | AggregateKind::List
            | AggregateKind::Map
            | AggregateKind::Set => Err(CodegenError::Internal(format!(
                "a {kind:?} aggregate is laid out before the class and enum payloads are"
            ))),
        }
    }

    /// The columns an enum value of `enum_name` is laid out in, at the
    /// instantiation `expected_ty` names: [`enum_payload_layout`]'s, which is
    /// where a match reads each field back from. A name that is not a known
    /// enum definition keeps a pointer-sized column per field.
    fn enum_value_columns(
        enum_name: &str,
        field_count: usize,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> EnumLayout {
        let ptr_type = type_ctx.ptr_type;
        match type_ctx.facts.definitions().get(enum_name) {
            Some(TypeDefinition::Enum(enum_def)) => {
                let type_args = expected_ty.and_then(|ty| Self::enum_instantiation_args(&ty.kind));
                enum_payload_layout(
                    enum_def,
                    type_args.as_deref(),
                    type_ctx.layout_scope(),
                    ptr_type.bytes(),
                )
            }
            Some(
                TypeDefinition::Struct(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_)
                | TypeDefinition::Class(_)
                | TypeDefinition::Trait(_),
            )
            | None => EnumLayout::words(field_count, ptr_type.bytes()),
        }
    }

    /// Where each field of an enum value laid out in `columns` is stored, and
    /// how many bytes the fields need: the columns the value's own fields
    /// reach, and no further.
    ///
    /// A value wider than its column — a word, or the bytes of a value held
    /// inline — would be written over the next column, or past the
    /// allocation, and no read would find it where it was put. That is the
    /// construction site and the layout disagreeing about the instantiation,
    /// and is reported rather than stored.
    fn enum_value_layout(
        builder: &FunctionBuilder,
        columns: &EnumLayout,
        (translated, held): (&[Value], &[Option<ValueLayout>]),
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        let mut offsets = Vec::with_capacity(translated.len());
        for (position, value) in translated.iter().enumerate() {
            let width = match held.get(position).and_then(Option::as_ref) {
                Some(layout) => layout.size,
                None => builder.func.dfg.value_type(*value).bytes(),
            };
            let column = columns.columns.get(position).ok_or_else(|| {
                CodegenError::Internal(format!(
                    "an enum value carries {} fields; its enum lays out {}",
                    translated.len(),
                    columns.columns.len()
                ))
            })?;
            if i64::from(width) > i64::from(column.size) {
                return Err(CodegenError::Internal(format!(
                    "a {width}-byte value is built into enum field {position}, whose column \
                     holds {} bytes",
                    column.size
                )));
            }
            offsets.push(u32::try_from(column.offset).map_err(|_| {
                CodegenError::Internal(format!("enum field {position} has a negative offset"))
            })?);
        }
        let size = columns.value_size(translated.len()).ok_or_else(|| {
            CodegenError::Internal("an enum value outgrows its enum's columns".to_string())
        })?;
        Ok((offsets, size))
    }

    /// Bring each payload value to the type its slot is declared at, where the
    /// aggregate knows one, so the layout is computed from — and the store
    /// writes — the width a later read expects.
    fn coerce_payload_values(
        builder: &mut FunctionBuilder,
        kind: &AggregateKind,
        translated: Vec<Value>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Vec<Value>, CodegenError> {
        let Some(decl_types) =
            Self::resolve_declared_field_types_for_aggregate(kind, type_ctx, expected_ty)
        else {
            return Ok(translated);
        };
        // An enum's field 0 is its discriminant; an Option carries no
        // discriminant field, so its payload starts at field 0.
        let first_payload = usize::from(!matches!(kind, AggregateKind::Option(_)));
        translated
            .into_iter()
            .enumerate()
            .map(|(i, val)| {
                let declared = i
                    .checked_sub(first_payload)
                    .and_then(|payload_idx| decl_types.get(payload_idx))
                    .and_then(Option::as_ref);
                match declared {
                    Some(decl_ty) => Self::coerce_value_to_declared_type(
                        builder,
                        val,
                        decl_ty,
                        type_ctx.ptr_type,
                    ),
                    None => Ok(val),
                }
            })
            .collect()
    }

    /// The declared payload layout of the class `kind` constructs, or `None`
    /// when `kind` is not a class or names one this build has no definition for.
    fn declared_class_layout(kind: &AggregateKind, type_ctx: &TypeCtx) -> Option<PayloadLayout> {
        let AggregateKind::Class(ty, _) = kind else {
            return None;
        };
        let TypeKind::Custom(class_name, type_args) = &ty.kind else {
            return None;
        };
        let Some(TypeDefinition::Class(_)) = type_ctx.facts.definitions().get(class_name.as_str())
        else {
            return None;
        };
        Some(class_payload_layout(
            class_name,
            type_args.as_deref(),
            type_ctx.layout_scope(),
            type_ctx.ptr_type.bytes(),
        ))
    }

    /// The offset each constructor operand is stored at, with the payload size
    /// that holds them.
    ///
    /// The constructor carries one operand per field it fills, so a count that
    /// disagrees, or a field the class does not have, means the two sides read
    /// different definitions of the class. Storing the operands anyway would
    /// put them at offsets nothing reads them back from, so this reports
    /// rather than guesses.
    fn class_field_offsets(
        layout: &PayloadLayout,
        filled: &FilledFields,
        operand_count: usize,
    ) -> Result<(Vec<u32>, u32), CodegenError> {
        let count = layout.fields.len();
        let offsets: Option<Vec<u32>> = (0..operand_count)
            .map(|operand| {
                let (offset, _) = layout.fields.get(filled.field(operand)?)?;
                Some(*offset as u32)
            })
            .collect();
        offsets
            .filter(|offsets| offsets.len() + filled.unset(count).len() == count)
            .map(|offsets| (offsets, layout.size))
            .ok_or_else(|| {
                CodegenError::Internal(format!(
                    "class constructor carries {operand_count} values for {count} declared fields"
                ))
            })
    }

    /// Clears the memory of each field of the class instance at `payload_ptr`
    /// that the aggregate `kind` leaves for `init` to assign, so that the
    /// assignment, which releases what the field held, finds nothing there.
    fn clear_unset_fields(
        builder: &mut FunctionBuilder,
        kind: &AggregateKind,
        payload_ptr: Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let AggregateKind::Class(_, filled) = kind else {
            return Ok(());
        };
        let Some(layout) = Self::declared_class_layout(kind, type_ctx) else {
            return Ok(());
        };
        for field in filled.unset(layout.fields.len()) {
            let (offset, member) = &layout.fields[field];
            match member {
                Member::Inline(value) => {
                    let dest = builder.ins().iadd_imm_s(payload_ptr, i64::from(*offset));
                    clear_value(builder, dest, value);
                }
                Member::Word(word) => {
                    let bytes = machine_type(*word, type_ctx.ptr_type).bytes();
                    let zero = zero_scalar(builder, ScalarKind::Unsigned(bytes));
                    builder
                        .ins()
                        .store(MemFlagsData::new(), zero, payload_ptr, *offset);
                }
            }
        }
        Ok(())
    }

    /// The symbol of the vtable an instance built by `kind` points at from
    /// `payload[0]`, when `kind` is `AggregateKind::Class(ty)` of a class that
    /// takes part in virtual dispatch; otherwise `None`.
    ///
    /// The vtable is the instantiation's own, named by the arguments `ty`
    /// carries; `generate_vtables` defines it from the same answer.
    /// Marks a class or enum instance whose type has a drop hook, while the
    /// runtime tracks, so the runtime can stop the program if the block ever
    /// gains a second holder. Whether the type has a hook is the type facts'
    /// answer; this only executes it.
    fn mark_hooked_block(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        kind: &AggregateKind,
        payload_ptr: Value,
        type_ctx: &TypeCtx,
    ) -> Result<(), CodegenError> {
        let name = match kind {
            AggregateKind::Class(ty, _) => match &ty.kind {
                TypeKind::Custom(name, _) => name.as_str(),
                _ => return Ok(()),
            },
            AggregateKind::Enum(name, _) => name,
            AggregateKind::Tuple(_)
            | AggregateKind::Array
            | AggregateKind::Struct(_)
            | AggregateKind::List
            | AggregateKind::FormattedString
            | AggregateKind::Set
            | AggregateKind::Map
            | AggregateKind::Option(_)
            | AggregateKind::Closure(_, _) => return Ok(()),
        };
        if !type_ctx.facts.has_drop_hook(name) {
            return Ok(());
        }
        Self::emit_tracked_pointer_hook(builder, ctx, rt::HOOKED_BLOCK_MARK, payload_ptr)
    }

    fn class_vtable_symbol(kind: &AggregateKind, type_ctx: &TypeCtx) -> Option<String> {
        let AggregateKind::Class(ty, _) = kind else {
            return None;
        };
        VtableInstance::of(ty, type_ctx.facts.definitions()).map(|instance| instance.symbol())
    }

    /// Resolve the declared payload types for an aggregate kind, one entry per
    /// payload field.
    ///
    /// An entry is `None` when the field keeps the value's own representation:
    /// a reference-counted payload, one pointer whatever it is named, or a
    /// payload written at a parameter the expected type leaves open — inside a
    /// shared body, where every open parameter is one word. A generic function
    /// or method body is compiled per instantiation, so its parameters arrive
    /// here bound. The column such a field lands in is laid out by the same
    /// rule, and `enum_value_layout` refuses a value wider than its column.
    /// Returns `None` for aggregate kinds that carry no declared payload types
    /// at all.
    fn resolve_declared_field_types_for_aggregate(
        kind: &AggregateKind,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Option<Vec<Option<crate::ast::types::Type>>> {
        match kind {
            AggregateKind::Enum(enum_name, variant_name) => {
                let Some(TypeDefinition::Enum(enum_def)) =
                    type_ctx.facts.definitions().get(enum_name.as_ref())
                else {
                    return None;
                };
                let declared = enum_def.variants.get(variant_name.as_ref())?;
                // A generic enum spells its payloads as type parameters; bind
                // them to the arguments of the type this aggregate is assigned
                // to, so the store width matches what the match arm loads.
                let type_args = expected_ty.and_then(|ty| Self::enum_instantiation_args(&ty.kind));
                Some(
                    declared
                        .iter()
                        .map(|ty| {
                            let kind =
                                enum_payload_field_kind(enum_def, &ty.kind, type_args.as_deref());
                            // A payload with no bound type argument has no known
                            // width, and a reference-counted one is
                            // pointer-sized whatever it is named. Both keep the
                            // value's own representation, matching the width
                            // the match arm reads them back at.
                            let is_counted_word = match crate::mir::type_facts::slot_release(
                                &kind,
                                type_ctx.layout_scope(),
                            ) {
                                crate::mir::type_facts::SlotRelease::Word => true,
                                crate::mir::type_facts::SlotRelease::Members
                                | crate::mir::type_facts::SlotRelease::Nothing => false,
                            };
                            if crate::mir::instantiation::is_open_parameter(
                                &kind,
                                enum_def.generics.as_ref(),
                            ) || is_counted_word
                            {
                                None
                            } else {
                                Some(crate::ast::types::Type::new(kind, ty.span))
                            }
                        })
                        .collect(),
                )
            }
            // The optional the aggregate builds names its payload, whatever
            // place — a local, a field, an element — the value is written to.
            AggregateKind::Option(optional) => {
                let TypeKind::Option(payload) = &optional.kind else {
                    return None;
                };
                Some(vec![Some(payload.as_ref().clone())])
            }
            AggregateKind::Tuple(_)
            | AggregateKind::Struct(_)
            | AggregateKind::Class(..)
            | AggregateKind::FormattedString
            | AggregateKind::Closure(_, _)
            | AggregateKind::Array
            | AggregateKind::List
            | AggregateKind::Map
            | AggregateKind::Set => None,
        }
    }

    /// The type arguments of an enum instantiation, in the order the enum
    /// declares its parameters. The type checker normalizes `Result<T, E>` to
    /// `TypeKind::Custom`, but the dedicated `TypeKind::Result` spelling also
    /// reaches codegen, so both forms are recognized.
    fn enum_instantiation_args(kind: &TypeKind) -> Option<std::borrow::Cow<'_, TypeArguments>> {
        if let TypeKind::Custom(_, Some(args)) = kind {
            Some(std::borrow::Cow::Borrowed(args.as_slice()))
        } else if let TypeKind::Result(ok_ty, err_ty) = kind {
            Some(std::borrow::Cow::Owned(vec![
                (**ok_ty).clone(),
                (**err_ty).clone(),
            ]))
        } else {
            None
        }
    }

    /// Coerce a value to its declared type, handling width mismatches for floats and ints.
    fn coerce_value_to_declared_type(
        builder: &mut FunctionBuilder,
        value: Value,
        declared_ty: &crate::ast::types::Type,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let decl_cl_ty =
            crate::codegen::cranelift::types::translate_type_kind(&declared_ty.kind, ptr_type);
        let val_cl_ty = builder.func.dfg.value_type(value);
        if decl_cl_ty != val_cl_ty {
            let is_unsigned = Self::is_unsigned_type_kind(&declared_ty.kind);
            Self::cast_value_with_sign(builder, value, val_cl_ty, decl_cl_ty, is_unsigned)
        } else {
            Ok(value)
        }
    }

    /// Heap-allocate `[size][RC][payload]` for an aggregate, traps on OOM,
    /// and returns the payload pointer (past the 2-slot header). RC is initialized
    /// to 1; the runtime wrote the size word.
    pub(crate) fn alloc_aggregate_payload(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ptr_type: cl_types::Type,
        ptr_size: i32,
        payload_size: u32,
    ) -> Result<Value, CodegenError> {
        let header_size = 2 * ptr_size as u32;
        let block_size = payload_size.checked_add(header_size).ok_or_else(|| {
            CodegenError::Internal("aggregate block size overflows its layout".to_string())
        })?;
        let alloc_size = builder.ins().iconst(ptr_type, i64::from(block_size));
        let raw_ptr = Self::call_rt_block_alloc(builder, ctx, alloc_size)?;

        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder.ins().icmp(IntCC::Equal, raw_ptr, null);
        builder.ins().trapnz(is_null, OOM_TRAP_CODE);

        // Store RC = 1 at offset ptr_size
        let one = builder.ins().iconst(ptr_type, 1);
        builder
            .ins()
            .store(MemFlagsData::new(), one, raw_ptr, ptr_size);

        Ok(builder.ins().iadd_imm_s(raw_ptr, header_size as i64))
    }

    /// Store the address of the vtable `vtable_sym` in the class word of the
    /// instance at `payload_ptr`.
    fn store_vtable_pointer(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        vtable_sym: &str,
        payload_ptr: Value,
        ptr_type: cl_types::Type,
    ) -> Result<(), CodegenError> {
        use cranelift_module::Module;
        let vtable_data_id = ctx
            .module
            .declare_data(vtable_sym, cranelift_module::Linkage::Import, false, false)
            .map_err(|e| CodegenError::declare_function(vtable_sym.to_string(), e.to_string()))?;
        let gv = ctx
            .module
            .declare_data_in_func(vtable_data_id, builder.func);
        let vtable_ptr = builder.ins().symbol_value(ptr_type, gv);
        builder.ins().store(
            MemFlagsData::new(),
            vtable_ptr,
            payload_ptr,
            CLASS_WORD_OFFSET,
        );
        Ok(())
    }

    /// The class word of the instance at `instance`: the address of the
    /// vtable of the class it was built as, null for a class without one.
    pub(crate) fn load_class_word(
        builder: &mut FunctionBuilder,
        instance: Value,
        ptr_type: cl_types::Type,
    ) -> Value {
        builder
            .ins()
            .load(ptr_type, MemFlagsData::new(), instance, CLASS_WORD_OFFSET)
    }

    /// Translate an `Rvalue::SameClass`: whether the instances at `left` and
    /// `right` carry one class word, a `bool`. An instance points at the
    /// vtable of its class at its instantiation: a user class's methods and a
    /// generic function are compiled per instantiation, where constructor
    /// lowering refuses an instance whose arguments name none, a built-in
    /// collection's shared body never builds one at a class argument, and a
    /// body the runtime settles builds none (see [`VtableInstance::of`]). So
    /// equal words are one runtime class. Neither instance is retained or
    /// released.
    fn translate_same_class(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        (left, right): (&Place, &Place),
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let left = Self::read_place(builder, ctx, left, locals, type_ctx, None)?;
        let right = Self::read_place(builder, ctx, right, locals, type_ctx, None)?;
        let left = Self::load_class_word(builder, left, ptr_type);
        let right = Self::load_class_word(builder, right, ptr_type);
        Ok(builder.ins().icmp(IntCC::Equal, left, right))
    }

    /// Translate an `Rvalue::Len` to a Cranelift value.
    pub(crate) fn translate_len(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        place: &Place,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let ptr_size = ptr_type.bytes() as i32;
        let ty = type_ctx.local_types[place.local.0];
        // A tuple held as its bytes keeps no count: its length is its type's.
        let reached = Self::resolve_projected_type_kind(place, type_ctx)?;
        if let Some(layout) = type_ctx.value_layout(&reached) {
            return Ok(builder.ins().iconst(ptr_type, layout.fields.len() as i64));
        }

        let is_tuple_type = ty.kind.is_tuple();

        let len_offset = if Self::is_collection_type(&ty.kind) {
            let word = if Self::is_map_type(&ty.kind) {
                crate::abi::layout::MAP_LEN
            } else if Self::is_set_type(&ty.kind) {
                crate::abi::layout::SET_LEN
            } else {
                crate::abi::layout::ELEMENTS_LEN
            };
            Some(header_offset(word, ptr_size))
        } else if matches!(&ty.kind, TypeKind::String) {
            Some(header_offset(crate::abi::layout::STRING_LEN, ptr_size))
        } else if is_tuple_type {
            Some(0)
        } else {
            None
        };

        let Some(offset) = len_offset else {
            return Ok(builder.ins().iconst(ptr_type, 0));
        };
        if place.projection.is_empty() {
            if let Some(header) = type_ctx.stable_headers.hoisted(builder, place.local) {
                return Ok(header.len);
            }
        }

        let ptr = Self::read_place(builder, ctx, place, locals, type_ctx, None)?;

        // Handle null pointer (empty/uninitialized)
        let is_null = builder.ins().icmp_imm_s(IntCC::Equal, ptr, 0);
        let null_bb = builder.create_block();
        let load_bb = builder.create_block();
        let merge_bb = builder.create_block();
        let len_var = builder.declare_var(ptr_type);

        builder.ins().brif(is_null, null_bb, &[], load_bb, &[]);

        builder.switch_to_block(null_bb);
        let zero = builder.ins().iconst(ptr_type, 0);
        builder.def_var(len_var, zero);
        builder.ins().jump(merge_bb, &[]);
        builder.seal_block(null_bb);

        builder.switch_to_block(load_bb);
        let len = Self::load_header_word(builder, ptr, offset, ptr_type);
        builder.def_var(len_var, len);
        builder.ins().jump(merge_bb, &[]);
        builder.seal_block(load_bb);

        builder.switch_to_block(merge_bb);
        builder.seal_block(merge_bb);

        Ok(builder.use_var(len_var))
    }

    /// Translate an `Rvalue::MathIntrinsic` to a Cranelift value. A device
    /// body's proof that an operation fits holds only on the device; here
    /// the fitting operation is the checked operator it stands for.
    fn translate_math_rvalue(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        intrinsic: MathIntrinsic,
        args: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        match (fitting_operator(intrinsic), args) {
            (Some(op), [lhs, rhs]) => {
                Self::translate_binary_op(builder, ctx, op, lhs, rhs, locals, type_ctx)
            }
            (Some(_) | None, _) => {
                Self::translate_math_intrinsic(builder, ctx, intrinsic, args, locals, type_ctx)
            }
        }
    }

    /// Translate a math intrinsic to a Cranelift value.
    pub(crate) fn translate_math_intrinsic(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        intrinsic: MathIntrinsic,
        args: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let mut arg_values = Vec::with_capacity(args.len());
        for arg in args {
            arg_values.push(Self::translate_operand(
                builder, ctx, arg, locals, type_ctx, None,
            )?);
        }
        if arg_values.is_empty() {
            return Err(CodegenError::Internal(format!(
                "Math intrinsic {} expects at least one argument",
                intrinsic
            )));
        }
        // Every per-intrinsic emitter assumes all float operands share the
        // result width `ty` (taken from the first operand). Nested-intrinsic
        // inference can hand us a mix of widths — e.g. `mix(mix(..), mix(..), t)`
        // widens the endpoints to f64 while the interpolant `t` stays f32 — which
        // would emit a type-mismatched `fsub`/`fmul` and fail Cranelift
        // verification. When any operand is f64, compute at f64 (never silently
        // drop precision) and promote the narrower operands to match.
        let ty = if arg_values
            .iter()
            .any(|v| builder.func.dfg.value_type(*v) == cl_types::F64)
        {
            cl_types::F64
        } else {
            builder.func.dfg.value_type(arg_values[0])
        };
        if ty.is_float() {
            for value in arg_values.iter_mut() {
                let value_ty = builder.func.dfg.value_type(*value);
                if value_ty.is_float() && value_ty != ty {
                    *value = builder.ins().fpromote(ty, *value);
                }
            }
        }
        let is_f32 = ty == cl_types::F32;
        // Whether `abs`, `min`, `max` and `clamp` order an integer as unsigned.
        let is_unsigned = !ty.is_float() && Self::operand_is_unsigned(&args[0], type_ctx)?;

        match intrinsic {
            MathIntrinsic::Abs => Self::emit_math_abs(builder, ctx, ty, arg_values[0], is_unsigned),
            MathIntrinsic::Sqrt => Self::emit_math_sqrt(builder, ty, arg_values[0]),
            MathIntrinsic::Ceil => Ok(Self::emit_math_unary_int_passthrough(
                builder,
                ty,
                arg_values[0],
                |b, v| b.ins().ceil(v),
            )),
            MathIntrinsic::Floor => Ok(Self::emit_math_unary_int_passthrough(
                builder,
                ty,
                arg_values[0],
                |b, v| b.ins().floor(v),
            )),
            MathIntrinsic::Round => Ok(Self::emit_math_unary_int_passthrough(
                builder,
                ty,
                arg_values[0],
                |b, v| b.ins().nearest(v),
            )),
            MathIntrinsic::Min | MathIntrinsic::Max => {
                let is_min = intrinsic == MathIntrinsic::Min;
                if ty.is_float() {
                    Self::emit_math_float_min_max(builder, ctx, ty, is_f32, &arg_values, is_min)
                } else {
                    Self::emit_math_int_min_max(builder, &arg_values, is_min, is_unsigned)
                }
            }
            MathIntrinsic::Sin
            | MathIntrinsic::Cos
            | MathIntrinsic::Tan
            | MathIntrinsic::Ln
            | MathIntrinsic::Exp
            | MathIntrinsic::Pow
            | MathIntrinsic::Tanh
            | MathIntrinsic::Exp2
            | MathIntrinsic::Log2
            | MathIntrinsic::Atan2 => {
                Self::emit_math_libm_call(builder, ctx, intrinsic, ty, is_f32, &arg_values)
            }
            MathIntrinsic::Fract => Self::emit_math_fract(builder, ty, arg_values[0]),
            MathIntrinsic::Clamp => {
                Self::emit_math_clamp(builder, ctx, ty, is_f32, is_unsigned, &arg_values)
            }
            MathIntrinsic::Mix => Self::emit_math_mix(builder, ty, &arg_values),
            MathIntrinsic::Smoothstep => {
                Self::emit_math_smoothstep(builder, ctx, ty, is_f32, &arg_values)
            }
            MathIntrinsic::Step => Self::emit_math_step(builder, ty, &arg_values),
            MathIntrinsic::Sign => Self::emit_math_sign(builder, ty, arg_values[0]),
            MathIntrinsic::WrappingAdd => Ok(builder.ins().iadd(arg_values[0], arg_values[1])),
            MathIntrinsic::WrappingSub => Ok(builder.ins().isub(arg_values[0], arg_values[1])),
            MathIntrinsic::WrappingMul => Ok(builder.ins().imul(arg_values[0], arg_values[1])),
            MathIntrinsic::FittingAdd | MathIntrinsic::FittingSub | MathIntrinsic::FittingMul => {
                Err(CodegenError::Internal(format!(
                    "{intrinsic} takes the checked operator's two operands"
                )))
            }
            MathIntrinsic::VecDot
            | MathIntrinsic::VecLength
            | MathIntrinsic::VecNormalize
            | MathIntrinsic::VecCross
            | MathIntrinsic::VecReflect
            | MathIntrinsic::VecMix
            | MathIntrinsic::VecFloor
            | MathIntrinsic::VecCeil
            | MathIntrinsic::VecFract
            | MathIntrinsic::VecSqrt
            | MathIntrinsic::VecAbs
            | MathIntrinsic::VecMin
            | MathIntrinsic::VecMax
            | MathIntrinsic::VecClamp => Err(CodegenError::Internal(
                "a whole-vector builtin reached host code, which computes it over components"
                    .to_string(),
            )),
        }
    }

    /// `abs(x)`: native `fabs` for floats; bit-twiddle for integers.
    /// `abs(x)`: the float's magnitude, an unsigned value unchanged, and a
    /// signed value's magnitude, which ends the program with the
    /// integer-overflow trap at the type's minimum, whose magnitude does not fit.
    fn emit_math_abs(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ty: cl_types::Type,
        val: Value,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        if ty.is_float() {
            return Ok(builder.ins().fabs(val));
        }
        if is_unsigned {
            return Ok(val);
        }
        // (x ^ (x >> (bits-1))) - (x >> (bits-1)), once x is known not to be MIN.
        let shift = ty.bits() - 1;
        let min = Self::int_const_at(builder, ty, i128::MIN >> (127 - shift));
        let is_min = builder.ins().icmp(IntCC::Equal, val, min);
        Self::emit_overflow_trap_if(builder, ctx, is_min)?;
        let sign_mask = builder.ins().sshr_imm_u(val, shift as i64);
        let xor = builder.ins().bxor(val, sign_mask);
        Ok(builder.ins().isub(xor, sign_mask))
    }

    /// `sqrt(x)`: native `sqrt` for floats; rejected for integers.
    fn emit_math_sqrt(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        val: Value,
    ) -> Result<Value, CodegenError> {
        if ty.is_float() {
            Ok(builder.ins().sqrt(val))
        } else {
            Err(CodegenError::Internal(
                "sqrt expects a float argument".to_string(),
            ))
        }
    }

    /// `ceil`/`floor`/`round`: emit `op` for floats; pass integers through
    /// unchanged (these are exact-integer operations).
    fn emit_math_unary_int_passthrough(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        val: Value,
        op: impl FnOnce(&mut FunctionBuilder, Value) -> Value,
    ) -> Value {
        if ty.is_float() {
            op(builder, val)
        } else {
            val
        }
    }

    /// `min(a, b)` / `max(a, b)` of two floats, through libm
    /// (`fmin`/`fmax`/`fminf`/`fmaxf`). `is_min` selects which.
    fn emit_math_float_min_max(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ty: cl_types::Type,
        is_f32: bool,
        arg_values: &[Value],
        is_min: bool,
    ) -> Result<Value, CodegenError> {
        let func_name = match (is_min, is_f32) {
            (true, true) => "fminf",
            (true, false) => "fmin",
            (false, true) => "fmaxf",
            (false, false) => "fmax",
        };
        Self::emit_libm_call(builder, ctx, func_name, ty, arg_values)
    }

    /// `min(a, b)` / `max(a, b)` of two integers, ordered as the operands'
    /// signedness orders them: a register holds both readings of a value with
    /// its top bit set, so the instruction has to name the one that applies.
    fn emit_math_int_min_max(
        builder: &mut FunctionBuilder,
        arg_values: &[Value],
        is_min: bool,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        let &[a, b] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "{} expects exactly two arguments",
                if is_min { "min" } else { "max" }
            )));
        };
        Ok(match (is_min, is_unsigned) {
            (true, true) => builder.ins().umin(a, b),
            (true, false) => builder.ins().smin(a, b),
            (false, true) => builder.ins().umax(a, b),
            (false, false) => builder.ins().smax(a, b),
        })
    }

    /// Dispatch a libm-routed math intrinsic to the matching `sinf`/`cosf`/etc symbol.
    fn emit_math_libm_call(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        intrinsic: MathIntrinsic,
        ty: cl_types::Type,
        is_f32: bool,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        if !ty.is_float() {
            return Err(CodegenError::Internal(format!(
                "Math intrinsic {} expects float arguments, found {}",
                intrinsic, ty
            )));
        }
        let func_name = match (intrinsic, is_f32) {
            (MathIntrinsic::Sin, true) => "sinf",
            (MathIntrinsic::Sin, false) => "sin",
            (MathIntrinsic::Cos, true) => "cosf",
            (MathIntrinsic::Cos, false) => "cos",
            (MathIntrinsic::Tan, true) => "tanf",
            (MathIntrinsic::Tan, false) => "tan",
            (MathIntrinsic::Ln, true) => "logf",
            (MathIntrinsic::Ln, false) => "log",
            (MathIntrinsic::Exp, true) => "expf",
            (MathIntrinsic::Exp, false) => "exp",
            (MathIntrinsic::Pow, true) => "powf",
            (MathIntrinsic::Pow, false) => "pow",
            (MathIntrinsic::Tanh, true) => "tanhf",
            (MathIntrinsic::Tanh, false) => "tanh",
            (MathIntrinsic::Exp2, true) => "exp2f",
            (MathIntrinsic::Exp2, false) => "exp2",
            (MathIntrinsic::Log2, true) => "log2f",
            (MathIntrinsic::Log2, false) => "log2",
            (MathIntrinsic::Atan2, true) => "atan2f",
            (MathIntrinsic::Atan2, false) => "atan2",
            (MathIntrinsic::Abs, _)
            | (MathIntrinsic::Sqrt, _)
            | (MathIntrinsic::Floor, _)
            | (MathIntrinsic::Ceil, _)
            | (MathIntrinsic::Round, _)
            | (MathIntrinsic::Min, _)
            | (MathIntrinsic::Max, _)
            | (MathIntrinsic::Fract, _)
            | (MathIntrinsic::Clamp, _)
            | (MathIntrinsic::Mix, _)
            | (MathIntrinsic::Smoothstep, _)
            | (MathIntrinsic::Step, _)
            | (MathIntrinsic::Sign, _)
            | (MathIntrinsic::WrappingAdd, _)
            | (MathIntrinsic::WrappingSub, _)
            | (MathIntrinsic::WrappingMul, _)
            | (MathIntrinsic::FittingAdd, _)
            | (MathIntrinsic::FittingSub, _)
            | (MathIntrinsic::FittingMul, _)
            | (MathIntrinsic::VecDot, _)
            | (MathIntrinsic::VecLength, _)
            | (MathIntrinsic::VecNormalize, _)
            | (MathIntrinsic::VecCross, _)
            | (MathIntrinsic::VecReflect, _)
            | (MathIntrinsic::VecMix, _)
            | (MathIntrinsic::VecFloor, _)
            | (MathIntrinsic::VecCeil, _)
            | (MathIntrinsic::VecFract, _)
            | (MathIntrinsic::VecSqrt, _)
            | (MathIntrinsic::VecAbs, _)
            | (MathIntrinsic::VecMin, _)
            | (MathIntrinsic::VecMax, _)
            | (MathIntrinsic::VecClamp, _) => {
                return Err(CodegenError::Internal(format!(
                    "internal codegen error: {:?} routed to libm branch",
                    intrinsic
                )));
            }
        };
        Self::emit_libm_call(builder, ctx, func_name, ty, arg_values)
    }

    /// `fract(x)`: x - floor(x) for floats; identity for integers.
    fn emit_math_fract(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        val: Value,
    ) -> Result<Value, CodegenError> {
        if ty.is_float() {
            let floored = builder.ins().floor(val);
            Ok(builder.ins().fsub(val, floored))
        } else {
            Ok(val)
        }
    }

    /// `clamp(x, lo, hi)`: min(max(x, lo), hi), with integers ordered as
    /// their signedness orders them, as `min` and `max` order them.
    fn emit_math_clamp(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ty: cl_types::Type,
        is_f32: bool,
        is_unsigned: bool,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        let &[x, low, high] = arg_values else {
            return Err(CodegenError::Internal(format!(
                "clamp expects exactly three arguments, got {}",
                arg_values.len()
            )));
        };
        if ty.is_float() {
            let raised = Self::emit_math_float_min_max(builder, ctx, ty, is_f32, &[x, low], false)?;
            return Self::emit_math_float_min_max(builder, ctx, ty, is_f32, &[raised, high], true);
        }
        let raised = Self::emit_math_int_min_max(builder, &[x, low], false, is_unsigned)?;
        Self::emit_math_int_min_max(builder, &[raised, high], true, is_unsigned)
    }

    /// `mix(a, b, t)`: a*(1.0-t) + b*t.
    fn emit_math_mix(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        if arg_values.len() != 3 {
            return Err(CodegenError::Internal(format!(
                "mix expects exactly three arguments, got {}",
                arg_values.len()
            )));
        }
        if !ty.is_float() {
            return Err(CodegenError::Internal(
                "mix expects float arguments".to_string(),
            ));
        }
        let a = arg_values[0];
        let b = arg_values[1];
        let t = arg_values[2];
        let one = if ty == cl_types::F32 {
            builder.ins().f32const(1.0f32)
        } else {
            builder.ins().f64const(1.0f64)
        };
        let one_minus_t = builder.ins().fsub(one, t);
        let a_part = builder.ins().fmul(a, one_minus_t);
        let b_part = builder.ins().fmul(b, t);
        Ok(builder.ins().fadd(a_part, b_part))
    }

    /// `smoothstep(low, high, x)`: t = clamp((x-low)/(high-low), 0, 1); t*t*(3.0 - 2.0*t).
    fn emit_math_smoothstep(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ty: cl_types::Type,
        is_f32: bool,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        if arg_values.len() != 3 {
            return Err(CodegenError::Internal(format!(
                "smoothstep expects exactly three arguments, got {}",
                arg_values.len()
            )));
        }
        if !ty.is_float() {
            return Err(CodegenError::Internal(
                "smoothstep expects float arguments".to_string(),
            ));
        }
        let low = arg_values[0];
        let high = arg_values[1];
        let x = arg_values[2];
        let zero = if ty == cl_types::F32 {
            builder.ins().f32const(0.0f32)
        } else {
            builder.ins().f64const(0.0f64)
        };
        let one = if ty == cl_types::F32 {
            builder.ins().f32const(1.0f32)
        } else {
            builder.ins().f64const(1.0f64)
        };
        let two = if ty == cl_types::F32 {
            builder.ins().f32const(2.0f32)
        } else {
            builder.ins().f64const(2.0f64)
        };
        let three = if ty == cl_types::F32 {
            builder.ins().f32const(3.0f32)
        } else {
            builder.ins().f64const(3.0f64)
        };

        let x_minus_low = builder.ins().fsub(x, low);
        let high_minus_low = builder.ins().fsub(high, low);
        let t_unclamped = builder.ins().fdiv(x_minus_low, high_minus_low);

        let t = Self::emit_math_clamp(builder, ctx, ty, is_f32, false, &[t_unclamped, zero, one])?;

        let t_squared = builder.ins().fmul(t, t);
        let two_t = builder.ins().fmul(two, t);
        let three_minus_two_t = builder.ins().fsub(three, two_t);
        Ok(builder.ins().fmul(t_squared, three_minus_two_t))
    }

    /// `step(edge, x)`: returns 1.0 if x >= edge, else 0.0.
    fn emit_math_step(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        arg_values: &[Value],
    ) -> Result<Value, CodegenError> {
        if arg_values.len() != 2 {
            return Err(CodegenError::Internal(format!(
                "step expects exactly two arguments, got {}",
                arg_values.len()
            )));
        }
        if !ty.is_float() {
            return Err(CodegenError::Internal(
                "step expects float arguments".to_string(),
            ));
        }
        let edge = arg_values[0];
        let x = arg_values[1];
        let zero = if ty == cl_types::F32 {
            builder.ins().f32const(0.0f32)
        } else {
            builder.ins().f64const(0.0f64)
        };
        let one = if ty == cl_types::F32 {
            builder.ins().f32const(1.0f32)
        } else {
            builder.ins().f64const(1.0f64)
        };
        let cmp = builder.ins().fcmp(FloatCC::GreaterThanOrEqual, x, edge);
        Ok(builder.ins().select(cmp, one, zero))
    }

    /// `sign(x)`: returns -1.0, 0.0, or 1.0 based on sign of x.
    fn emit_math_sign(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        val: Value,
    ) -> Result<Value, CodegenError> {
        if !ty.is_float() {
            return Err(CodegenError::Internal(
                "sign expects float arguments".to_string(),
            ));
        }
        let zero = if ty == cl_types::F32 {
            builder.ins().f32const(0.0f32)
        } else {
            builder.ins().f64const(0.0f64)
        };
        let one = if ty == cl_types::F32 {
            builder.ins().f32const(1.0f32)
        } else {
            builder.ins().f64const(1.0f64)
        };
        let neg_one = if ty == cl_types::F32 {
            builder.ins().f32const(-1.0f32)
        } else {
            builder.ins().f64const(-1.0f64)
        };

        let is_negative = builder.ins().fcmp(FloatCC::LessThan, val, zero);
        let is_positive = builder.ins().fcmp(FloatCC::GreaterThan, val, zero);

        let if_negative = builder.ins().select(is_negative, neg_one, zero);
        Ok(builder.ins().select(is_positive, one, if_negative))
    }

    /// Translate an operand to a Cranelift value.
    ///
    /// When `expected_ty` is Some, it is used by `read_place` to resolve
    /// the correct load width for enum/Option field projections.
    pub(crate) fn translate_operand(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        operand: &Operand,
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
        expected_ty: Option<&crate::ast::types::Type>,
    ) -> Result<Value, CodegenError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                Self::read_place(builder, ctx, place, locals, type_ctx, expected_ty)
            }

            Operand::Constant(constant) => {
                Self::translate_constant(builder, ctx, constant, type_ctx)
            }
            Operand::Function(function) => {
                Self::translate_function_operand(builder, ctx, function, type_ctx)
            }
        }
    }
    /// Translate a constant to a Cranelift value.
    pub(crate) fn translate_constant(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        constant: &Constant,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let cl_type = translate_type(&constant.ty, ptr_type);

        match &constant.literal {
            Literal::Integer(int_lit) => Self::translate_int_literal(builder, int_lit, cl_type),
            Literal::Float(float_lit) => {
                Ok(Self::translate_float_literal(builder, float_lit, cl_type))
            }
            Literal::Boolean(val) => {
                Ok(builder.ins().iconst(cl_types::I8, if *val { 1 } else { 0 }))
            }
            // `None` is the null optional, a pointer-sized word. Written at a
            // narrower width it would fill one byte of the slot it is stored
            // in, and a read of the whole word would see the rest as a pointer.
            Literal::None => Ok(builder.ins().iconst(ptr_type, 0)),
            Literal::String(s) => Self::translate_string_literal(builder, ctx, s, ptr_type),
            Literal::Identifier(name) => {
                Self::translate_identifier_literal(builder, ctx, name, &constant.ty, type_ctx)
            }
            Literal::Regex(_) => Err(CodegenError::Internal(
                "Regex literal reached codegen; MIR lowering must replace every regex literal with a call of its `@regex_literal` method"
                    .to_string(),
            )),
        }
    }

    /// Materialize an integer literal as a Cranelift value.
    ///
    /// A 128-bit slot is built via `iconcat` of lo/hi `I64` halves whatever the
    /// literal's own width, because there is no `iconst` at that width: a small
    /// literal written into a 128-bit slot (`let a i128 = 1`) reaches here as a
    /// narrow variant and still has to be materialized as sixteen bytes. The
    /// value is extended by its own signedness first, so a negative literal
    /// fills the upper half with ones rather than zeros. Narrower slots
    /// sign-extend to `i64` then `iconst` to the declared `cl_type`.
    fn translate_int_literal(
        builder: &mut FunctionBuilder,
        int_lit: &IntegerLiteral,
        cl_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        if cl_type == cl_types::I128 {
            let bits = match int_lit {
                // Taken as written rather than through `i128`, whose range ends
                // halfway through this one.
                IntegerLiteral::U128(v) => *v,
                other => other.to_i128() as u128,
            };
            let lo = (bits & 0xFFFF_FFFF_FFFF_FFFF) as i64;
            let hi = (bits >> 64) as i64;
            let lo_val = builder.ins().iconst(cl_types::I64, lo);
            let hi_val = builder.ins().iconst(cl_types::I64, hi);
            return Ok(builder.ins().iconcat(lo_val, hi_val));
        }
        // A literal parsed at 128 bits because of its magnitude — `10000000000000000000`
        // does not fit an `i64` — but recorded at a narrower declared type is
        // materialized at that type: the checker has already judged it fits,
        // and a 128-bit value stored into a 64-bit slot writes past it.
        match int_lit {
            IntegerLiteral::I128(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::U128(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::I8(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::I16(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::I32(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::I64(v) => Ok(builder.ins().iconst(cl_type, *v)),
            IntegerLiteral::U8(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::U16(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::U32(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
            IntegerLiteral::U64(v) => Ok(builder.ins().iconst(cl_type, *v as i64)),
        }
    }

    /// Materialize a float literal. Uses the declared `cl_type` rather than
    /// the literal's intrinsic type so the value matches the variable
    /// declaration (e.g. an `f64` literal in an `F32` slot).
    fn translate_float_literal(
        builder: &mut FunctionBuilder,
        float_lit: &FloatLiteral,
        cl_type: cl_types::Type,
    ) -> Value {
        let val_f64 = match float_lit {
            FloatLiteral::F32(bits) => f32::from_bits(*bits) as f64,
            FloatLiteral::F64(bits) => f64::from_bits(*bits),
        };
        if cl_type == cl_types::F32 {
            builder.ins().f32const(val_f64 as f32)
        } else {
            builder.ins().f64const(val_f64)
        }
    }

    /// Materialize a string literal as a pointer to an immortal `MiriString`
    /// static data block. The data block is declared once per unique literal
    /// (deduplicated through `ctx.statics`); the actual bytes and RC
    /// header are written later by `define_string_literals` in `mod.rs`.
    /// Returns a pointer past the RC header (a valid `*const MiriString`).
    fn translate_string_literal(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        s: &str,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let index = ctx.statics.string_literals.index_of(s);

        let struct_symbol = Symbol::string_literal(index, StringLiteralPart::Object).link_name();
        let struct_id = ctx
            .module
            .declare_data(&struct_symbol, Linkage::Export, false, false)
            .map_err(|e| CodegenError::declare_function(struct_symbol.clone(), e.to_string()))?;
        let struct_gv = ctx.module.declare_data_in_func(struct_id, builder.func);
        let struct_addr = builder.ins().symbol_value(ptr_type, struct_gv);
        Ok(builder
            .ins()
            .iadd_imm_s(struct_addr, constant_tables::reference_offset(ptr_type)?))
    }

    /// Identifier-typed constants: for function-typed identifiers (lambdas,
    /// named function references), declare the symbol as an import using the
    /// signature carried in the constant's type and return its `func_addr`.
    /// Non-function identifiers fall back to a null pointer placeholder.
    fn translate_identifier_literal(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        ty: &crate::ast::types::Type,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let TypeKind::Function(data) = &ty.kind else {
            return Ok(builder.ins().iconst(type_ctx.ptr_type, 0));
        };
        Self::function_address(builder, ctx, name, data, type_ctx)
    }

    /// A function named as a value: its address. A function operand whose type
    /// carries no signature has no address to take; materializing it as a null
    /// pointer would hand the program a function it crashes calling, so it is
    /// an internal error.
    fn translate_function_operand(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        function: &FunctionConstant,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let TypeKind::Function(data) = &function.ty.kind else {
            return Err(CodegenError::Internal(format!(
                "the function {} is read as a value, but its operand carries no function type",
                function.symbol
            )));
        };
        let name = function.symbol.link_name();
        Self::function_address(builder, ctx, &name, data, type_ctx)
    }

    /// Declare `name` as an import with the signature `data` spells and take
    /// its address.
    fn function_address(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        data: &crate::ast::types::FunctionTypeData,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let call_conv = builder.func.signature.call_conv;
        let sig = function_type_signature(data, &[], type_ctx.values, call_conv, ptr_type);
        Self::declared_function_address(builder, ctx, name, &sig, ptr_type)
    }

    /// Declare `name` as an import under `sig` and take its address.
    fn declared_function_address(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &str,
        sig: &Signature,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        Self::refuse_value_signature_mismatch(ctx, name, sig)?;
        let func_id = ctx
            .module
            .declare_function(name, Linkage::Import, sig)
            .map_err(|e| CodegenError::declare_function(name.to_string(), e.to_string()))?;
        let func_ref = ctx.module.declare_func_in_func(func_id, builder.func);
        Ok(builder.ins().func_addr(ptr_type, func_ref))
    }
    /// Refuse a function value or closure pointer to `name` typed with `sig`
    /// when the body named `name` is defined under another signature.
    ///
    /// A call through the value is made under `sig`, with no declaration to
    /// check it against, so a result its body returns in registers and the
    /// caller expects through a slot, or the other way round, would be read
    /// from the wrong place. Every body is declared before any is translated,
    /// so the body's own signature is known here.
    fn refuse_value_signature_mismatch(
        ctx: &ModuleCtx,
        name: &str,
        sig: &Signature,
    ) -> Result<(), CodegenError> {
        match Self::lookup_predeclared_sig(ctx, Some(name)) {
            Some(defined) if defined != *sig => Err(CodegenError::Internal(format!(
                "`{name}` is taken as a function value called as {sig}, but its body is \
                 defined as {defined}"
            ))),
            Some(_) | None => Ok(()),
        }
    }

    /// Translate a closure aggregate into a heap-allocated closure struct.
    ///
    /// Layout: [size][RC=1], then the [`ClosureHeader`] — the function and
    /// the environment's drop thunk — and each capture in the slot the
    /// closure's [`EnvLayout`] gives it. The returned value is the payload
    /// pointer.
    ///
    /// [`ClosureHeader`]: crate::abi::layout::ClosureHeader
    /// [`EnvLayout`]: crate::mir::type_facts::EnvLayout
    fn translate_closure_aggregate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        closure: &Symbol,
        fn_type: &crate::ast::types::Type,
        capture_ops: &[Operand],
        locals: &HashMap<Local, Variable>,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let word = ptr_type.bytes() as i32;
        let env = Self::built_closure_env(closure, capture_ops.len(), type_ctx)?;
        let capture_vals: Vec<Value> = capture_ops
            .iter()
            .map(|op| Self::translate_operand(builder, ctx, op, locals, type_ctx, None))
            .collect::<Result<_, _>>()?;

        let payload_bytes = closure_payload_offset(env.layout.captures_bytes, word)?;
        let payload_ptr =
            Self::alloc_closure_payload(builder, ctx, i64::from(payload_bytes), ptr_type)?;
        let fn_ptr =
            Self::declare_closure_fn_ptr(builder, ctx, &closure.link_name(), fn_type, type_ctx)?;
        let drop_fn = Self::environment_drop_word(builder, ctx, closure, env, ptr_type)?;
        for (value, index) in [
            (fn_ptr, abi::CLOSURE_FUNCTION),
            (drop_fn, abi::CLOSURE_DROP),
        ] {
            builder.ins().store(
                MemFlagsData::new(),
                value,
                payload_ptr,
                header_offset(index, word),
            );
        }
        for (index, (value, slot)) in capture_vals.into_iter().zip(&env.layout.slots).enumerate() {
            let found = builder.func.dfg.value_type(value);
            if found != capture_slot_type(&slot.held, ptr_type) {
                return Err(CodegenError::Internal(format!(
                    "capture {index} of {} is built from a {found} value, but its slot holds {:?}",
                    closure.written(),
                    slot.held
                )));
            }
            Self::store_capture(builder, payload_ptr, value, slot, word)?;
        }
        Ok(payload_ptr)
    }

    /// Store `value` into the capture slot `slot` of the closure payload at
    /// `payload_ptr`, as the slot holds it: a word or scalar in place, a value
    /// held as its bytes copied in whole from the address `value` holds.
    fn store_capture(
        builder: &mut FunctionBuilder,
        payload_ptr: Value,
        value: Value,
        slot: &CaptureSlot,
        word: i32,
    ) -> Result<(), CodegenError> {
        let offset = closure_payload_offset(slot.offset, word)?;
        match &slot.held {
            CaptureHeld::Bytes(layout) => {
                let dest = builder.ins().iadd_imm_s(payload_ptr, i64::from(offset));
                copy_value(builder, value, dest, layout);
            }
            CaptureHeld::Scalar(_) | CaptureHeld::Word => {
                builder
                    .ins()
                    .store(MemFlagsData::new(), value, payload_ptr, offset);
            }
        }
        Ok(())
    }

    /// The environment of the closure `closure` a value is built of from
    /// `captures` operands, as the type facts settled it.
    fn built_closure_env<'f>(
        closure: &Symbol,
        captures: usize,
        type_ctx: &TypeCtx<'f>,
    ) -> Result<&'f ClosureEnv, CodegenError> {
        let env = type_ctx.facts.closure_env(closure).ok_or_else(|| {
            CodegenError::Internal(format!(
                "a value of {} is built, but the type facts hold no environment for it",
                closure.written()
            ))
        })?;
        if env.layout.slots.len() != captures {
            return Err(CodegenError::Internal(format!(
                "a value of {} is built from {captures} captures, but its environment holds {}",
                closure.written(),
                env.layout.slots.len()
            )));
        }
        Ok(env)
    }

    /// The word a closure's header holds for its environment's drop thunk:
    /// the thunk's address, or null when releasing the environment releases
    /// nothing and the closure is freed in place.
    fn environment_drop_word(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        closure: &Symbol,
        env: &ClosureEnv,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        if !env.plan.releases_anything() {
            return Ok(builder.ins().iconst(ptr_type, 0));
        }
        let thunk = Symbol::environment_thunk(ThunkKind::Drop, closure);
        Self::drop_thunk_addr(builder, ctx, &thunk, ptr_type)
    }

    /// Heap-allocate `[size][RC]` followed by a `payload_bytes` payload (the
    /// closure header, then the captures). Initializes RC = 1; the runtime
    /// wrote the size word its release reads back, and reported the block to
    /// the heap guard as a class block. Returns the payload pointer, past both
    /// words.
    fn alloc_closure_payload(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        payload_bytes: i64,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let ptr_size = ptr_type.bytes() as i64;
        let total_size = 2 * ptr_size + payload_bytes;
        let size_val = builder.ins().iconst(ptr_type, total_size);
        let raw_ptr = Self::call_rt_block_alloc(builder, ctx, size_val)?;

        let null = builder.ins().iconst(ptr_type, 0);
        let is_null = builder.ins().icmp(IntCC::Equal, raw_ptr, null);
        builder.ins().trapnz(is_null, OOM_TRAP_CODE);

        let one = builder.ins().iconst(ptr_type, 1);
        builder
            .ins()
            .store(MemFlagsData::new(), one, raw_ptr, ptr_size as i32);

        Ok(builder.ins().iadd_imm_s(raw_ptr, 2 * ptr_size))
    }

    /// Build the lambda's Cranelift signature (`env_ptr` first, then user
    /// params) and declare it as `Linkage::Import`, returning its address.
    fn declare_closure_fn_ptr(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        lambda_name: &str,
        fn_type: &crate::ast::types::Type,
        type_ctx: &TypeCtx,
    ) -> Result<Value, CodegenError> {
        let ptr_type = type_ctx.ptr_type;
        let call_conv = builder.func.signature.call_conv;
        let env = [Passing::Word(ptr_type)];
        let sig = if let TypeKind::Function(data) = &fn_type.kind {
            function_type_signature(data, &env, type_ctx.values, call_conv, ptr_type)
        } else {
            miri_signature(call_conv, ptr_type, &env, Returning::Nothing)
        };
        Self::declared_function_address(builder, ctx, lambda_name, &sig, ptr_type)
    }

    /// Translate a binary operation.
    ///
    /// `is_unsigned` indicates whether the operands are unsigned integer types.
    /// This affects comparison direction, division, shift, and widening behavior.
    pub(crate) fn translate_binop(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: BinOp,
        lhs: Value,
        rhs: Value,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        let (lhs, rhs, ty) = Self::widen_binop_operands(builder, lhs, rhs, is_unsigned);
        let is_float = ty.is_float();
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                Self::translate_binop_arith(builder, ctx, op, lhs, rhs, ty, is_float, is_unsigned)
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => Ok(
                Self::translate_binop_bitwise(builder, op, lhs, rhs, is_unsigned),
            ),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => Ok(
                Self::translate_binop_cmp(builder, op, lhs, rhs, is_float, is_unsigned),
            ),
            BinOp::Offset => Ok(builder.ins().iadd(lhs, rhs)),
        }
    }

    /// Widen `lhs`/`rhs` to a common Cranelift type so the following binop
    /// instruction sees matched operand widths. Integer pairs use
    /// `uextend`/`sextend`; float pairs use `fpromote`. Returns the matched
    /// pair plus their shared type.
    fn widen_binop_operands(
        builder: &mut FunctionBuilder,
        lhs: Value,
        rhs: Value,
        is_unsigned: bool,
    ) -> (Value, Value, cl_types::Type) {
        let lhs_ty = builder.func.dfg.value_type(lhs);
        let rhs_ty = builder.func.dfg.value_type(rhs);
        if lhs_ty == rhs_ty {
            return (lhs, rhs, lhs_ty);
        }
        if !lhs_ty.is_float() && !rhs_ty.is_float() {
            if lhs_ty.bits() > rhs_ty.bits() {
                let rhs = if is_unsigned {
                    builder.ins().uextend(lhs_ty, rhs)
                } else {
                    builder.ins().sextend(lhs_ty, rhs)
                };
                return (lhs, rhs, lhs_ty);
            }
            let lhs = if is_unsigned {
                builder.ins().uextend(rhs_ty, lhs)
            } else {
                builder.ins().sextend(rhs_ty, lhs)
            };
            return (lhs, rhs, rhs_ty);
        }
        if lhs_ty.is_float() && rhs_ty.is_float() {
            if lhs_ty.bits() > rhs_ty.bits() {
                let rhs = builder.ins().fpromote(lhs_ty, rhs);
                return (lhs, rhs, lhs_ty);
            }
            let lhs = builder.ins().fpromote(rhs_ty, lhs);
            return (lhs, rhs, rhs_ty);
        }
        (lhs, rhs, lhs_ty)
    }

    /// An integer constant at `ty`, whatever width that is.
    ///
    /// `iconst` exists only up to 64 bits — the verifier rejects any wider
    /// control type outright — so a 128-bit constant is assembled from its two
    /// halves. Every constant a 128-bit operand is compared against has to come
    /// from here; building one directly is what takes the compiler down.
    pub(crate) fn int_const_at(
        builder: &mut FunctionBuilder,
        ty: cl_types::Type,
        value: i128,
    ) -> Value {
        if ty != cl_types::I128 {
            return builder.ins().iconst(ty, value as i64);
        }
        let lo = builder
            .ins()
            .iconst(cl_types::I64, (value as u128 & u64::MAX as u128) as i64);
        let hi = builder
            .ins()
            .iconst(cl_types::I64, ((value as u128) >> 64) as i64);
        builder.ins().iconcat(lo, hi)
    }

    /// Emits a 128-bit division or remainder as a call to the runtime.
    ///
    /// There is no instruction at this width: the backend lowers the narrower
    /// widths to a hardware divide and has nothing to lower this to, so asking
    /// for one fails while the function is still being compiled. The operands go
    /// over as their two 64-bit halves and the result comes back through a stack
    /// slot, so neither side has to agree about which register pair a 128-bit
    /// value would arrive in.
    ///
    /// Division by zero is already refused before this is reached, and the
    /// runtime wraps the one overflowing case the way the narrower widths do, so
    /// no guard is emitted around the call.
    fn emit_int128_div_or_rem(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        name: &'static str,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, CodegenError> {
        let ptr_type = ctx.module.isa().pointer_type();
        let (lhs_lo, lhs_hi) = builder.ins().isplit(lhs);
        let (rhs_lo, rhs_hi) = builder.ins().isplit(rhs);

        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 4));
        let out = builder.ins().stack_addr(ptr_type, slot, 0);

        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name,
                param_types: &[
                    cl_types::I64,
                    cl_types::I64,
                    cl_types::I64,
                    cl_types::I64,
                    ptr_type,
                ],
                return_types: &[],
                args: &[lhs_lo, lhs_hi, rhs_lo, rhs_hi, out],
            },
        )?;

        let lo = builder.ins().stack_load(ptr_type, cl_types::I64, slot, 0);
        let hi = builder.ins().stack_load(ptr_type, cl_types::I64, slot, 8);
        Ok(builder.ins().iconcat(lo, hi))
    }

    /// True when a cast converts between a 128-bit integer and a float, which
    /// the backend has no instruction for.
    pub(crate) fn is_int128_float_pair(from_ty: cl_types::Type, to_ty: cl_types::Type) -> bool {
        (from_ty == cl_types::I128 && to_ty.is_float())
            || (from_ty.is_float() && to_ty == cl_types::I128)
    }

    /// Convert between a 128-bit integer and a float through the runtime.
    ///
    /// A float converts by truncating toward zero and saturating at the
    /// integer's bounds, NaN to zero, as the narrower widths do; a 32-bit float
    /// is widened first, which is exact. `is_unsigned` names the integer side.
    fn emit_int128_float_cast(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        value: Value,
        to_ty: cl_types::Type,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        if to_ty == cl_types::I128 {
            return Self::emit_float_to_int128(builder, ctx, value, is_unsigned);
        }
        let name = match (is_unsigned, to_ty == cl_types::F32) {
            (false, false) => rt::I128_TO_F64,
            (true, false) => rt::U128_TO_F64,
            (false, true) => rt::I128_TO_F32,
            (true, true) => rt::U128_TO_F32,
        };
        let (lo, hi) = builder.ins().isplit(value);
        let call = Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name,
                param_types: &[cl_types::I64, cl_types::I64],
                return_types: &[to_ty],
                args: &[lo, hi],
            },
        )?;
        Ok(builder.inst_results(call)[0])
    }

    /// Convert a float to a 128-bit integer through the runtime, which writes
    /// the result's two halves to a stack slot.
    fn emit_float_to_int128(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        value: Value,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        let ptr_type = ctx.module.isa().pointer_type();
        let value = if builder.func.dfg.value_type(value) == cl_types::F32 {
            builder.ins().fpromote(cl_types::F64, value)
        } else {
            value
        };
        let name = if is_unsigned {
            rt::F64_TO_U128
        } else {
            rt::F64_TO_I128
        };
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 4));
        let out = builder.ins().stack_addr(ptr_type, slot, 0);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name,
                param_types: &[cl_types::F64, ptr_type],
                return_types: &[],
                args: &[value, out],
            },
        )?;
        let lo = builder.ins().stack_load(ptr_type, cl_types::I64, slot, 0);
        let hi = builder.ins().stack_load(ptr_type, cl_types::I64, slot, 8);
        Ok(builder.ins().iconcat(lo, hi))
    }

    /// Emits an explicit branch: if `rhs == 0`, call `miri_rt_div_by_zero_panic`
    /// (which prints the runtime error and `_exit(1)`s) then trap as unreachable;
    /// otherwise fall through to the continuation block. Avoids Cranelift `trapz`
    /// so the process terminates via clean exit instead of SIGTRAP/SIGILL — keeps
    /// macOS `ReportCrash` from spawning under parallel test load.
    fn emit_div_by_zero_check(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        rhs: Value,
        ty: cl_types::Type,
    ) -> Result<(), CodegenError> {
        let zero = Self::int_const_at(builder, ty, 0);
        let is_zero = builder.ins().icmp(IntCC::Equal, rhs, zero);

        let panic_block = builder.create_block();
        let cont_block = builder.create_block();
        builder
            .ins()
            .brif(is_zero, panic_block, &[], cont_block, &[]);

        builder.switch_to_block(panic_block);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: rt::DIV_BY_ZERO_PANIC,
                param_types: &[],
                return_types: &[],
                args: &[],
            },
        )?;
        // `miri_rt_div_by_zero_panic` is `noreturn` semantically; the helper
        // calls `_exit(1)`. Emit a trap here only to terminate the block
        // unreachably so the Cranelift verifier is happy.
        builder.ins().trap(TrapCode::unwrap_user(1));
        builder.seal_block(panic_block);

        builder.switch_to_block(cont_block);
        builder.seal_block(cont_block);
        Ok(())
    }

    /// Emit an integer `+`, `-` or `*` that ends the program with the
    /// integer-overflow trap when its result does not fit `ty`, rather than
    /// wrapping. Signedness picks the overflow test; a 128-bit product has no
    /// checked instruction and is computed by the runtime, which traps itself.
    ///
    /// TODO: the branch is on the overflow flag, but Cranelift's aarch64
    /// lowering materializes that flag (`cset`, `uxtb`, `cbnz`) instead of
    /// branching on it (`b.vs`), so each check is four instructions in hot
    /// index arithmetic. The fix belongs in Cranelift's lowering rules.
    #[allow(clippy::too_many_arguments)]
    fn emit_checked_int_op(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: BinOp,
        lhs: Value,
        rhs: Value,
        ty: cl_types::Type,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        // The in-bounds pass takes a sum of non-negative integers to be
        // non-negative because this traps on overflow; arithmetic that wraps
        // must clear the constant, which turns that rule off.
        const _: () =
            assert!(crate::mir::analysis::non_negative::INTEGER_ARITHMETIC_TRAPS_ON_OVERFLOW);
        if op == BinOp::Mul && ty == cl_types::I128 {
            let name = if is_unsigned {
                rt::U128_MUL
            } else {
                rt::I128_MUL
            };
            return Self::emit_int128_div_or_rem(builder, ctx, name, lhs, rhs);
        }
        let (result, overflowed) = match (op, is_unsigned) {
            (BinOp::Add, false) => builder.ins().sadd_overflow(lhs, rhs),
            (BinOp::Add, true) => builder.ins().uadd_overflow(lhs, rhs),
            (BinOp::Sub, false) => builder.ins().ssub_overflow(lhs, rhs),
            (BinOp::Sub, true) => builder.ins().usub_overflow(lhs, rhs),
            (BinOp::Mul, false) => builder.ins().smul_overflow(lhs, rhs),
            (BinOp::Mul, true) => builder.ins().umul_overflow(lhs, rhs),
            (other, _) => {
                return Err(CodegenError::Internal(format!(
                    "overflow-checked arithmetic reached with {:?}",
                    other
                )))
            }
        };
        Self::emit_overflow_trap_if(builder, ctx, overflowed)?;
        Ok(result)
    }

    /// Emit a signed `/` or `%` that ends the program with the integer-overflow
    /// trap when the dividend is the type's minimum and the divisor -1: the
    /// quotient is one past the maximum, and the remainder is computed by the
    /// same division. The check runs before `sdiv`/`srem`, which would otherwise
    /// fault in hardware. A 128-bit operand is divided by the runtime instead.
    /// A constant divisor other than 0 and -1 cannot overflow and gets no check.
    fn emit_checked_signed_div_or_rem(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: BinOp,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, CodegenError> {
        let ty = builder.func.dfg.value_type(lhs);
        if Self::is_constant_divisor(builder, rhs, ty) {
            return Ok(match op {
                BinOp::Rem => builder.ins().srem(lhs, rhs),
                _ => builder.ins().sdiv(lhs, rhs),
            });
        }
        let min = match ty {
            cl_types::I8 => i8::MIN as i128,
            cl_types::I16 => i16::MIN as i128,
            cl_types::I32 => i32::MIN as i128,
            cl_types::I64 => i64::MIN as i128,
            other => {
                return Err(CodegenError::Internal(format!(
                    "signed division reached with a {other} operand"
                )))
            }
        };
        let min_val = Self::int_const_at(builder, ty, min);
        let minus_one = Self::int_const_at(builder, ty, -1);
        let lhs_is_min = builder.ins().icmp(IntCC::Equal, lhs, min_val);
        let rhs_is_minus_one = builder.ins().icmp(IntCC::Equal, rhs, minus_one);
        let overflows = builder.ins().band(lhs_is_min, rhs_is_minus_one);
        Self::emit_overflow_trap_if(builder, ctx, overflows)?;
        Ok(match op {
            BinOp::Rem => builder.ins().srem(lhs, rhs),
            _ => builder.ins().sdiv(lhs, rhs),
        })
    }

    /// Whether `divisor` is an integer constant of type `ty` that is neither 0
    /// nor -1: a division by it can neither divide by zero nor overflow, so
    /// it needs no check for either. A 128-bit constant is not an `iconst` and
    /// keeps its checks.
    fn is_constant_divisor(builder: &FunctionBuilder, divisor: Value, ty: cl_types::Type) -> bool {
        use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};
        let ValueDef::Result(inst, _) = builder.func.dfg.value_def(divisor) else {
            return false;
        };
        let InstructionData::UnaryImm {
            opcode: Opcode::Iconst,
            imm,
        } = builder.func.dfg.insts[inst]
        else {
            return false;
        };
        let width = ty.bits();
        if width == 0 || width > 64 {
            return false;
        }
        let mask = u64::MAX >> (64 - width);
        let bits = (imm.bits() as u64) & mask;
        bits != 0 && bits != mask
    }

    /// Branch to the integer-overflow trap when `overflowed` is set; otherwise
    /// fall through. The trap is the runtime's, called like the division
    /// checks call theirs, so the program ends with a code and a sentence.
    pub(crate) fn emit_overflow_trap_if(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        overflowed: Value,
    ) -> Result<(), CodegenError> {
        let panic_block = builder.create_block();
        let cont_block = builder.create_block();
        builder
            .ins()
            .brif(overflowed, panic_block, &[], cont_block, &[]);
        builder.switch_to_block(panic_block);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: rt::INTEGER_OVERFLOW_PANIC,
                param_types: &[],
                return_types: &[],
                args: &[],
            },
        )?;
        builder.ins().trap(TrapCode::unwrap_user(1));
        builder.seal_block(panic_block);
        builder.switch_to_block(cont_block);
        builder.seal_block(cont_block);
        Ok(())
    }

    /// Emits an explicit branch: if `rhs == 0`, call `miri_rt_rem_by_zero_panic`
    /// (which prints the runtime error and `_exit(1)`s) then trap as unreachable;
    /// otherwise fall through to the continuation block. Avoids Cranelift `trapz`
    /// so the process terminates via clean exit instead of SIGTRAP/SIGILL — keeps
    /// macOS `ReportCrash` from spawning under parallel test load.
    fn emit_rem_by_zero_check(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        rhs: Value,
        ty: cl_types::Type,
    ) -> Result<(), CodegenError> {
        let zero = Self::int_const_at(builder, ty, 0);
        let is_zero = builder.ins().icmp(IntCC::Equal, rhs, zero);

        let panic_block = builder.create_block();
        let cont_block = builder.create_block();
        builder
            .ins()
            .brif(is_zero, panic_block, &[], cont_block, &[]);

        builder.switch_to_block(panic_block);
        Self::call_cached_func(
            builder,
            ctx.module,
            &mut ctx.cached_funcs,
            CallSite {
                name: rt::REM_BY_ZERO_PANIC,
                param_types: &[],
                return_types: &[],
                args: &[],
            },
        )?;
        // `miri_rt_rem_by_zero_panic` is `noreturn` semantically; the helper
        // calls `_exit(1)`. Emit a trap here only to terminate the block
        // unreachably so the Cranelift verifier is happy.
        builder.ins().trap(TrapCode::unwrap_user(1));
        builder.seal_block(panic_block);

        builder.switch_to_block(cont_block);
        builder.seal_block(cont_block);
        Ok(())
    }

    /// Emit `Add`/`Sub`/`Mul`/`Div`/`Rem` for the matched operand pair.
    /// Integer `Div`/`Rem` check for division by zero by calling
    /// `miri_rt_div_by_zero_panic` (a clean `_exit(1)`) rather than emitting a
    /// Cranelift `trapz` hardware-trap instruction. Float `Rem` goes via libm
    /// `fmod`/`fmodf` because Cranelift has no native fp remainder.
    #[allow(clippy::too_many_arguments)]
    fn translate_binop_arith(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        op: BinOp,
        lhs: Value,
        rhs: Value,
        ty: cl_types::Type,
        is_float: bool,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        let result = match op {
            BinOp::Add if is_float => builder.ins().fadd(lhs, rhs),
            BinOp::Add => {
                return Self::emit_checked_int_op(builder, ctx, op, lhs, rhs, ty, is_unsigned)
            }
            BinOp::Sub if is_float => builder.ins().fsub(lhs, rhs),
            BinOp::Sub => {
                return Self::emit_checked_int_op(builder, ctx, op, lhs, rhs, ty, is_unsigned)
            }
            BinOp::Mul if is_float => builder.ins().fmul(lhs, rhs),
            BinOp::Mul => {
                return Self::emit_checked_int_op(builder, ctx, op, lhs, rhs, ty, is_unsigned)
            }
            BinOp::Div if is_float => builder.ins().fdiv(lhs, rhs),
            BinOp::Div => {
                if !Self::is_constant_divisor(builder, rhs, ty) {
                    Self::emit_div_by_zero_check(builder, ctx, rhs, ty)?;
                }
                if ty == cl_types::I128 {
                    let name = if is_unsigned {
                        rt::U128_DIV
                    } else {
                        rt::I128_DIV
                    };
                    return Self::emit_int128_div_or_rem(builder, ctx, name, lhs, rhs);
                }
                if is_unsigned {
                    builder.ins().udiv(lhs, rhs)
                } else {
                    return Self::emit_checked_signed_div_or_rem(
                        builder,
                        ctx,
                        BinOp::Div,
                        lhs,
                        rhs,
                    );
                }
            }
            BinOp::Rem if is_float => return Self::emit_float_rem(builder, ctx, ty, lhs, rhs),
            BinOp::Rem => {
                if !Self::is_constant_divisor(builder, rhs, ty) {
                    Self::emit_rem_by_zero_check(builder, ctx, rhs, ty)?;
                }
                if ty == cl_types::I128 {
                    let name = if is_unsigned {
                        rt::U128_REM
                    } else {
                        rt::I128_REM
                    };
                    return Self::emit_int128_div_or_rem(builder, ctx, name, lhs, rhs);
                }
                if is_unsigned {
                    builder.ins().urem(lhs, rhs)
                } else {
                    return Self::emit_checked_signed_div_or_rem(
                        builder,
                        ctx,
                        BinOp::Rem,
                        lhs,
                        rhs,
                    );
                }
            }
            BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::Offset => {
                return Err(CodegenError::Internal(format!(
                    "internal codegen error: {:?} routed to arithmetic branch",
                    op
                )))
            }
        };
        Ok(result)
    }

    /// Float remainder via libm `fmod` / `fmodf`. Cranelift has no native fp
    /// remainder instruction; the runtime FFI is the only correct path.
    fn emit_float_rem(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        ty: cl_types::Type,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, CodegenError> {
        let func_name: &'static str = if ty == cl_types::F32 { "fmodf" } else { "fmod" };
        let mut sig = cranelift_codegen::ir::Signature::new(builder.func.signature.call_conv);
        sig.params.push(cranelift_codegen::ir::AbiParam::new(ty));
        sig.params.push(cranelift_codegen::ir::AbiParam::new(ty));
        sig.returns.push(cranelift_codegen::ir::AbiParam::new(ty));

        let func_id = ctx
            .module
            .declare_function(func_name, Linkage::Import, &sig)
            .map_err(|e| CodegenError::declare_function(func_name, e.to_string()))?;
        let local_func = ctx.module.declare_func_in_func(func_id, builder.func);
        let call = builder.ins().call(local_func, &[lhs, rhs]);
        Ok(builder.inst_results(call)[0])
    }

    /// Emit `BitAnd`/`BitOr`/`BitXor`/`Shl`/`Shr` for matched operand widths.
    /// `Shr` picks logical vs arithmetic right-shift on signedness.
    fn translate_binop_bitwise(
        builder: &mut FunctionBuilder,
        op: BinOp,
        lhs: Value,
        rhs: Value,
        is_unsigned: bool,
    ) -> Value {
        match op {
            BinOp::BitAnd => builder.ins().band(lhs, rhs),
            BinOp::BitOr => builder.ins().bor(lhs, rhs),
            BinOp::BitXor => builder.ins().bxor(lhs, rhs),
            BinOp::Shl => builder.ins().ishl(lhs, rhs),
            BinOp::Shr if is_unsigned => builder.ins().ushr(lhs, rhs),
            BinOp::Shr => builder.ins().sshr(lhs, rhs),
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::Offset => unreachable!(
                "translate_binop_bitwise called with non-bitwise op {:?}",
                op
            ),
        }
    }

    /// Emit a comparison binop. Result is `I8` (bool). Picks the right
    /// `FloatCC` / signed-or-unsigned `IntCC` variant per operand kind.
    fn translate_binop_cmp(
        builder: &mut FunctionBuilder,
        op: BinOp,
        lhs: Value,
        rhs: Value,
        is_float: bool,
        is_unsigned: bool,
    ) -> Value {
        let (fcc, icc) = match op {
            BinOp::Eq => (FloatCC::Equal, IntCC::Equal),
            BinOp::Ne => (FloatCC::NotEqual, IntCC::NotEqual),
            BinOp::Lt => (
                FloatCC::LessThan,
                if is_unsigned {
                    IntCC::UnsignedLessThan
                } else {
                    IntCC::SignedLessThan
                },
            ),
            BinOp::Le => (
                FloatCC::LessThanOrEqual,
                if is_unsigned {
                    IntCC::UnsignedLessThanOrEqual
                } else {
                    IntCC::SignedLessThanOrEqual
                },
            ),
            BinOp::Gt => (
                FloatCC::GreaterThan,
                if is_unsigned {
                    IntCC::UnsignedGreaterThan
                } else {
                    IntCC::SignedGreaterThan
                },
            ),
            BinOp::Ge => (
                FloatCC::GreaterThanOrEqual,
                if is_unsigned {
                    IntCC::UnsignedGreaterThanOrEqual
                } else {
                    IntCC::SignedGreaterThanOrEqual
                },
            ),
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Offset => {
                unreachable!("translate_binop_cmp called with non-comparison op {:?}", op)
            }
        };
        if is_float {
            builder.ins().fcmp(fcc, lhs, rhs)
        } else {
            builder.ins().icmp(icc, lhs, rhs)
        }
    }
    /// Whether the operand's value is an unsigned integer, so that widening it
    /// fills the new bytes with zeros and comparing it orders it as unsigned.
    ///
    /// The projected type decides this: a place read through a field or an index
    /// has the type of what it reaches, not of the local it starts from. Judging
    /// by the base local instead treats every projected read as signed, so an
    /// unsigned value with its top bit set becomes a negative number — `200`
    /// held in a `u8` field reads back as `-56`.
    pub(crate) fn operand_is_unsigned(
        operand: &Operand,
        type_ctx: &TypeCtx,
    ) -> Result<bool, CodegenError> {
        Ok(Self::is_unsigned_type_kind(&Self::operand_projected_kind(
            operand, type_ctx,
        )?))
    }

    /// The type an operand's value actually has, resolving field and index
    /// projections rather than reporting the base local's type.
    pub(crate) fn operand_projected_kind(
        operand: &Operand,
        type_ctx: &TypeCtx,
    ) -> Result<TypeKind, CodegenError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                Self::resolve_projected_type_kind(place, type_ctx)
            }
            Operand::Constant(constant) => Ok(constant.ty.kind.clone()),
            Operand::Function(function) => Ok(function.ty.kind.clone()),
        }
    }

    /// Returns the TypeKind of an operand.
    ///
    /// Note: this is the *base* local's type and ignores any projection on the
    /// place. A `Copy(t.0)` whose base local is `Tuple<int>` reports
    /// `Tuple<int>` even though the projected value is an `int`. Callers that
    /// branch on aggregate shape must guard with `operand_has_no_projection`.
    fn operand_type_kind<'b>(operand: &'b Operand, type_ctx: &'b TypeCtx) -> &'b TypeKind {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                &type_ctx.local_types[place.local.0].kind
            }
            Operand::Constant(c) => &c.ty.kind,
            Operand::Function(function) => &function.ty.kind,
        }
    }

    /// True when an operand references the whole base local rather than a
    /// projected component (field / index / deref). Used to gate code paths
    /// that interpret the operand's value as a full aggregate.
    pub fn operand_has_no_projection(operand: &Operand) -> bool {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => place.projection.is_empty(),
            Operand::Constant(_) | Operand::Function(_) => true,
        }
    }

    /// Whether the two values held as their bytes at `lhs` and `rhs`, laid
    /// out as `layout` from `offset` on, are equal: every scalar compared as
    /// `==` compares it — a float as a number, so `-0.0` equals `0.0` and NaN
    /// equals nothing — and every nested value member by member, never by
    /// its bytes, whose padding is unspecified. An enum compares the fields
    /// of the variant its tag names.
    pub(crate) fn held_value_equality(
        builder: &mut FunctionBuilder,
        lhs: Value,
        rhs: Value,
        layout: &ValueLayout,
        offset: u32,
    ) -> Result<Value, CodegenError> {
        match &layout.shape {
            LayoutShape::Optional => {
                Self::held_optional_equality(builder, lhs, rhs, layout, offset)
            }
            LayoutShape::Enum { .. } => {
                Self::held_enum_equality(builder, (lhs, rhs), layout, offset)
            }
            LayoutShape::Record => {
                let mut result = builder.ins().iconst(cranelift_codegen::ir::types::I8, 1);
                for field in &layout.fields {
                    let member = (offset + field.offset, &field.repr);
                    let field_eq = Self::held_member_equality(builder, (lhs, rhs), member)?;
                    result = builder.ins().band(result, field_eq);
                }
                Ok(result)
            }
        }
    }

    /// Whether the member `repr` at `at` of the two values held as their
    /// bytes at `lhs` and `rhs` is equal. A counted member is equal when both
    /// name one block, which settles only that the two are equal: MIR compares
    /// what two blocks hold where this answers no. A tag is no member of its own —
    /// only an optional's layout holds one, compared with its payload — so it
    /// compares equal here. An enum's payload column says nothing without the
    /// tag naming its variant, and is compared only through its enum.
    pub(crate) fn held_member_equality(
        builder: &mut FunctionBuilder,
        (lhs, rhs): (Value, Value),
        (at, repr): (u32, &FieldRepr),
    ) -> Result<Value, CodegenError> {
        match repr {
            FieldRepr::Scalar(scalar) => {
                let ty = crate::codegen::cranelift::value_locals::scalar_type(*scalar);
                let at = at as i32;
                let left = builder.ins().load(ty, MemFlagsData::new(), lhs, at);
                let right = builder.ins().load(ty, MemFlagsData::new(), rhs, at);
                Ok(if ty.is_float() {
                    builder.ins().fcmp(FloatCC::Equal, left, right)
                } else {
                    builder.ins().icmp(IntCC::Equal, left, right)
                })
            }
            FieldRepr::Value(inner) => Self::held_value_equality(builder, lhs, rhs, inner, at),
            FieldRepr::Counted => {
                let word = builder.func.dfg.value_type(lhs);
                let at = at as i32;
                let left = builder.ins().load(word, MemFlagsData::new(), lhs, at);
                let right = builder.ins().load(word, MemFlagsData::new(), rhs, at);
                Ok(builder.ins().icmp(IntCC::Equal, left, right))
            }
            FieldRepr::OptionTag => Ok(builder.ins().iconst(cranelift_codegen::ir::types::I8, 1)),
            FieldRepr::Overlay(_) => Err(CodegenError::Internal(
                "an enum's payload column is compared apart from its tag".to_string(),
            )),
        }
    }

    /// Whether the two optionals held as their bytes at `lhs` and `rhs`, laid
    /// out as `layout` from `offset` on, are equal: both absent, or both
    /// present with equal payloads. An absent one's payload is never compared.
    fn held_optional_equality(
        builder: &mut FunctionBuilder,
        lhs: Value,
        rhs: Value,
        layout: &ValueLayout,
        offset: u32,
    ) -> Result<Value, CodegenError> {
        let (Some(tag), Some(payload)) = (layout.fields.first(), layout.projected_field(0)) else {
            return Ok(builder.ins().iconst(cranelift_codegen::ir::types::I8, 1));
        };
        let at = (offset + tag.offset) as i32;
        let left = builder
            .ins()
            .load(cl_types::I8, MemFlagsData::new(), lhs, at);
        let right = builder
            .ins()
            .load(cl_types::I8, MemFlagsData::new(), rhs, at);
        let same_presence = builder.ins().icmp(IntCC::Equal, left, right);
        let absent = builder.ins().icmp_imm_s(IntCC::Equal, left, 0);
        let payload = (offset + payload.offset, &payload.repr);
        let payloads_equal = Self::held_member_equality(builder, (lhs, rhs), payload)?;
        let settled = builder.ins().bor(absent, payloads_equal);
        Ok(builder.ins().band(same_presence, settled))
    }

    /// Negate an integer, ending the program with the integer-overflow trap
    /// when the negation does not fit: the most negative value of a signed
    /// type, or any non-zero value of an unsigned one. Computed as `0 - x`,
    /// whose overflow test is exactly that condition.
    fn emit_checked_negate(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        val: Value,
        is_unsigned: bool,
    ) -> Result<Value, CodegenError> {
        let ty = builder.func.dfg.value_type(val);
        let zero = Self::int_const_at(builder, ty, 0);
        Self::emit_checked_int_op(builder, ctx, BinOp::Sub, zero, val, ty, is_unsigned)
    }

    /// Translate a unary operation.
    pub(crate) fn translate_unop(
        builder: &mut FunctionBuilder,
        op: UnOp,
        val: Value,
    ) -> Result<Value, CodegenError> {
        let ty = builder.func.dfg.value_type(val);
        let is_float = ty.is_float();

        let result = match op {
            UnOp::Neg => {
                if is_float {
                    builder.ins().fneg(val)
                } else {
                    builder.ins().ineg(val)
                }
            }
            UnOp::Not => {
                // Logical not for booleans (I8): flip 0↔1 via XOR
                builder.ins().bxor_imm_u(val, 1)
            }
            UnOp::BitwiseNot => {
                // Bitwise not for integer types
                builder.ins().bnot(val)
            }
            UnOp::Await => {
                return Err(CodegenError::Internal(
                    "Await not supported in synchronous codegen".to_string(),
                ));
            }
        };

        Ok(result)
    }
}

/// One field of a struct, a tuple or an optional's box being built: where it
/// sits, what it is, and whether the operand stored into it reads a value held
/// as its bytes.
struct DeclaredField<'m> {
    offset: i32,
    member: &'m Member,
    is_held: bool,
}
