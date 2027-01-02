// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR-level lowering for structural equality (`==`) on enums, Option, Result, and structs.
//!
//! This module emits MIR to compare values recursively based on their type structure.
//! Enum and struct fields are compared recursively, managed types (String, etc.) use
//! the runtime equality helper, and scalars use primitive `BinOp::Eq`.

use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{Type, TypeKind, EQUALS_METHOD_NAME};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::helpers::payload_elem;
use crate::mir::symbol::Symbol;
use crate::mir::{
    BinOp, Constant, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind,
    Terminator, TerminatorKind,
};
use crate::runtime_fns::rt;

use super::class_equality::{checks_runtime_class, emit_class_equality};

/// Emit MIR for structural equality comparison.
///
/// Returns a Local holding the boolean result. The function dispatches on the type:
/// - **Enums/Result**: compare discriminants, then recursively compare payloads
/// - **Option**: null/null check, then recursively compare Some payloads
/// - **Structs**: recursively compare all fields in declaration order
/// - **Strings**: call the runtime string equality helper
/// - **Scalars**: use primitive BinOp::Eq
///
/// # Arguments
/// - `ctx`: mutable lowering context
/// - `span`: source code span
/// - `kind`: the TypeKind of the values being compared
/// - `lhs_op`: left-hand side operand
/// - `rhs_op`: right-hand side operand
/// - `is_eq`: true for `==`, false for `!=`
///
/// # Returns
/// A Local holding the boolean result of the comparison.
pub fn emit_structural_equality(
    ctx: &mut LoweringContext,
    span: Span,
    kind: &TypeKind,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    match kind {
        TypeKind::String => emit_string_equality(ctx, span, lhs_op, rhs_op, is_eq),
        TypeKind::Option(inner_ty) => {
            emit_option_structural_equality(ctx, span, Some(inner_ty), lhs_op, rhs_op, is_eq)
        }
        TypeKind::Custom(name, args) => {
            emit_named_type_equality(ctx, span, name, args.as_deref(), lhs_op, rhs_op, is_eq)
        }
        // The type checker rewrites this shape to the named form, which carries
        // a definition to read variants and their order from. Synthesizing that
        // order here instead would have to guess it, and guessing wrong compares
        // one variant's payload against another's without any sign that it did.
        TypeKind::Result(_, _) => Err(LoweringError::unsupported_expression(
            "cannot compare a result type that was not resolved to its declaration".to_string(),
            span,
        )),
        // Every scalar width compares directly. The sized widths reach here as
        // enum payloads and struct fields, so omitting one turns a legal
        // comparison into a compile error.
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
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Identifier => Ok(emit_scalar_equality(ctx, span, lhs_op, rhs_op, is_eq)),
        TypeKind::Tuple(elements) => {
            let element_types = tuple_element_types(elements);
            emit_fields_equality(ctx, span, &element_types, (lhs_op, rhs_op), is_eq)
        }
        // A type parameter is left open only in a generic body's shared copy,
        // which reads it as one machine word, as `==` there compares it; each
        // instantiation's own copy compares the type it is bound to.
        TypeKind::Generic(_, _) => Ok(emit_scalar_equality(ctx, span, lhs_op, rhs_op, is_eq)),
        TypeKind::List(_)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Array(_, _)
        | TypeKind::Function(_)
        | TypeKind::Future(_)
        | TypeKind::OneOf(_)
        | TypeKind::Meta(_)
        | TypeKind::Linear(_)
        | TypeKind::Error => Err(LoweringError::unsupported_expression(
            format!("structural equality not supported for type {}", kind),
            span,
        )),
    }
}

/// Emit string equality using the runtime helper.
fn emit_string_equality(
    ctx: &mut LoweringContext,
    span: Span,
    lhs: Operand,
    rhs: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    let func = ctx.declared_runtime_operand(rt::STRING_EQUALS, span)?;
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let next_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func,
            args: vec![lhs, rhs],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result),
            target: Some(next_bb),
        },
        span,
    ));
    ctx.set_current_block(next_bb);

    if !is_eq {
        let negated = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(negated),
                Rvalue::UnaryOp(
                    crate::mir::UnOp::Not,
                    Box::new(Operand::Copy(Place::new(result))),
                ),
            ),
            span,
        });
        Ok(negated)
    } else {
        Ok(result)
    }
}

