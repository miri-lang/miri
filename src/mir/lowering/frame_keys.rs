// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR lowering of the keys a `gpu frame` pass asks about.
//!
//! `frame.key_down(Key.W)` and `frame.key_pressed(Key.W)` name a variant of
//! the enum the type checker found marked `@frame_key`; the variant's
//! discriminant is its key's bit. A pass that asks about a key carries both key
//! sets as 32-bit words after its frame inputs ([`FrameKeySet`]), and a query
//! tests its key's bit of its set's word: `(word & (1 << bit % 32)) != 0`.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::statement::Statement;
use crate::ast::types::{frame_key_words, FrameKeySet, Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::{BinOp, Constant, FrameKey, FrameKeyboard, Operand, Place, Rvalue};
use crate::type_checker::context::TypeDefinition;

use super::context::{LoweringContext, NameBinding};
use super::expression::member_expr::enum_unit_variant;
use super::forall_gpu::push_assign;
use super::gpu_frame::{is_frame_member, visit_frame_body};

/// The keys the pass body `body` asks about, or `None` when it asks about
/// none.
pub(super) fn keyboard_read(
    ctx: &LoweringContext,
    body: &Statement,
) -> Result<Option<FrameKeyboard>, LoweringError> {
    let mut queries = Vec::new();
    visit_frame_body(body, &mut |expr| {
        if let ExpressionKind::Call(func, args) = &expr.node {
            if let Some(set) = key_query_set(func) {
                queries.push((set, args.as_slice(), expr.span));
            }
        }
    });
    let Some(&(_, _, span)) = queries.first() else {
        return Ok(None);
    };
    let variants = key_enum_variants(ctx, span)?.len();
    let mut keys = queries
        .into_iter()
        .map(|(set, args, span)| key_named(ctx, set, args, span))
        .collect::<Result<Vec<_>, _>>()?;
    keys.sort_unstable();
    keys.dedup();
    Ok(Some(FrameKeyboard {
        words: frame_key_words(variants),
        keys,
    }))
}

/// Lowers `frame.key_down(k)` and `frame.key_pressed(k)` to the test of the
/// key's bit of its set's word. `None` for any other call.
pub(crate) fn try_lower_frame_key_query(
    ctx: &mut LoweringContext,
    func: &Expression,
    args: &[Expression],
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let Some(set) = key_query_set(func) else {
        return Ok(None);
    };
    let key = key_named(ctx, set, args, expr.span)?;
    let word = key_word_local(ctx, set, key.bit, expr.span)?;
    let span = expr.span;
    let mask = u32_constant(1 << (key.bit % 32), span);
    let masked = ctx.push_temp(Type::new(TypeKind::U32, span), span);
    let test = Rvalue::BinaryOp(
        BinOp::BitAnd,
        Box::new(Operand::Copy(Place::new(word))),
        Box::new(mask),
    );
    push_assign(ctx, masked, test, span);
    let target = match dest {
        Some(place) => place,
        None => Place::new(ctx.push_temp(Type::new(TypeKind::Boolean, span), span)),
    };
    let is_set = Rvalue::BinaryOp(
        BinOp::Ne,
        Box::new(Operand::Copy(Place::new(masked))),
        Box::new(u32_constant(0, span)),
    );
    ctx.push_statement(crate::mir::Statement {
        kind: crate::mir::StatementKind::Assign(target.clone(), is_set),
        span,
    });
    Ok(Some(Operand::Copy(target)))
}

/// The key set the callee `func` asks about, when it is a key query of the
/// frame (`frame.key_down`).
fn key_query_set(func: &Expression) -> Option<FrameKeySet> {
    let ExpressionKind::Member(_, prop) = &func.node else {
        return None;
    };
    let ExpressionKind::Identifier(name, _) = &prop.node else {
        return None;
    };
    is_frame_member(func)
        .then(|| FrameKeySet::from_method_name(name))
        .flatten()
}

/// The key the arguments `args` of a query of `set` name: one variant of the
/// key enum, written as a constant.
fn key_named(
    ctx: &LoweringContext,
    set: FrameKeySet,
    args: &[Expression],
    span: Span,
) -> Result<FrameKey, LoweringError> {
    let key_enum = ctx.type_checker.frame_key_enum();
    let named = match args {
        [key] => key_variant(ctx, key).filter(|(name, _, _)| Some(name.as_str()) == key_enum),
        _ => None,
    };
    match named {
        Some((_, bit, variant)) => Ok(FrameKey {
            bit: u32::try_from(bit).map_err(|_| key_out_of_range(set, span))?,
            name: variant,
        }),
        None => Err(not_a_key_constant(ctx, set, span)),
    }
}

/// The enum, discriminant and name of the payload-free variant `key` names
/// (`Key.W`).
fn key_variant(ctx: &LoweringContext, key: &Expression) -> Option<(String, usize, String)> {
    let ExpressionKind::Member(obj, prop) = &key.node else {
        return None;
    };
    let ExpressionKind::Identifier(variant, _) = &prop.node else {
        return None;
    };
    let (enum_name, position) = enum_unit_variant(ctx, obj, prop)?;
    Some((enum_name, position, variant.clone()))
}

/// The variant names of the enum marked `@frame_key`, in discriminant order.
fn key_enum_variants<'c>(
    ctx: &'c LoweringContext<'_>,
    span: Span,
) -> Result<Vec<&'c str>, LoweringError> {
    let definitions = &ctx.type_checker.type_table.global_type_definitions;
    let definition = ctx
        .type_checker
        .frame_key_enum()
        .and_then(|name| definitions.get(name));
    match definition {
        Some(TypeDefinition::Enum(definition)) => {
            Ok(definition.variants.keys().map(String::as_str).collect())
        }
        Some(_) | None => Err(LoweringError::internal(
            DiagnosticCode::MirValidationFailed,
            "a frame key query type checked with no enum marked `@frame_key`",
            span,
        )),
    }
}

/// The kernel parameter carrying the word of `set` that holds `bit`.
fn key_word_local(
    ctx: &LoweringContext,
    set: FrameKeySet,
    bit: u32,
    span: Span,
) -> Result<crate::mir::Local, LoweringError> {
    let key = set.word_param_key(bit / 32);
    match ctx.resolve_name(key.as_str()) {
        Some(NameBinding::Local(local)) => Ok(*local),
        Some(NameBinding::ElementSlot(_)) | None => Err(LoweringError::internal(
            DiagnosticCode::MirValidationFailed,
            format!("frame.{} has no key word parameter", set.method_name()),
            span,
        )),
    }
}

fn u32_constant(value: u32, span: Span) -> Operand {
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::U32, span),
        literal: Literal::Integer(IntegerLiteral::U32(value)),
    }))
}

/// A key query whose argument is not a key constant: a kernel holds no enum
/// value, so the key it asks about is fixed where the query is written.
fn not_a_key_constant(ctx: &LoweringContext, set: FrameKeySet, span: Span) -> LoweringError {
    let example = key_enum_variants(ctx, span)
        .ok()
        .zip(ctx.type_checker.frame_key_enum())
        .and_then(|(variants, name)| variants.first().map(|v| format!(", such as `{name}.{v}`")))
        .unwrap_or_default();
    LoweringError::unsupported_expression(
        format!(
            "`frame.{}` takes a key written as a constant{example}",
            set.method_name()
        ),
        span,
    )
}

fn key_out_of_range(set: FrameKeySet, span: Span) -> LoweringError {
    LoweringError::internal(
        DiagnosticCode::MirValidationFailed,
        format!(
            "frame.{} names a key past every key word",
            set.method_name()
        ),
        span,
    )
}
