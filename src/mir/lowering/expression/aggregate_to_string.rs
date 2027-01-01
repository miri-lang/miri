// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders a class or struct value as `Name(field=value, ...)` and a tuple
//! as `(value, ...)` for assertion failure messages. Every field or element
//! is rendered by the renderer the caller hands in, so a nested tuple, a
//! list or a struct reads inside an aggregate as it does on its own.
//!
//! This rendering is reachable only from the assertion lowering. String
//! interpolation deliberately does not accept a class, a struct or a tuple:
//! naming every field is a debugging view, and letting `f"{p}"` produce it
//! would settle the question of what a type's displayed form is before that
//! question has been answered.

use crate::ast::literal::Literal;
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::expression::{emit_string_concat, ValueRenderer};
use crate::mir::place::Local;
use crate::mir::{Constant, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind};

/// How an aggregate is written: the text before its parts, each part's label
/// and type in storage order, and the text after them.
struct AggregateShape {
    open: String,
    parts: Vec<Part>,
    close: &'static str,
}

/// One field or element: the text written before its value (`name=` for a
/// field, nothing for a tuple element) and the type it is read at.
struct Part {
    label: String,
    ty: Type,
}

/// Render `operand`, a value of type `kind`, as `Name(field=value, ...)` for
/// a class or a struct and as `(value, ...)` for a tuple, returning the
/// String local.
///
/// Returns `None` for any other type, leaving the caller to pick another
/// rendering.
pub(super) fn emit_aggregate_debug_string(
    ctx: &mut LoweringContext,
    operand: Operand,
    kind: &TypeKind,
    span: &Span,
    render_part: ValueRenderer,
) -> Option<Result<Local, LoweringError>> {
    let shape = aggregate_shape(ctx, kind)?;
    Some(render_aggregate(ctx, operand, &shape, span, render_part))
}

/// How a value of type `kind` is written, or `None` when it is not a tuple,
/// a class or a struct.
fn aggregate_shape(ctx: &LoweringContext, kind: &TypeKind) -> Option<AggregateShape> {
    if let TypeKind::Tuple(elements) = kind {
        return Some(tuple_shape(ctx, elements));
    }
    let TypeKind::Custom(type_name, type_args) = kind else {
        return None;
    };
    let parts = aggregate_fields(ctx, type_name, type_args.as_deref())?
        .into_iter()
        .map(|(name, ty)| Part {
            label: format!("{name}="),
            ty,
        })
        .collect();
    let written_name = crate::ast::type_identity::source_name(type_name);
    Some(AggregateShape {
        open: format!("{written_name}("),
        parts,
        close: ")",
    })
}

/// A tuple is written as its literal is: its elements between parentheses,
/// and a single element followed by the comma that makes it a tuple.
fn tuple_shape(ctx: &LoweringContext, elements: &[TypeArgument]) -> AggregateShape {
    let parts: Vec<Part> = elements
        .iter()
        .map(|element| {
            let ty = crate::mir::lowering::resolve_argument_type(ctx.type_checker, element);
            Part {
                label: String::new(),
                ty: crate::mir::lowering::apply_generic_sub(&ty, &ctx.generic_subs),
            }
        })
        .collect();
    let close = if parts.len() == 1 { ",)" } else { ")" };
    AggregateShape {
        open: "(".to_string(),
        parts,
        close,
    }
}