/// Whether two optionals hold the same thing, where one side is a `None`
/// written in the source: only whether the other holds a payload decides it,
/// so no payload is compared and the payload's type needs no equality.
pub fn emit_presence_comparison(
    ctx: &mut LoweringContext,
    span: Span,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    emit_option_structural_equality(ctx, span, None, lhs_op, rhs_op, is_eq)
}

/// Emit equality for Option types, comparing two payloads of `payload_ty`
/// when both are present; with no payload type, one side is known to be
/// `None`, and the both-present path is never reached.
fn emit_option_structural_equality(
    ctx: &mut LoweringContext,
    span: Span,
    payload_ty: Option<&Type>,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    let result_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let final_bb = ctx.new_basic_block();

    emit_option_ptr_eq_check(ctx, &lhs_op, &rhs_op, result_local, is_eq, final_bb, span);

    emit_option_lhs_null_check(ctx, &lhs_op, &rhs_op, result_local, is_eq, final_bb, span);

    match payload_ty {
        Some(inner_ty) => emit_option_payload_compare(
            ctx,
            lhs_op,
            rhs_op,
            inner_ty,
            OptionCompareContext {
                result_local,
                is_eq,
                final_bb,
                span,
            },
        )?,
        None => ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span)),
    }

    ctx.set_current_block(final_bb);
    Ok(result_local)
}

/// Check if both options have the same pointer (optimization for pointer-identical values).
fn emit_option_ptr_eq_check(
    ctx: &mut LoweringContext,
    lhs_op: &Operand,
    rhs_op: &Operand,
    result_local: crate::mir::Local,
    is_eq: bool,
    final_bb: crate::mir::BasicBlock,
    span: Span,
) {
    let ptr_eq_bb = ctx.new_basic_block();
    let check_null_bb = ctx.new_basic_block();
    let ptr_eq_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(ptr_eq_local),
            Rvalue::BinaryOp(
                BinOp::Eq,
                Box::new(lhs_op.clone()),
                Box::new(rhs_op.clone()),
            ),
        ),
        span,
    });
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(ptr_eq_local)),
            targets: vec![(crate::mir::Discriminant::bool_true(), ptr_eq_bb)],
            otherwise: check_null_bb,
        },
        span,
    ));

    ctx.set_current_block(ptr_eq_bb);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(result_local),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty: Type::new(TypeKind::Boolean, span),
                literal: crate::ast::literal::Literal::Boolean(is_eq),
            }))),
        ),
        span,
    });
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: final_bb },
        span,
    ));

    ctx.set_current_block(check_null_bb);
}

/// Settle the comparison when exactly one side is `None`.
///
/// A pointer-equality check has already run, so two `None`s never reach here;
/// either side being `None` therefore means the values differ.
fn emit_option_lhs_null_check(
    ctx: &mut LoweringContext,
    lhs_op: &Operand,
    rhs_op: &Operand,
    result_local: crate::mir::Local,
    is_eq: bool,
    final_bb: crate::mir::BasicBlock,
    span: Span,
) {
    emit_none_branch(ctx, lhs_op, result_local, !is_eq, final_bb, span);
    emit_none_branch(ctx, rhs_op, result_local, !is_eq, final_bb, span);
}

/// Branch to `final_bb` with `verdict` when `operand` is `None`.
///
/// Leaves the current block on the path where it was not `None`, so these
/// compose one after another.
fn emit_none_branch(
    ctx: &mut LoweringContext,
    operand: &Operand,
    result_local: crate::mir::Local,
    verdict: bool,
    final_bb: crate::mir::BasicBlock,
    span: Span,
) {
    let null_val = Operand::Constant(Box::new(Constant {
        span,
        ty: operand.ty(&ctx.body).clone(),
        literal: crate::ast::literal::Literal::None,
    }));
    let is_null = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(is_null),
            Rvalue::BinaryOp(BinOp::Eq, Box::new(operand.clone()), Box::new(null_val)),
        ),
        span,
    });

    let was_null_bb = ctx.new_basic_block();
    let not_null_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(is_null)),
            targets: vec![(crate::mir::Discriminant::bool_true(), was_null_bb)],
            otherwise: not_null_bb,
        },
        span,
    ));

    ctx.set_current_block(was_null_bb);
    assign_bool(ctx, result_local, verdict, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: final_bb },
        span,
    ));

    ctx.set_current_block(not_null_bb);
}

/// Where a payload comparison leaves its verdict, and where it goes next.
struct OptionCompareContext {
    result_local: crate::mir::Local,
    is_eq: bool,
    final_bb: crate::mir::BasicBlock,
    span: Span,
}

