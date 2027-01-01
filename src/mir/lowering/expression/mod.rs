// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{Type, TypeKind, STRING_TYPE_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::mir::symbol::Symbol;
use crate::mir::{
    Operand, Place, Rvalue, StatementKind as MirStatementKind, Terminator, TerminatorKind,
};

use crate::mir::lowering::context::LoweringContext;

pub mod aggregate_to_string;
pub mod array_expr;
pub mod assignment_expr;
pub mod binary_expr;
pub mod call_expr;
pub mod cast_expr;
pub mod class_equality;
pub mod collection_literal;
pub mod conditional_expr;
pub mod enum_position;
pub mod enumvalue_expr;
pub mod field_append;
pub mod field_intrinsic;
pub mod formattedstring_expr;
pub mod function_reference;
pub mod guard_expr;
pub mod identifier_expr;
pub mod index_expr;
pub mod lambda_expr;
pub mod list_expr;
pub mod literal_elements;
pub mod literal_expr;
pub mod logical_expr;
pub mod map_expr;
pub mod match_expr;
pub mod match_nested;
pub mod match_places;
pub mod member_expr;
pub mod namedargument_expr;
pub mod range_expr;
pub mod sequence_difference;
pub mod sequence_to_string;
pub mod set_expr;

pub mod structmember_expr;
pub mod structural_equality;
pub mod structural_hash;
pub mod structural_ordering;
pub mod super_expr;
pub mod testing_intrinsic;
pub mod tuple_expr;
pub mod type_expr;
pub mod unary_expr;
pub mod unshare;
pub mod variants_to_string;
pub mod vector_builtins;
pub mod walked_to_string;

pub fn lower_expression(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let is_outermost = ctx.begin_evaluation();
    let lowered = lower_expression_kind(ctx, expr, dest);
    if is_outermost {
        ctx.end_evaluation();
    }
    lowered
}

/// Lower `expr` by its kind ([`lower_expression`]).
fn lower_expression_kind(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    match &expr.node {
        ExpressionKind::Literal(..) => literal_expr::lower_literal_expr(ctx, expr, dest),
        ExpressionKind::Identifier(..) => identifier_expr::lower_identifier_expr(ctx, expr, dest),
        ExpressionKind::Assignment(..) => assignment_expr::lower_assignment_expr(ctx, expr, dest),
        ExpressionKind::Binary(..) => binary_expr::lower_binary_expr(ctx, expr, dest),
        ExpressionKind::Unary(..) => unary_expr::lower_unary_expr(ctx, expr, dest),
        ExpressionKind::Call(..) => call_expr::lower_call_expr(ctx, expr, dest),
        ExpressionKind::Member(..) => member_expr::lower_member_expr(ctx, expr, dest),
        ExpressionKind::Tuple(..) => tuple_expr::lower_tuple_expr(ctx, expr, dest),
        ExpressionKind::List(..) => list_expr::lower_list_expr(ctx, expr, dest),
        ExpressionKind::Array(..) => array_expr::lower_array_expr(ctx, expr, dest),

        ExpressionKind::Set(..) => set_expr::lower_set_expr(ctx, expr, dest),
        ExpressionKind::Map(..) => map_expr::lower_map_expr(ctx, expr, dest),
        ExpressionKind::Index(..) => index_expr::lower_index_expr(ctx, expr, dest),
        ExpressionKind::Match(..) => match_expr::lower_match_expr(ctx, expr, dest),
        ExpressionKind::Logical(..) => logical_expr::lower_logical_expr(ctx, expr, dest),
        ExpressionKind::Conditional(..) => {
            conditional_expr::lower_conditional_expr(ctx, expr, dest)
        }
        ExpressionKind::Range(..) => range_expr::lower_range_expr(ctx, expr, dest),
        ExpressionKind::Lambda(..) => lambda_expr::lower_lambda_expr(ctx, expr, dest),
        ExpressionKind::FormattedString(..) => {
            formattedstring_expr::lower_formattedstring_expr(ctx, expr, dest)
        }
        ExpressionKind::Guard(..) => guard_expr::lower_guard_expr(ctx, expr, dest),
        ExpressionKind::NamedArgument(..) => {
            namedargument_expr::lower_namedargument_expr(ctx, expr, dest)
        }
        ExpressionKind::Super => super_expr::lower_super_expr(ctx, expr, dest),
        ExpressionKind::EnumValue(..) => enumvalue_expr::lower_enumvalue_expr(ctx, expr, dest),
        ExpressionKind::Type(..) => type_expr::lower_type_expr(ctx, expr, dest),
        ExpressionKind::Cast(..) => cast_expr::lower_cast_expr(ctx, expr, dest),
        ExpressionKind::StructMember(..) => {
            structmember_expr::lower_structmember_expr(ctx, expr, dest)
        }
        ExpressionKind::GenericType(_, _, _) | ExpressionKind::TypeDeclaration(_, _, _, _) => {
            // These should be handled during type checking/resolution.
            // If they reach MIR lowering, they are being used as values incorrectly.
            // Note: A type declaration or generic type expression is not valid as a value expression.
            Err(LoweringError::unsupported_expression(
                "Type declarations cannot be used as expressions".to_string(),
                expr.span,
            ))
        }

        ExpressionKind::ImportPath(_, _) => {
            // ImportPath should only appear in Use statements, not as standalone expressions
            Err(LoweringError::unsupported_expression(
                "ImportPath expressions are only valid in use statements".to_string(),
                expr.span,
            ))
        }
        ExpressionKind::Block(..) => Err(block_outside_a_branch(expr.span)),
    }
}

