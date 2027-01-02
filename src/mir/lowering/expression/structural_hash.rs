// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR-level lowering of the hash a type derives: the `hash()` a value answers
//! when its type declares none.
//!
//! The hash is built from exactly the parts `==` compares, in the order it
//! compares them, so two values `==` calls equal hash alike. Each step mirrors
//! a step of the structural equality walk in `structural_equality.rs`:
//!
//! - a scalar is its own hash, and a float the hash of its number, `-0.0` and
//!   `0.0` alike as `==` makes them;
//! - a string hashes its content through the runtime;
//! - an optional hashes its payload, and `None` to a constant of its own;
//! - a struct folds its fields, and an enum its discriminant and the payloads
//!   of the variant it holds;
//! - a type that declares `hash` is hashed by it, as `==` calls the `equals` it
//!   declares, and a class other classes extend by the `hash` of its runtime
//!   class, as `==` calls the runtime class's `equals`; a class without
//!   `equals`, which `==` compares by identity, hashes its address.

use super::class_equality::{compares_by_runtime_class, emit_runtime_class_hash};
use super::structural_equality::{
    emit_corrupt_discriminant_panic, emit_variant_switch, materialize_field, read_discriminant,
    substituted_member_types, tuple_element_types,
};
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind, HASH_METHOD_NAME};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics as intrinsics;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::helpers::payload_elem;
use crate::mir::symbol::RuntimeCallee;
use crate::mir::symbol::Symbol;
use crate::mir::{
    BinOp, Constant, Local, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind,
};
use crate::runtime_fns::rt;
use crate::type_checker::context::TypeDefinition;

/// The hash a `None` contributes, whatever the optional's payload type.
const NONE_HASH: i128 = 0x6e6f_6e65;

/// Emit MIR computing the hash of `value`, a value of `kind`, into an `int`
/// local.
pub fn emit_structural_hash(
    ctx: &mut LoweringContext,
    span: Span,
    kind: &TypeKind,
    value: Operand,
) -> Result<Local, LoweringError> {
    match kind {
        TypeKind::String => {
            let callee = ctx.declared_runtime(rt::STRING_HASH, span)?;
            Ok(call_runtime_hash(ctx, span, callee, vec![value]))
        }
        TypeKind::Option(inner) => emit_option_hash(ctx, span, inner, value),
        // An atomic is held as the number it wraps, which `==` compares.
        TypeKind::Custom(_, _) if super::binary_expr::is_device_marker(kind) => {
            Ok(cast(ctx, value, TypeKind::Int, span))
        }
        TypeKind::Custom(name, args) => {
            emit_named_type_hash(ctx, span, name, args.as_deref(), value)
        }
        TypeKind::Float | TypeKind::F64 => Ok(call_runtime_hash(
            ctx,
            span,
            intrinsics::FLOAT_HASH.callee(),
            vec![value],
        )),
        // A narrower float is widened first, which keeps its number, so it
        // hashes as the number `==` compares.
        TypeKind::F16 | TypeKind::F32 => {
            let wide = cast(ctx, value, TypeKind::Float, span);
            Ok(call_runtime_hash(
                ctx,
                span,
                intrinsics::FLOAT_HASH.callee(),
                vec![Operand::Copy(Place::new(wide))],
            ))
        }
        // Every integer width is its own hash. A 128-bit value keeps its low
        // word, which two equal values share.
        TypeKind::Boolean
        | TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128 => Ok(cast(ctx, value, TypeKind::Int, span)),
        TypeKind::RawPtr | TypeKind::Identifier => address_hash(ctx, span, value),
        // A type parameter is left open only in a generic body's shared copy,
        // which reads it as one machine word, as `==` there compares it; each
        // instantiation's own copy hashes the type it is bound to.
        TypeKind::Generic(_, _) => address_hash(ctx, span, value),
        TypeKind::Void => Ok(int_constant(ctx, 0, span)),
        TypeKind::Result(_, _) => Err(LoweringError::unsupported_expression(
            "cannot hash a result type that was not resolved to its declaration".to_string(),
            span,
        )),
        // A list or array spelled with its own syntax is the class it names,
        // which declares the hash its `equals` agrees with.
        TypeKind::List(element) => emit_named_type_hash(
            ctx,
            span,
            BuiltinCollectionKind::List.name(),
            Some(std::slice::from_ref(element.as_ref())),
            value,
        ),
        TypeKind::Array(element, size) => emit_named_type_hash(
            ctx,
            span,
            BuiltinCollectionKind::Array.name(),
            Some(&[element.as_ref().clone(), size.as_ref().clone()]),
            value,
        ),
        TypeKind::Tuple(elements) => emit_tuple_hash(ctx, span, elements, value),
        // `==` compares these as one machine word — a map or set by the block
        // it points at, a function value by its closure — so they hash that
        // word, which two values `==` calls equal share.
        TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::OneOf(_)
        | TypeKind::Function(_)
        | TypeKind::Future(_) => address_hash(ctx, span, value),
        TypeKind::Meta(_) | TypeKind::Linear(_) | TypeKind::Error => {
            Err(LoweringError::unsupported_expression(
                format!("a derived hash is not supported for type {}", kind),
                span,
            ))
        }
    }
}