/// Compare the payloads of two Some values.
fn emit_option_payload_compare(
    ctx: &mut LoweringContext,
    lhs_op: Operand,
    rhs_op: Operand,
    inner_ty: &Type,
    octx: OptionCompareContext,
) -> Result<(), LoweringError> {
    let OptionCompareContext {
        result_local,
        is_eq,
        final_bb,
        span,
    } = octx;
    // A `None` written literally holds no payload to read, and the null
    // checks ahead have already settled every comparison with it: the
    // payload comparison is never reached.
    if is_absent_literal(&lhs_op) || is_absent_literal(&rhs_op) {
        ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span));
        return Ok(());
    }
    let watermark = ctx.body.local_decls.len();

    // A constant operand has no place to project from, so `ensure_place`
    // materialises one. The watermark keeps an operand that already had a
    // place from being released here as well as by its owner.
    let lhs_place = crate::mir::lowering::helpers::ensure_place(ctx, lhs_op, span);
    let rhs_place = crate::mir::lowering::helpers::ensure_place(ctx, rhs_op, span);
    let lhs_base = lhs_place.local;
    let rhs_base = rhs_place.local;

    let payload = PlaceElem::Field(0);
    let lhs_payload = materialize_field(ctx, &lhs_place, payload.clone(), inner_ty, span);
    let rhs_payload = materialize_field(ctx, &rhs_place, payload, inner_ty, span);

    let verdict = emit_structural_equality(
        ctx,
        span,
        &inner_ty.kind,
        Operand::Copy(Place::new(lhs_payload)),
        Operand::Copy(Place::new(rhs_payload)),
        true,
    )?;

    // Each payload read holds a reference of its own. Released here, where the
    // comparison ends; left to the enclosing scope, a comparison inside a loop
    // would overwrite it on the next turn and leak one reference per turn.
    ctx.emit_temp_drop(lhs_payload, watermark, span);
    ctx.emit_temp_drop(rhs_payload, watermark, span);
    ctx.emit_temp_drop(lhs_base, watermark, span);
    ctx.emit_temp_drop(rhs_base, watermark, span);

    settle_verdict(ctx, result_local, verdict, is_eq, final_bb, span);
    Ok(())
}

/// Whether `operand` is the absent value written literally.
fn is_absent_literal(operand: &Operand) -> bool {
    matches!(
        operand,
        Operand::Constant(constant) if matches!(constant.literal, crate::ast::literal::Literal::None)
    )
}

/// Store a comparison's verdict, inverted for `!=`, and jump to `final_bb`.
fn settle_verdict(
    ctx: &mut LoweringContext,
    result_local: crate::mir::Local,
    verdict: crate::mir::Local,
    is_eq: bool,
    final_bb: crate::mir::BasicBlock,
    span: Span,
) {
    let value = if is_eq {
        Operand::Copy(Place::new(verdict))
    } else {
        let negated = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(negated),
                Rvalue::UnaryOp(
                    crate::mir::UnOp::Not,
                    Box::new(Operand::Copy(Place::new(verdict))),
                ),
            ),
            span,
        });
        Operand::Copy(Place::new(negated))
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(result_local), Rvalue::Use(value)),
        span,
    });
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto { target: final_bb },
        span,
    ));
}

/// Compare two values of a named type.
///
/// A type that defines `equals` is compared by that method at every nesting
/// level, matching what `==` does at the top level. A class always has one
/// here: the type checker refuses `==` on a class with none, and on a value
/// of a trait type, so neither is ever compared as the instance it is.
fn emit_named_type_equality(
    ctx: &mut LoweringContext,
    span: Span,
    name: &str,
    args: Option<&[TypeArgument]>,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    if let Some((owner, method)) =
        super::binary_expr::operator_method_body(ctx, name, EQUALS_METHOD_NAME)
    {
        let recorded = Type::new(
            TypeKind::Custom(name.to_string(), args.map(<[_]>::to_vec)),
            span,
        );
        let receiver = crate::mir::lowering::apply_generic_sub(&recorded, &ctx.generic_subs);
        if checks_runtime_class(ctx, &receiver, Some(&receiver)) {
            return emit_class_equality(ctx, span, &receiver, (lhs_op, rhs_op), is_eq);
        }
        // No class extends the receiver's here, so no class below it
        // overrides `equals` and no vtable slot is asked: the one body
        // answers. An extended class compares through its slot above.
        let (symbol, _) = crate::mir::lowering::method_dispatch::operator_method_callee(
            ctx,
            &receiver,
            &owner,
            EQUALS_METHOD_NAME,
            &method,
        );
        return Ok(emit_equals_method_call(
            ctx, span, symbol, lhs_op, rhs_op, is_eq,
        ));
    }
    emit_enum_or_struct_equality(ctx, span, name, args, lhs_op, rhs_op, is_eq)
}