/// The internal error for a block expression reached as a value of its own.
///
/// The parser writes a block expression only as a branch of an `if`, and
/// every branch is stored through
/// [`crate::mir::lowering::variable::store_branch_value`], which opens the
/// block in a scope of its own so its bindings end with it and a name it
/// shadows is the outer binding again after it. A block reached here was
/// handed over without that scope, so it is refused rather than lowered with
/// its bindings left to outlive it.
fn block_outside_a_branch(span: crate::error::syntax::Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirCustomLoweringError,
        "a block expression is lowered only as a branch of an `if`, in a scope of its own",
        span,
    )
}

/// Emits MIR to convert an operand to its String representation.
///
/// Handles `String` (identity), `Boolean` (cast to int → `miri_rt_bool_to_string`),
/// `F32` (`miri_rt_f32_to_string`), `Float`/`F64` (`miri_rt_float_to_string`),
/// signed integers up to 64 bits (`miri_rt_int_to_string`), unsigned integers up
/// to 64 bits (`miri_rt_uint_to_string`), and the 128-bit widths, which are
/// passed by address (`miri_rt_i128_to_string` / `miri_rt_u128_to_string`)
/// because they do not fit a value word. An optional, a result or an enum
/// renders its payload the same way. Returns an error for unsupported types.
pub(super) fn emit_to_string(
    ctx: &mut LoweringContext,
    operand: Operand,
    type_kind: &TypeKind,
    span: &crate::error::syntax::Span,
) -> Result<crate::mir::place::Local, LoweringError> {
    emit_to_string_with(ctx, operand, type_kind, span, interpolated_part_string)
}

/// Renders a value of type `kind` held by `operand` into a String local.
///
/// A value built from other values hands each of its parts to one of these,
/// so the caller decides how a payload, a field or an element reads.
pub(super) type ValueRenderer = fn(
    &mut LoweringContext,
    &TypeKind,
    Operand,
    crate::error::syntax::Span,
) -> Result<crate::mir::place::Local, LoweringError>;

/// Render a payload inside an interpolated value as interpolation renders
/// the payload's own type.
fn interpolated_part_string(
    ctx: &mut LoweringContext,
    kind: &TypeKind,
    operand: Operand,
    span: crate::error::syntax::Span,
) -> Result<crate::mir::place::Local, LoweringError> {
    emit_to_string(ctx, operand, kind, &span)
}