/// The fields of a class or struct instance carrying `type_args`, each at
/// the type it has in that instance, or `None` for any other type.
fn aggregate_fields(
    ctx: &LoweringContext,
    type_name: &str,
    type_args: Option<&[TypeArgument]>,
) -> Option<Vec<(String, Type)>> {
    let (generics, declared): (_, Vec<(String, Type)>) =
        match ctx.type_checker.type_definitions().get(type_name) {
            Some(crate::type_checker::context::TypeDefinition::Class(class_def)) => (
                class_def.generics.as_deref(),
                class_def
                    .fields
                    .iter()
                    .map(|(name, info)| (name.clone(), info.ty.clone()))
                    .collect(),
            ),
            Some(crate::type_checker::context::TypeDefinition::Struct(struct_def)) => (
                struct_def.generics.as_deref(),
                struct_def
                    .fields
                    .iter()
                    .map(|(name, ty, _)| (name.clone(), ty.clone()))
                    .collect(),
            ),
            _ => return None,
        };
    let fields = declared
        .into_iter()
        .map(|(name, ty)| {
            let ty = crate::mir::instantiation::member_type_at(generics, type_args, &ty);
            (
                name,
                crate::mir::lowering::apply_generic_sub(&ty, &ctx.generic_subs),
            )
        })
        .collect();
    Some(fields)
}

fn render_aggregate(
    ctx: &mut LoweringContext,
    operand: Operand,
    shape: &AggregateShape,
    span: &Span,
    render_part: ValueRenderer,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let base = crate::mir::lowering::helpers::ensure_place(ctx, operand, *span);

    let mut acc = emit_string_literal(ctx, &shape.open, *span);

    for (part_idx, part) in shape.parts.iter().enumerate() {
        if part_idx > 0 {
            let separator = emit_string_literal(ctx, ", ", *span);
            acc = concat_and_release(ctx, acc, separator, watermark, span)?;
        }

        if !part.label.is_empty() {
            let label = emit_string_literal(ctx, &part.label, *span);
            acc = concat_and_release(ctx, acc, label, watermark, span)?;
        }

        let field = FieldRead {
            base: &base,
            index: part_idx,
            ty: &part.ty,
        };
        let rendered = render_field(ctx, &field, watermark, span, render_part)?;
        acc = concat_and_release(ctx, acc, rendered, watermark, span)?;
    }

    let close = emit_string_literal(ctx, shape.close, *span);
    concat_and_release(ctx, acc, close, watermark, span)
}

/// A field or element of `base` at position `index`, of type `ty`.
struct FieldRead<'a> {
    base: &'a Place,
    index: usize,
    ty: &'a Type,
}

/// Render one field, reading it at its own declared type.
///
/// `Operand::ty` ignores projections, so a field read straight from a
/// projected place is read at the base slot's width; materializing through a
/// typed temp first is what keeps a float from rendering as its bit pattern.
fn render_field(
    ctx: &mut LoweringContext,
    field: &FieldRead,
    watermark: usize,
    span: &Span,
    render_part: ValueRenderer,
) -> Result<Local, LoweringError> {
    let field_ty = field.ty;
    let field_temp = ctx.push_temp(field_ty.clone(), *span);
    let mut field_place = field.base.clone();
    field_place.projection.push(PlaceElem::Field(field.index));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(field_temp),
            Rvalue::Use(Operand::Copy(field_place)),
        ),
        span: *span,
    });

    let rendered = render_part(
        ctx,
        &field_ty.kind,
        Operand::Copy(Place::new(field_temp)),
        *span,
    )?;

    if ctx.holds_counted(&field_ty.kind) {
        ctx.emit_temp_drop(field_temp, watermark, *span);
    }
    Ok(rendered)
}

/// Concatenate two rendered strings and release both inputs.
fn concat_and_release(
    ctx: &mut LoweringContext,
    lhs: Local,
    rhs: Local,
    watermark: usize,
    span: &Span,
) -> Result<Local, LoweringError> {
    let joined = emit_string_concat(ctx, lhs, rhs, span)?;
    ctx.emit_temp_drop(lhs, watermark, *span);
    ctx.emit_temp_drop(rhs, watermark, *span);
    Ok(joined)
}

/// Materialise a String constant into a fresh temp.
pub(super) fn emit_string_literal(ctx: &mut LoweringContext, text: &str, span: Span) -> Local {
    let ty = Type::new(TypeKind::String, span);
    let temp = ctx.push_temp(ty.clone(), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(temp),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty,
                literal: Literal::String(text.to_string()),
            }))),
        ),
        span,
    });
    temp
}