/// Emit a call to the `equals` body named `symbol`, negating the result for `!=`.
fn emit_equals_method_call(
    ctx: &mut LoweringContext,
    span: Span,
    symbol: Symbol,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> crate::mir::Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let mut args = vec![lhs_op, rhs_op];
    if let Some(allocator) = ctx.allocator_local() {
        args.push(Operand::Copy(Place::new(allocator)));
    }
    let next_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: Operand::function(symbol, span),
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
    negated_unless_equal(ctx, result, is_eq, span)
}

/// `verdict` for `==`, and a local holding its negation for `!=`.
pub(super) fn negated_unless_equal(
    ctx: &mut LoweringContext,
    verdict: crate::mir::Local,
    is_eq: bool,
    span: Span,
) -> crate::mir::Local {
    if is_eq {
        return verdict;
    }
    let negated = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(negated),
            Rvalue::UnaryOp(
                crate::mir::UnOp::Not,
                Box::new(Operand::Copy(Place::new(verdict))),
            ),
        ),
        span,
    });
    negated
}

/// Emit equality for enum or struct types.
fn emit_enum_or_struct_equality(
    ctx: &mut LoweringContext,
    span: Span,
    name: &str,
    args: Option<&[TypeArgument]>,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    let Some(def) = ctx.type_checker.type_definitions().get(name) else {
        return Err(LoweringError::unsupported_expression(
            format!("unknown type: {}", name),
            span,
        ));
    };

    match def {
        crate::type_checker::context::TypeDefinition::Enum(_) => {
            emit_enum_equality(ctx, span, name, args, lhs_op, rhs_op, is_eq)
        }
        crate::type_checker::context::TypeDefinition::Struct(_) => {
            emit_struct_field_equality(ctx, span, name, lhs_op, rhs_op, is_eq, args)
        }
        crate::type_checker::context::TypeDefinition::Class(_)
        | crate::type_checker::context::TypeDefinition::Trait(_) => {
            Err(LoweringError::unsupported_expression(
                format!(
                    "`==` reached '{name}', which has no `equals`, though the type checker \
                     refuses equality on it"
                ),
                span,
            ))
        }
        crate::type_checker::context::TypeDefinition::Generic(_)
        | crate::type_checker::context::TypeDefinition::Alias(_) => {
            Err(LoweringError::unsupported_expression(
                format!(
                    "structural equality not supported for this type definition: {}",
                    name
                ),
                span,
            ))
        }
    }
}

/// Emit equality for an enum value.
///
/// Two enum values are equal when their discriminants agree and every payload
/// of the selected variant is equal. The payloads are compared under a switch
/// on the discriminant rather than at a fixed slot count, because each variant
/// declares its own payload types: slot 1 of one variant and slot 1 of another
/// need not share a type, so a single comparison shape across all variants
/// would read at least one of them at the wrong type.
fn emit_enum_equality(
    ctx: &mut LoweringContext,
    span: Span,
    enum_name: &str,
    type_args: Option<&[TypeArgument]>,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) =
        ctx.type_checker.type_definitions().get(enum_name)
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
        .map(|(_, _, payload_types)| {
            substituted_member_types(payload_types, type_args, generics.as_ref())
        })
        .collect();

    emit_tagged_union_equality(ctx, span, enum_name, &variants, lhs_op, rhs_op, is_eq)
}