/// Emits MIR to convert an operand to its String representation, as
/// `emit_to_string` does, with every payload of an optional, a result or an
/// enum rendered by `render_payload`.
pub(super) fn emit_to_string_with(
    ctx: &mut LoweringContext,
    operand: Operand,
    type_kind: &TypeKind,
    span: &crate::error::syntax::Span,
    render_payload: ValueRenderer,
) -> Result<crate::mir::place::Local, LoweringError> {
    match type_kind {
        TypeKind::String => {
            // Already a string — read it into a temp Local, which RC
            // insertion funds with a retain of its own.
            let temp = ctx.push_temp(Type::new(TypeKind::String, *span), *span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(operand)),
                span: *span,
            });
            Ok(temp)
        }
        TypeKind::Boolean => {
            // Bool is I8 at the MIR level; widen to Int before calling runtime.
            let int_ty = Type::new(TypeKind::Int, *span);
            let int_temp = ctx.push_temp(int_ty.clone(), *span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(int_temp),
                    Rvalue::Cast(Box::new(operand), int_ty),
                ),
                span: *span,
            });
            let call_args = vec![Operand::Copy(Place::new(int_temp))];
            emit_runtime_to_string(
                ctx,
                &crate::mir::compiler_intrinsics::BOOL_TO_STRING,
                call_args,
                span,
            )
        }
        TypeKind::F32 => {
            // Format the f32 directly. Promoting to f64 first would surface the
            // f32→f64 representation error (`0.1f32` → `0.10000000149011612`),
            // so the f32 keeps its own shortest round-trip rendering.
            let call_args = vec![operand];
            emit_runtime_to_string(
                ctx,
                &crate::mir::compiler_intrinsics::F32_TO_STRING,
                call_args,
                span,
            )
        }
        TypeKind::Float | TypeKind::F64 => {
            let call_args = vec![operand];
            emit_runtime_to_string(
                ctx,
                &crate::mir::compiler_intrinsics::FLOAT_TO_STRING,
                call_args,
                span,
            )
        }
        TypeKind::I128 | TypeKind::U128 => {
            // 128 bits do not fit the value word the narrower formatters are
            // called with, so the value travels by address: casting it into a
            // temp of its own width and handing over that temp's address keeps
            // every byte, where a value-word call would deliver only the low
            // one. The cast extends a narrower operand by its own signedness so
            // the upper half is the value's, not whatever lay beside it.
            let wide_ty = Type::new(type_kind.clone(), *span);
            let wide_temp = ctx.push_temp(wide_ty.clone(), *span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(wide_temp),
                    Rvalue::Cast(Box::new(operand), wide_ty.clone()),
                ),
                span: *span,
            });
            let addr = crate::mir::lowering::dispatch::spill_operand_to_address(
                ctx,
                Operand::Copy(Place::new(wide_temp)),
                wide_ty,
                *span,
            );
            let runtime_fn = if matches!(type_kind, TypeKind::U128) {
                &crate::mir::compiler_intrinsics::U128_TO_STRING
            } else {
                &crate::mir::compiler_intrinsics::I128_TO_STRING
            };
            emit_runtime_to_string(ctx, runtime_fn, vec![addr], span)
        }
        TypeKind::Int
        | TypeKind::I64
        | TypeKind::U64
        | TypeKind::I32
        | TypeKind::I16
        | TypeKind::I8
        | TypeKind::U32
        | TypeKind::U16
        | TypeKind::U8
        | TypeKind::Error => {
            // Widen to the 64-bit int slot the runtime formatters expect. The
            // cast is signedness-aware, so unsigned types zero-extend and keep
            // their magnitude. Unsigned types then format via the unsigned
            // helper so a value >= 2^63 renders as its magnitude rather than a
            // negative `i64`; signed types keep the signed helper.
            let is_unsigned = matches!(
                type_kind,
                TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64
            );
            let int_ty = Type::new(TypeKind::Int, *span);
            let int_temp = ctx.push_temp(int_ty.clone(), *span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(int_temp),
                    Rvalue::Cast(Box::new(operand), int_ty),
                ),
                span: *span,
            });
            let call_args = vec![Operand::Copy(Place::new(int_temp))];
            let runtime_fn = if is_unsigned {
                &crate::mir::compiler_intrinsics::UINT_TO_STRING
            } else {
                &crate::mir::compiler_intrinsics::INT_TO_STRING
            };
            emit_runtime_to_string(ctx, runtime_fn, call_args, span)
        }
        TypeKind::Option(inner) => {
            variants_to_string::emit_option_to_string(ctx, operand, inner, span, render_payload)
        }
        TypeKind::Result(_ok_expr, _err_expr) => {
            // Result is treated as a special enum with Ok and Err variants.
            // Both the ok and error type expressions are carried but not needed
            // for rendering (the enum definition provides the variant structure).
            variants_to_string::emit_enum_to_string(
                ctx,
                operand,
                "Result",
                None,
                span,
                render_payload,
            )
        }
        TypeKind::Custom(name, type_args) => {
            // Check if this is an enum and dispatch to enum rendering.
            if ctx
                .type_checker
                .type_table
                .global_type_definitions
                .get(name)
                .map(|def| matches!(def, crate::type_checker::context::TypeDefinition::Enum(_)))
                .unwrap_or(false)
            {
                variants_to_string::emit_enum_to_string(
                    ctx,
                    operand,
                    name,
                    type_args.as_deref(),
                    span,
                    render_payload,
                )
            } else {
                Err(LoweringError::unsupported_expression(
                    format!(
                        "Cannot convert type '{}' to String in formatted string",
                        name
                    ),
                    *span,
                ))
            }
        }
        other => Err(LoweringError::unsupported_expression(
            format!(
                "Cannot convert type '{}' to String in formatted string",
                crate::ast::formatter::types::type_text(other)
            ),
            *span,
        )),
    }
}