/// Hash an optional: its payload's hash, or [`NONE_HASH`] for `None`.
fn emit_option_hash(
    ctx: &mut LoweringContext,
    span: Span,
    inner_ty: &Type,
    value: Operand,
) -> Result<Local, LoweringError> {
    let result = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    let watermark = ctx.body.local_decls.len();
    let place = crate::mir::lowering::helpers::ensure_place(ctx, value, span);

    let none = Operand::Constant(Box::new(Constant {
        span,
        ty: ctx.body.local_decls[place.local.0].ty.clone(),
        literal: crate::ast::literal::Literal::None,
    }));
    let is_none = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(
            Place::new(is_none),
            Rvalue::BinaryOp(
                BinOp::Eq,
                Box::new(Operand::Copy(place.clone())),
                Box::new(none),
            ),
        ),
        span,
    });
    let none_bb = ctx.new_basic_block();
    let some_bb = ctx.new_basic_block();
    let final_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(is_none)),
            targets: vec![(crate::mir::Discriminant::bool_true(), none_bb)],
            otherwise: some_bb,
        },
        span,
    ));

    ctx.set_current_block(none_bb);
    assign_int(ctx, result, NONE_HASH, span);
    goto(ctx, final_bb, span);

    ctx.set_current_block(some_bb);
    let payload = materialize_field(ctx, &place, PlaceElem::Field(0), inner_ty, span);
    // TODO: this payload read exists only on the Some branch, yet the
    // enclosing scope releases it on every exit. Harmless while a derived
    // hash is its own function body (no loop around it reuses the temp);
    // if hashing is ever lowered inline, release it with `emit_temp_drop`
    // where the branch converges, as structural equality does. The member
    // reads further down share the same shape.
    if ctx.holds_counted(&inner_ty.kind) {
        ctx.register_scope_temp(payload);
    }
    let hashed = emit_structural_hash(
        ctx,
        span,
        &inner_ty.kind,
        Operand::Copy(Place::new(payload)),
    )?;
    ctx.emit_temp_drop(place.local, watermark, span);
    assign_local(ctx, result, hashed, span);
    goto(ctx, final_bb, span);

    ctx.set_current_block(final_bb);
    Ok(result)
}

/// Hash a value of a named type: by the `hash` it declares, or by its parts.
fn emit_named_type_hash(
    ctx: &mut LoweringContext,
    span: Span,
    name: &str,
    args: Option<&[TypeArgument]>,
    value: Operand,
) -> Result<Local, LoweringError> {
    if let Some((owner, method)) =
        super::binary_expr::operator_method_body(ctx, name, HASH_METHOD_NAME)
    {
        let recorded = Type::new(
            TypeKind::Custom(name.to_string(), args.map(<[_]>::to_vec)),
            span,
        );
        let receiver = crate::mir::lowering::apply_generic_sub(&recorded, &ctx.generic_subs);
        if compares_by_runtime_class(ctx, &receiver) {
            return emit_runtime_class_hash(ctx, span, &receiver, value);
        }
        // No class extends the receiver's here, so no class below it
        // overrides `hash` and no vtable slot is asked: the one body
        // answers. An extended class hashes through its slot above.
        let (symbol, _) = crate::mir::lowering::method_dispatch::operator_method_callee(
            ctx,
            &receiver,
            &owner,
            HASH_METHOD_NAME,
            &method,
        );
        return Ok(call_hash_method(ctx, span, symbol, value));
    }
    match ctx.type_checker.type_definitions().get(name) {
        Some(TypeDefinition::Enum(_)) => emit_enum_hash(ctx, span, name, args, value),
        Some(TypeDefinition::Struct(_)) => emit_struct_hash(ctx, span, name, args, value),
        // A class always declares its `hash` here, generated or written: the
        // type checker refuses hashing one without, and a value of a trait type.
        Some(TypeDefinition::Class(_) | TypeDefinition::Trait(_)) => {
            Err(LoweringError::unsupported_expression(
                format!(
                    "a hash reached '{name}', which has no `hash`, though the type checker \
                     refuses hashing it"
                ),
                span,
            ))
        }
        Some(TypeDefinition::Generic(_) | TypeDefinition::Alias(_)) | None => {
            Err(LoweringError::unsupported_expression(
                format!("a derived hash is not supported for type {}", name),
                span,
            ))
        }
    }
}