/// Compare two values laid out as a discriminant followed by the selected
/// variant's payloads.
///
/// `variant_payloads` holds one entry per variant, in discriminant order,
/// carrying that variant's payload types already substituted. When no variant
/// carries a payload, the discriminants alone are the verdict.
fn emit_tagged_union_equality(
    ctx: &mut LoweringContext,
    span: Span,
    type_label: &str,
    variant_payloads: &[Vec<Type>],
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    if variant_payloads.iter().all(Vec::is_empty) {
        return Ok(emit_discriminant_equality(ctx, lhs_op, rhs_op, is_eq, span));
    }
    let watermark = ctx.body.local_decls.len();
    let lhs_place = crate::mir::lowering::helpers::ensure_place(ctx, lhs_op, span);
    let rhs_place = crate::mir::lowering::helpers::ensure_place(ctx, rhs_op, span);

    let result_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let final_bb = ctx.new_basic_block();
    let same_discr_bb = ctx.new_basic_block();
    let discr_differ_bb = ctx.new_basic_block();

    let lhs_discr = emit_discriminant_agreement(
        ctx,
        &lhs_place,
        &rhs_place,
        DiscriminantBranch {
            result_local,
            is_eq,
            same_discr_bb,
            differ_bb: discr_differ_bb,
            final_bb,
            span,
        },
    );

    ctx.set_current_block(same_discr_bb);
    let (variant_blocks, corrupt_bb) =
        emit_variant_switch(ctx, lhs_discr, variant_payloads.len(), span);

    for (variant_idx, payload_types) in variant_payloads.iter().enumerate() {
        ctx.set_current_block(variant_blocks[variant_idx]);
        emit_variant_payload_equality(
            ctx,
            VariantEqualityContext {
                variant: variant_idx,
                lhs_place: &lhs_place,
                rhs_place: &rhs_place,
                result_local,
                final_bb,
                watermark,
                is_eq,
                span,
            },
            payload_types,
        )?;
    }

    // A discriminant outside the declared variant set means the value is
    // corrupt; the rendering path reports the same condition the same way.
    ctx.set_current_block(corrupt_bb);
    emit_corrupt_discriminant_panic(ctx, type_label, span)?;

    ctx.set_current_block(final_bb);
    Ok(result_local)
}

/// Compare the discriminants of two values whose variants carry no payloads,
/// which is all there is to compare: no per-variant switch, and so no path
/// for a discriminant outside the declared set, as a `match` over the value
/// has none.
fn emit_discriminant_equality(
    ctx: &mut LoweringContext,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
    span: Span,
) -> crate::mir::Local {
    let lhs_place = crate::mir::lowering::helpers::ensure_place(ctx, lhs_op, span);
    let rhs_place = crate::mir::lowering::helpers::ensure_place(ctx, rhs_op, span);
    let lhs_discr = read_discriminant(ctx, &lhs_place, span);
    let rhs_discr = read_discriminant(ctx, &rhs_place, span);
    let result_local = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let op = if is_eq { BinOp::Eq } else { BinOp::Ne };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(result_local),
            Rvalue::BinaryOp(
                op,
                Box::new(Operand::Copy(Place::new(lhs_discr))),
                Box::new(Operand::Copy(Place::new(rhs_discr))),
            ),
        ),
        span,
    });
    result_local
}

/// Switch on the discriminant to one block per variant.
///
/// Returns the per-variant blocks in discriminant order and the block reached
/// by a discriminant outside the declared set.
pub(super) fn emit_variant_switch(
    ctx: &mut LoweringContext,
    discr: crate::mir::Local,
    variant_count: usize,
    span: Span,
) -> (Vec<crate::mir::BasicBlock>, crate::mir::BasicBlock) {
    let variant_blocks: Vec<crate::mir::BasicBlock> =
        (0..variant_count).map(|_| ctx.new_basic_block()).collect();
    let corrupt_bb = ctx.new_basic_block();
    let targets = variant_blocks
        .iter()
        .enumerate()
        .map(|(i, bb)| (crate::mir::Discriminant::new(i as u128), *bb))
        .collect();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(discr)),
            targets,
            otherwise: corrupt_bb,
        },
        span,
    ));
    (variant_blocks, corrupt_bb)
}

/// Where the discriminant comparison sends control, and what it records.
struct DiscriminantBranch {
    result_local: crate::mir::Local,
    is_eq: bool,
    same_discr_bb: crate::mir::BasicBlock,
    differ_bb: crate::mir::BasicBlock,
    final_bb: crate::mir::BasicBlock,
    span: Span,
}