/// Emits a call to a runtime type-to-string conversion function.
///
/// Creates a `TerminatorKind::Call` to the named runtime function, returns the
/// `Local` holding the resulting `String`.
fn emit_runtime_to_string(
    ctx: &mut LoweringContext,
    runtime_fn: &crate::mir::compiler_intrinsics::Intrinsic,
    args: Vec<Operand>,
    span: &crate::error::syntax::Span,
) -> Result<crate::mir::place::Local, LoweringError> {
    let result = ctx.push_temp(Type::new(TypeKind::String, *span), *span);
    let func_op = Operand::runtime(runtime_fn.callee(), *span);
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result),
            target: Some(target_bb),
        },
        *span,
    ));
    ctx.set_current_block(target_bb);
    Ok(result)
}

/// Emits an append of the string `right` holds onto the string `left` holds,
/// taking over `left`'s reference, and returns the local holding the result:
/// `left` itself grown in place when nothing else held it, a new string
/// otherwise. `left` must be a temp the caller owns and does not release.
pub(super) fn emit_string_append(
    ctx: &mut LoweringContext,
    left: crate::mir::place::Local,
    right: crate::mir::place::Local,
    span: &crate::error::syntax::Span,
) -> crate::mir::place::Local {
    let result = ctx.push_temp(Type::new(TypeKind::String, *span), *span);
    let append = Operand::runtime(
        crate::mir::compiler_intrinsics::STRING_APPEND.callee(),
        *span,
    );
    let args = vec![
        Operand::Move(Place::new(left)),
        Operand::Copy(Place::new(right)),
    ];
    let destination = Place::new(result);
    super::dispatch::emit_call_terminator(
        ctx,
        append,
        args,
        Vec::new(),
        Vec::new(),
        destination,
        *span,
    );
    result
}

/// Emits a call to `String.concat` and returns the result local.
///
/// Concatenates two String values by calling the `concat` method of `String`.
/// After the call returns, this function sets the current block to the target
/// and returns the result local. The caller is responsible for tracking and
/// releasing the left and right operands if they are temporary values.
pub(super) fn emit_string_concat(
    ctx: &mut LoweringContext,
    left: crate::mir::place::Local,
    right: crate::mir::place::Local,
    span: &crate::error::syntax::Span,
) -> Result<crate::mir::place::Local, LoweringError> {
    let concat = (
        STRING_TYPE_NAME,
        crate::ast::implicit_methods::CONCAT_METHOD_NAME,
    );
    crate::mir::lowering::kept_parameters::refuse_lending_to_a_keeper(ctx, concat, *span)?;
    let result = ctx.push_temp(Type::new(TypeKind::String, *span), *span);
    let mut call_args = vec![
        Operand::Copy(Place::new(left)),
        Operand::Copy(Place::new(right)),
    ];
    if let Some(al) = ctx.allocator_local() {
        call_args.push(Operand::Copy(Place::new(al)));
    }
    let func_op = Operand::function(
        Symbol::method(
            STRING_TYPE_NAME,
            &[],
            crate::ast::implicit_methods::CONCAT_METHOD_NAME,
            &[],
        ),
        *span,
    );
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: call_args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result),
            target: Some(target_bb),
        },
        *span,
    ));
    ctx.set_current_block(target_bb);
    Ok(result)
}