/// Hash an enum value: its discriminant, folded with each payload of the
/// variant it holds, read under a switch on the discriminant since each
/// variant lays its payloads out at its own types.
fn emit_enum_hash(
    ctx: &mut LoweringContext,
    span: Span,
    enum_name: &str,
    type_args: Option<&[TypeArgument]>,
    value: Operand,
) -> Result<Local, LoweringError> {
    let Some(TypeDefinition::Enum(enum_def)) = ctx.type_checker.type_definitions().get(enum_name)
    else {
        return Err(LoweringError::unsupported_expression(
            format!("Enum '{}' not found", enum_name),
            span,
        ));
    };
    let generics = enum_def.generics.clone();
    let variants: Vec<Vec<Type>> = enum_def
        .variants
        .by_tag()
        .map(|(_, _, payloads)| substituted_member_types(payloads, type_args, generics.as_ref()))
        .collect();

    let watermark = ctx.body.local_decls.len();
    let place = crate::mir::lowering::helpers::ensure_place(ctx, value, span);
    let result = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    let final_bb = ctx.new_basic_block();
    let discriminant = read_discriminant(ctx, &place, span);
    let (variant_blocks, corrupt_bb) = emit_variant_switch(ctx, discriminant, variants.len(), span);

    for (variant_idx, payload_types) in variants.iter().enumerate() {
        ctx.set_current_block(variant_blocks[variant_idx]);
        let mut hash = discriminant;
        for (payload_idx, payload_ty) in payload_types.iter().enumerate() {
            let payload = materialize_field(
                ctx,
                &place,
                payload_elem(ctx, variant_idx, payload_idx, payload_ty),
                payload_ty,
                span,
            );
            let part = emit_structural_hash(
                ctx,
                span,
                &payload_ty.kind,
                Operand::Copy(Place::new(payload)),
            )?;
            if ctx.holds_counted(&payload_ty.kind) {
                ctx.emit_temp_drop(payload, watermark, span);
            }
            hash = combine(ctx, hash, part, span)?;
        }
        assign_local(ctx, result, hash, span);
        goto(ctx, final_bb, span);
    }

    ctx.set_current_block(corrupt_bb);
    emit_corrupt_discriminant_panic(ctx, enum_name, span)?;

    ctx.set_current_block(final_bb);
    Ok(result)
}

/// Hash a struct value: its fields folded in declaration order.
fn emit_struct_hash(
    ctx: &mut LoweringContext,
    span: Span,
    name: &str,
    type_args: Option<&[TypeArgument]>,
    value: Operand,
) -> Result<Local, LoweringError> {
    let Some(TypeDefinition::Struct(struct_def)) = ctx.type_checker.type_definitions().get(name)
    else {
        return Err(LoweringError::unsupported_expression(
            format!("unknown struct: {}", name),
            span,
        ));
    };
    let generics = struct_def.generics.clone();
    let declared: Vec<Type> = struct_def
        .fields
        .iter()
        .map(|(_, field_ty, _)| field_ty.clone())
        .collect();
    let field_types = substituted_member_types(&declared, type_args, generics.as_ref());
    emit_members_hash(ctx, span, &field_types, value)
}

/// Hash an aggregate whose members have `member_types`: each member hashed at
/// its own type and folded in order, the order `==` compares them in.
fn emit_members_hash(
    ctx: &mut LoweringContext,
    span: Span,
    member_types: &[Type],
    value: Operand,
) -> Result<Local, LoweringError> {
    let place = crate::mir::lowering::helpers::ensure_place(ctx, value, span);
    let mut hash = int_constant(ctx, member_types.len() as i128, span);
    for (index, member_ty) in member_types.iter().enumerate() {
        let member = materialize_field(ctx, &place, PlaceElem::Field(index), member_ty, span);
        if ctx.holds_counted(&member_ty.kind) {
            ctx.register_scope_temp(member);
        }
        let part = emit_structural_hash(
            ctx,
            span,
            &member_ty.kind,
            Operand::Copy(Place::new(member)),
        )?;
        hash = combine(ctx, hash, part, span)?;
    }
    Ok(hash)
}