/// Branch on whether the two values select the same variant.
///
/// Values of different variants are unequal whatever their payloads hold, so
/// that path is settled here. Returns the left discriminant, which the caller
/// switches on to reach the matching variant's payloads.
fn emit_discriminant_agreement(
    ctx: &mut LoweringContext,
    lhs_place: &Place,
    rhs_place: &Place,
    branch: DiscriminantBranch,
) -> crate::mir::Local {
    let span = branch.span;
    let lhs_discr = read_discriminant(ctx, lhs_place, span);
    let rhs_discr = read_discriminant(ctx, rhs_place, span);

    let discr_eq = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(discr_eq),
            Rvalue::BinaryOp(
                BinOp::Eq,
                Box::new(Operand::Copy(Place::new(lhs_discr))),
                Box::new(Operand::Copy(Place::new(rhs_discr))),
            ),
        ),
        span,
    });
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(discr_eq)),
            targets: vec![(crate::mir::Discriminant::bool_true(), branch.same_discr_bb)],
            otherwise: branch.differ_bb,
        },
        span,
    ));

    ctx.set_current_block(branch.differ_bb);
    assign_bool(ctx, branch.result_local, !branch.is_eq, span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Goto {
            target: branch.final_bb,
        },
        span,
    ));

    lhs_discr
}

/// Substitute a named type's generic parameters into the types it declares its
/// members at — an enum variant's payloads, or a struct's fields.
///
/// A member declared at a type parameter is stored at whatever the value was
/// instantiated with, so comparing it at the declared spelling would recurse on
/// a bare parameter, which carries no layout and no comparison of its own.
pub(super) fn substituted_member_types(
    declared_types: &[Type],
    type_args: Option<&[TypeArgument]>,
    generics: Option<&Vec<crate::type_checker::context::GenericDefinition>>,
) -> Vec<Type> {
    let (Some(args), Some(generics)) = (type_args, generics) else {
        return declared_types.to_vec();
    };
    let params = generics.iter().map(|generic| generic.name.as_str());
    declared_types
        .iter()
        .map(|ty| crate::mir::lowering::instantiated_member_type(params.clone(), args, ty))
        .collect()
}

/// The places and bookkeeping a single variant's payload comparison needs.
struct VariantEqualityContext<'a> {
    /// The number of the variant both sides hold.
    variant: usize,
    lhs_place: &'a Place,
    rhs_place: &'a Place,
    result_local: crate::mir::Local,
    final_bb: crate::mir::BasicBlock,
    watermark: usize,
    is_eq: bool,
    span: Span,
}

/// Compare every payload of one variant, leaving the verdict in `result_local`.
///
/// A payload-less variant is settled by its discriminant alone.
fn emit_variant_payload_equality(
    ctx: &mut LoweringContext,
    vctx: VariantEqualityContext<'_>,
    payload_types: &[Type],
) -> Result<(), LoweringError> {
    let span = vctx.span;
    let mut verdict: Option<crate::mir::Local> = None;

    for (payload_idx, payload_ty) in payload_types.iter().enumerate() {
        let field = payload_elem(ctx, vctx.variant, payload_idx, payload_ty);
        let lhs_payload = materialize_field(ctx, vctx.lhs_place, field.clone(), payload_ty, span);
        let rhs_payload = materialize_field(ctx, vctx.rhs_place, field, payload_ty, span);

        let payload_eq = emit_structural_equality(
            ctx,
            span,
            &payload_ty.kind,
            Operand::Copy(Place::new(lhs_payload)),
            Operand::Copy(Place::new(rhs_payload)),
            true,
        )?;

        if ctx.holds_counted(&payload_ty.kind) {
            ctx.emit_temp_drop(lhs_payload, vctx.watermark, span);
            ctx.emit_temp_drop(rhs_payload, vctx.watermark, span);
        }

        verdict = Some(match verdict {
            None => payload_eq,
            Some(acc) => {
                let combined = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
                ctx.push_statement(crate::mir::Statement {
                    kind: MirStatementKind::Assign(
                        Place::new(combined),
                        Rvalue::BinaryOp(
                            BinOp::BitAnd,
                            Box::new(Operand::Copy(Place::new(acc))),
                            Box::new(Operand::Copy(Place::new(payload_eq))),
                        ),
                    ),
                    span,
                });
                combined
            }
        });
    }

    match verdict {
        None => {
            // A variant with no payloads is settled by its discriminant alone.
            assign_bool(ctx, vctx.result_local, vctx.is_eq, span);
            ctx.set_terminator(Terminator::new(
                TerminatorKind::Goto {
                    target: vctx.final_bb,
                },
                span,
            ));
        }
        Some(all_equal) => settle_verdict(
            ctx,
            vctx.result_local,
            all_equal,
            vctx.is_eq,
            vctx.final_bb,
            span,
        ),
    }
    Ok(())
}

/// Read a field into a temp declared with the field's own type.
///
/// `Operand::ty` ignores projections, so reading a projected place directly
/// reads it at the base slot's width — which renders a float payload as its
/// own bit pattern. Materializing through a typed temp first is what keeps the
/// read at the payload's width.
pub(super) fn materialize_field(
    ctx: &mut LoweringContext,
    base: &Place,
    field: PlaceElem,
    field_ty: &Type,
    span: Span,
) -> crate::mir::Local {
    let temp = ctx.push_temp(field_ty.clone(), span);
    let mut place = base.clone();
    place.projection.push(field);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(Operand::Copy(place))),
        span,
    });
    temp
}

/// Read an enum's discriminant, held at the first slot, into an `int` temp.
pub(super) fn read_discriminant(
    ctx: &mut LoweringContext,
    place: &Place,
    span: Span,
) -> crate::mir::Local {
    materialize_field(
        ctx,
        place,
        PlaceElem::Field(0),
        &Type::new(TypeKind::Int, span),
        span,
    )
}

/// Assign a boolean constant to `local`.
pub(super) fn assign_bool(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    value: bool,
    span: Span,
) {
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(local),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty: Type::new(TypeKind::Boolean, span),
                literal: crate::ast::literal::Literal::Boolean(value),
            }))),
        ),
        span,
    });
}

/// Abort on a discriminant outside the enum's declared variant set.
///
/// The abort never returns, so the block its call continues in is ended as
/// unreachable: no path runs from it into the join, which reads the value
/// only the variant arms write. A path out of it would read that value
/// unwritten, or, in a loop, as the previous pass released it.
pub(super) fn emit_corrupt_discriminant_panic(
    ctx: &mut LoweringContext,
    enum_name: &str,
    span: Span,
) -> Result<(), LoweringError> {
    let message = format!(
        "Enum '{}' has an invalid discriminant (corrupt value)",
        enum_name
    );
    let message_temp = ctx.push_temp(Type::new(TypeKind::String, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(message_temp),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty: Type::new(TypeKind::String, span),
                literal: crate::ast::literal::Literal::String(message),
            }))),
        ),
        span,
    });
    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let after = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: ctx.declared_runtime_operand(rt::PANIC, span)?,
            args: vec![Operand::Copy(Place::new(message_temp))],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(void_temp),
            target: Some(after),
        },
        span,
    ));
    ctx.set_current_block(after);
    ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span));
    Ok(())
}

/// Emit equality for struct fields - field-wise recursive comparison.
fn emit_struct_field_equality(
    ctx: &mut LoweringContext,
    span: Span,
    name: &str,
    lhs_op: Operand,
    rhs_op: Operand,
    is_eq: bool,
    type_args: Option<&[TypeArgument]>,
) -> Result<crate::mir::Local, LoweringError> {
    let Some(crate::type_checker::context::TypeDefinition::Struct(struct_def)) =
        ctx.type_checker.type_definitions().get(name)
    else {
        return Err(LoweringError::unsupported_expression(
            format!("unknown struct: {}", name),
            span,
        ));
    };
    let generics = struct_def.generics.clone();
    let declared_types: Vec<Type> = struct_def
        .fields
        .iter()
        .map(|(_, field_ty, _)| field_ty.clone())
        .collect();
    let field_types = substituted_member_types(&declared_types, type_args, generics.as_ref());
    emit_fields_equality(ctx, span, &field_types, (lhs_op, rhs_op), is_eq)
}

/// Emit equality of two instances of the class `class_ty` field by field,
/// its inherited fields included, each read where the instance lays it out:
/// the body of the `equals` a class implementing `Equatable` writes none of.
pub(crate) fn emit_class_fields_equality(
    ctx: &mut LoweringContext,
    span: Span,
    class_ty: &Type,
    (lhs_op, rhs_op): (Operand, Operand),
) -> Result<crate::mir::Local, LoweringError> {
    let field_types = class_field_types(ctx, class_ty, span)?;
    emit_fields_equality(ctx, span, &field_types, (lhs_op, rhs_op), true)
}