/// Hash an instance of the class `class_ty` by its fields folded in layout
/// order, the order its generated `equals` compares them in: the body of the
/// `hash` a class implementing `Hashable` with that `equals` writes none of.
pub(crate) fn emit_class_fields_hash(
    ctx: &mut LoweringContext,
    span: Span,
    class_ty: &Type,
    value: Operand,
) -> Result<Local, LoweringError> {
    let field_types = super::structural_equality::class_field_types(ctx, class_ty, span)?;
    emit_members_hash(ctx, span, &field_types, value)
}

/// Hash a tuple by its elements folded in order, as `==` compares them,
/// whether it is held as its bytes or is a counted allocation: two tuples `==`
/// calls equal hash alike, so a struct or enum holding one does too.
fn emit_tuple_hash(
    ctx: &mut LoweringContext,
    span: Span,
    elements: &[TypeArgument],
    value: Operand,
) -> Result<Local, LoweringError> {
    emit_members_hash(ctx, span, &tuple_element_types(elements), value)
}

/// Call the `hash` body named `symbol` on `value`.
fn call_hash_method(
    ctx: &mut LoweringContext,
    span: Span,
    symbol: Symbol,
    value: Operand,
) -> Local {
    let mut args = vec![value];
    if let Some(allocator) = ctx.allocator_local() {
        args.push(Operand::Copy(Place::new(allocator)));
    }
    call_into_int(ctx, span, Operand::function(symbol, span), args)
}

/// The hash of a value `==` compares by identity: its address, mixed.
fn address_hash(
    ctx: &mut LoweringContext,
    span: Span,
    value: Operand,
) -> Result<Local, LoweringError> {
    let combine = ctx.declared_runtime(rt::HASH_COMBINE, span)?;
    let seed = Operand::Copy(Place::new(int_constant(ctx, 0, span)));
    Ok(call_runtime_hash(ctx, span, combine, vec![seed, value]))
}

/// `seed` with `part` mixed into it.
fn combine(
    ctx: &mut LoweringContext,
    seed: Local,
    part: Local,
    span: Span,
) -> Result<Local, LoweringError> {
    let combine = ctx.declared_runtime(rt::HASH_COMBINE, span)?;
    Ok(call_runtime_hash(
        ctx,
        span,
        combine,
        vec![
            Operand::Copy(Place::new(seed)),
            Operand::Copy(Place::new(part)),
        ],
    ))
}

/// Call the runtime hashing helper `callee` with `args`, into an `int` local.
fn call_runtime_hash(
    ctx: &mut LoweringContext,
    span: Span,
    callee: RuntimeCallee,
    args: Vec<Operand>,
) -> Local {
    call_into_int(ctx, span, Operand::runtime(callee, span), args)
}

fn call_into_int(
    ctx: &mut LoweringContext,
    span: Span,
    func: Operand,
    args: Vec<Operand>,
) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    let next_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func,
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result),
            target: Some(next_bb),
        },
        span,
    ));
    ctx.set_current_block(next_bb);
    result
}

/// `value` converted to `target`, in a fresh local.
fn cast(ctx: &mut LoweringContext, value: Operand, target: TypeKind, span: Span) -> Local {
    let target = Type::new(target, span);
    let result = ctx.push_temp(target.clone(), span);
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(Place::new(result), Rvalue::Cast(Box::new(value), target)),
        span,
    });
    result
}

fn int_constant(ctx: &mut LoweringContext, value: i128, span: Span) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Int, span), span);
    assign_int(ctx, result, value, span);
    result
}

fn assign_int(ctx: &mut LoweringContext, local: Local, value: i128, span: Span) {
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(
            Place::new(local),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty: Type::new(TypeKind::Int, span),
                literal: crate::ast::literal::Literal::Integer(
                    crate::ast::literal::IntegerLiteral::I64(value as i64),
                ),
            }))),
        ),
        span,
    });
}

fn assign_local(ctx: &mut LoweringContext, target: Local, source: Local, span: Span) {
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(
            Place::new(target),
            Rvalue::Use(Operand::Copy(Place::new(source))),
        ),
        span,
    });
}

fn goto(ctx: &mut LoweringContext, target: crate::mir::BasicBlock, span: Span) {
    ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target }, span));
}