/// The type each field of an instance of the class `class_ty` is stored at,
/// in the order the instance lays them out.
pub(crate) fn class_field_types(
    ctx: &LoweringContext,
    class_ty: &Type,
    span: Span,
) -> Result<Vec<Type>, LoweringError> {
    let TypeKind::Custom(name, args) = &class_ty.kind else {
        return Err(LoweringError::unsupported_expression(
            format!(
                "a class's fields are compared and hashed, and '{}' is no class",
                crate::ast::formatter::types::type_text(&class_ty.kind)
            ),
            span,
        ));
    };
    let declared = crate::mir::instantiation::field_types(
        ctx.type_checker.type_definitions(),
        name,
        args.as_deref(),
    )
    .ok_or_else(|| LoweringError::unsupported_expression(format!("unknown class: {name}"), span))?;
    Ok(declared
        .iter()
        .map(|field| crate::mir::lowering::apply_generic_sub(field, &ctx.generic_subs))
        .collect())
}

/// The types a tuple's elements are written at.
pub(super) fn tuple_element_types(elements: &[TypeArgument]) -> Vec<Type> {
    elements
        .iter()
        .filter_map(|element| {
            let crate::ast::type_arguments::TypeArgKind::Type(ty, _) = &element.node else {
                return None;
            };
            Some(ty.as_ref().clone())
        })
        .collect()
}

/// Emit equality of two aggregates whose members have `field_types`: every
/// member compared at its own type, the verdict true when all agree.
fn emit_fields_equality(
    ctx: &mut LoweringContext,
    span: Span,
    field_types: &[Type],
    (lhs_op, rhs_op): (Operand, Operand),
    is_eq: bool,
) -> Result<crate::mir::Local, LoweringError> {
    let lhs_place = crate::mir::lowering::helpers::ensure_place(ctx, lhs_op, span);
    let rhs_place = crate::mir::lowering::helpers::ensure_place(ctx, rhs_op, span);

    // A struct has no discriminant: every field must agree, so the verdict
    // starts true and each field narrows it.
    let mut verdict = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    assign_bool(ctx, verdict, true, span);

    for (field_idx, field_ty) in field_types.iter().enumerate() {
        let field_eq = emit_field_equality(ctx, &lhs_place, &rhs_place, field_idx, field_ty, span)?;
        verdict = emit_and(ctx, verdict, field_eq, span);
    }

    if is_eq {
        return Ok(verdict);
    }
    let negated = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(negated),
            Rvalue::UnaryOp(
                crate::mir::UnOp::Not,
                Box::new(Operand::Copy(Place::new(verdict))),
            ),
        ),
        span,
    });
    Ok(negated)
}

/// Compare one field of two struct values, reading it at its declared type.
fn emit_field_equality(
    ctx: &mut LoweringContext,
    lhs_place: &Place,
    rhs_place: &Place,
    field_idx: usize,
    field_ty: &Type,
    span: Span,
) -> Result<crate::mir::Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let field = PlaceElem::Field(field_idx);
    let lhs_field = materialize_field(ctx, lhs_place, field.clone(), field_ty, span);
    let rhs_field = materialize_field(ctx, rhs_place, field, field_ty, span);

    let verdict = emit_structural_equality(
        ctx,
        span,
        &field_ty.kind,
        Operand::Copy(Place::new(lhs_field)),
        Operand::Copy(Place::new(rhs_field)),
        true,
    )?;

    // Each field read holds a reference of its own, and is made only on the
    // path that reaches this field: an enclosing comparison that settles on
    // identity or on a discriminant skips it. Released here, where the field's
    // comparison has converged, the release runs on exactly the paths that
    // made the read; left to the enclosing scope, it would also run on the
    // paths that skipped it, releasing a previous loop pass's value again.
    ctx.emit_temp_drop(lhs_field, watermark, span);
    ctx.emit_temp_drop(rhs_field, watermark, span);
    Ok(verdict)
}

/// Combine two boolean locals with `&`.
fn emit_and(
    ctx: &mut LoweringContext,
    lhs: crate::mir::Local,
    rhs: crate::mir::Local,
    span: Span,
) -> crate::mir::Local {
    let combined = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(combined),
            Rvalue::BinaryOp(
                BinOp::BitAnd,
                Box::new(Operand::Copy(Place::new(lhs))),
                Box::new(Operand::Copy(Place::new(rhs))),
            ),
        ),
        span,
    });
    combined
}

/// Emit a scalar equality using primitive BinOp::Eq.
fn emit_scalar_equality(
    ctx: &mut LoweringContext,
    span: Span,
    lhs: Operand,
    rhs: Operand,
    is_eq: bool,
) -> crate::mir::Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let op = if is_eq { BinOp::Eq } else { BinOp::Ne };

    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(result),
            Rvalue::BinaryOp(op, Box::new(lhs), Box::new(rhs)),
        ),
        span,
    });

    result
}
