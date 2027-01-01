// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind, RangeExpressionType};
use crate::ast::literal::{IntegerLiteral, Literal};
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::mir::{
    BinOp, Constant, Operand, Place, PlaceElem, Rvalue, StatementKind as MirStatementKind,
    Terminator, TerminatorKind,
};
use crate::runtime_fns::rt;

use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::dispatch::conform_lookup_operand;
use crate::mir::lowering::expression::member_expr::{extract_integer_index, lower_tuple_element};
use crate::mir::lowering::helpers::ensure_place;
use crate::mir::lowering::sequencing::lower_operand;

pub(crate) fn lower_index_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Index(obj, index_expr) = &expr.node else {
        unreachable!()
    };

    // Map index access dispatches to a runtime call.
    if is_map_index(ctx, obj) {
        return lower_map_index_read(ctx, expr, obj, index_expr, dest);
    }

    // String character indexing and range slicing dispatch to runtime calls.
    if is_string_index(ctx, obj) {
        return lower_string_index_read(ctx, expr, obj, index_expr, dest);
    }

    // Watermark so we can release any managed temp created for `obj` (e.g. an
    // array literal) once the element has been read out of it.
    let obj_watermark = ctx.body.local_decls.len();
    let obj_operand = lower_operand(ctx, obj)?;

    // A tuple indexed by an integer literal names one position, as `t.1` does;
    // only a tuple picked by a value is read through an `Index` projection.
    if let Some(position) = literal_tuple_position(ctx, obj, index_expr) {
        return lower_tuple_element(ctx, obj_operand, obj, obj_watermark, position, expr, dest);
    }

    let obj_place = ensure_place(ctx, obj_operand, obj.span);

    let index_operand = lower_operand(ctx, index_expr)?;
    let index_operand = crate::mir::lowering::helpers::index_at_int(ctx, index_operand, index_expr);
    let index_local = ensure_index_local(ctx, index_expr, index_operand);

    let mut indexed_place = obj_place.clone();
    indexed_place.projection.push(PlaceElem::index(index_local));

    finish_index_read(ctx, indexed_place, &obj_place, obj_watermark, expr, dest)
}

/// The position `obj[index_expr]` names when `obj` is a tuple and the index is
/// an integer literal: the one form the type checker accepts for a tuple whose
/// elements differ, and the one it types by that position's element.
fn literal_tuple_position(
    ctx: &LoweringContext,
    obj: &Expression,
    index_expr: &Expression,
) -> Option<usize> {
    let is_tuple = ctx
        .type_checker
        .get_type(obj.id)
        .is_some_and(|t| matches!(t.kind, TypeKind::Tuple(_)));
    match &index_expr.node {
        ExpressionKind::Literal(Literal::Integer(value)) if is_tuple => {
            Some(extract_integer_index(value))
        }
        _ => None,
    }
}

/// True when `obj` is a `String` (indexing it lowers to a runtime call).
fn is_string_index(ctx: &LoweringContext, obj: &Expression) -> bool {
    ctx.type_checker
        .get_type(obj.id)
        .map(|t| t.kind == TypeKind::String)
        .unwrap_or(false)
}

/// Lowers `string[index]` or `string[range]` to a runtime call (`rt::STRING_CHAR_AT` or `rt::STRING_SUBSTRING`).
fn lower_string_index_read(
    ctx: &mut LoweringContext,
    expr: &Expression,
    obj: &Expression,
    index_expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let obj_watermark = ctx.body.local_decls.len();
    let obj_operand = lower_operand(ctx, obj)?;
    let obj_place = ensure_place(ctx, obj_operand.clone(), obj.span);

    let result_ty = Type::new(TypeKind::String, expr.span);
    let destination = match &dest {
        Some(d) => d.clone(),
        None => Place::new(ctx.push_temp(result_ty, expr.span)),
    };

    if let ExpressionKind::Range(start_expr, end_opt, range_type) = &index_expr.node {
        lower_string_range_slice(
            ctx,
            expr,
            obj_operand,
            index_expr,
            start_expr,
            end_opt,
            range_type,
            &destination,
        )?;
    } else {
        lower_string_char_at(ctx, expr, obj_operand, index_expr, &destination)?;
    }

    ctx.emit_temp_drop(obj_place.local, obj_watermark, expr.span);

    Ok(Operand::Copy(destination))
}

/// Lowers `string[range]` to `rt::STRING_SUBSTRING`.
#[allow(clippy::too_many_arguments)]
fn lower_string_range_slice(
    ctx: &mut LoweringContext,
    expr: &Expression,
    obj_operand: Operand,
    index_expr: &Expression,
    start_expr: &Expression,
    end_opt: &Option<Box<Expression>>,
    range_type: &RangeExpressionType,
    destination: &Place,
) -> Result<(), LoweringError> {
    let start_watermark = ctx.body.local_decls.len();
    let start_op = lower_operand(ctx, start_expr)?;
    let start_op = crate::mir::lowering::helpers::index_at_int(ctx, start_op, start_expr);
    let start_place = match &start_op {
        Operand::Copy(p) | Operand::Move(p) => Some(p.local),
        _ => None,
    };

    let (end_op, end_watermark, end_place) = if let Some(end_expr_box) = end_opt {
        let end_expr = end_expr_box.as_ref();
        let watermark = ctx.body.local_decls.len();
        let raw_op = lower_operand(ctx, end_expr)?;
        let raw_op = crate::mir::lowering::helpers::index_at_int(ctx, raw_op, end_expr);
        let place = match &raw_op {
            Operand::Copy(p) | Operand::Move(p) => Some(p.local),
            _ => None,
        };
        let op = if *range_type == RangeExpressionType::Inclusive {
            let one = Operand::Constant(Box::new(Constant {
                span: index_expr.span,
                ty: Type::new(TypeKind::Int, index_expr.span),
                literal: Literal::Integer(IntegerLiteral::I64(1)),
            }));
            let temp = ctx.push_temp(Type::new(TypeKind::Int, index_expr.span), index_expr.span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(temp),
                    Rvalue::BinaryOp(BinOp::Add, Box::new(raw_op), Box::new(one)),
                ),
                span: index_expr.span,
            });
            Operand::Copy(Place::new(temp))
        } else {
            raw_op
        };
        (op, watermark, place)
    } else {
        let watermark = ctx.body.local_decls.len();
        let temp = ctx.push_temp(Type::new(TypeKind::Int, index_expr.span), index_expr.span);
        let func = ctx.declared_runtime_operand(rt::STRING_CHAR_COUNT, index_expr.span)?;
        let bb = ctx.new_basic_block();
        ctx.set_terminator(Terminator::new(
            TerminatorKind::Call {
                func,
                args: vec![obj_operand.clone()],
                arg_modes: Vec::new(),
                arg_handles: Vec::new(),
                flags: crate::mir::CallFlags::default(),
                destination: Place::new(temp),
                target: Some(bb),
            },
            index_expr.span,
        ));
        ctx.set_current_block(bb);
        (Operand::Copy(Place::new(temp)), watermark, None)
    };

    let func_op = ctx.declared_runtime_operand(rt::STRING_SUBSTRING, expr.span)?;
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![obj_operand, start_op, end_op],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: destination.clone(),
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);

    if let Some(end_local) = end_place {
        ctx.emit_temp_drop(end_local, end_watermark, index_expr.span);
    }
    if let Some(start_local) = start_place {
        ctx.emit_temp_drop(start_local, start_watermark, index_expr.span);
    }

    Ok(())
}

/// Lowers `string[index]` to `rt::STRING_CHAR_AT`.
fn lower_string_char_at(
    ctx: &mut LoweringContext,
    expr: &Expression,
    obj_operand: Operand,
    index_expr: &Expression,
    destination: &Place,
) -> Result<(), LoweringError> {
    let index_watermark = ctx.body.local_decls.len();
    let index_op = lower_operand(ctx, index_expr)?;
    let index_op = crate::mir::lowering::helpers::index_at_int(ctx, index_op, index_expr);
    let index_place = match &index_op {
        Operand::Copy(place) | Operand::Move(place) => Some(place.local),
        _ => None,
    };

    let func_op = ctx.declared_runtime_operand(rt::STRING_CHAR_AT, expr.span)?;
    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![obj_operand, index_op],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: destination.clone(),
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);

    if let Some(index_local) = index_place {
        ctx.emit_temp_drop(index_local, index_watermark, index_expr.span);
    }

    Ok(())
}

/// True when `obj` is a `Map` (indexing it lowers to a runtime call).
fn is_map_index(ctx: &LoweringContext, obj: &Expression) -> bool {
    ctx.type_checker
        .get_type(obj.id)
        .map(|t| t.kind.as_builtin_collection() == Some(BuiltinCollectionKind::Map))
        .unwrap_or(false)
}

/// Materialize the index operand into a bare local (`PlaceElem::Index` requires
/// a `Local`), spilling to a temp when it is projected or a constant.
pub(crate) fn ensure_index_local(
    ctx: &mut LoweringContext,
    index_expr: &Expression,
    index_operand: Operand,
) -> crate::mir::Local {
    match index_operand {
        Operand::Copy(p) | Operand::Move(p) if p.projection.is_empty() => p.local,
        _ => {
            let ty = ctx
                .recorded_type(index_expr.id)
                .unwrap_or_else(|| Type::new(TypeKind::Int, index_expr.span));
            let temp = ctx.push_temp(ty, index_expr.span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(index_operand)),
                span: index_expr.span,
            });
            temp
        }
    }
}

/// Emit the indexed read into `dest` (or a temp), releasing the collection
/// after the element is read when it is a temporary this expression built.
///
/// An element that is a resource is lent: the collection stays its one
/// holder, so the enclosing scope releases the collection, after every use of
/// the element. Any other element is copied out, and the collection released
/// at once.
fn finish_index_read(
    ctx: &mut LoweringContext,
    indexed_place: Place,
    obj_place: &Place,
    obj_watermark: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    // The type is read through the active instantiation substitution. A read
    // inside a generic body is recorded once, against the body's own
    // parameter, so raw it types the temp `List<T>` — and a `T` element is
    // managed by nothing, so a write through that temp releases neither what
    // it replaces nor what it holds.
    let elem_ty = ctx
        .recorded_type(expr.id)
        .unwrap_or_else(|| Type::new(TypeKind::Int, expr.span));
    let is_temporary = ctx.is_released_by_expression(obj_place.local, obj_watermark);
    let is_lent = is_temporary && ctx.type_checker.resource_types().holds(&elem_ty.kind);
    if is_lent {
        ctx.register_scope_temp(obj_place.local);
    }
    if is_lent || !is_temporary {
        // The collection outlives the read, so the projected place is a borrow
        // of the element it still holds; a consumer that keeps it copies it,
        // which raises the count.
        return Ok(match dest {
            Some(dest) => store_element(ctx, indexed_place, dest, expr.span),
            None => Operand::Copy(indexed_place),
        });
    }
    let dest = dest.unwrap_or_else(|| Place::new(ctx.push_temp(elem_ty, expr.span)));
    let element = store_element(ctx, indexed_place, dest, expr.span);
    ctx.emit_temp_drop(obj_place.local, obj_watermark, expr.span);
    Ok(element)
}

/// Copies the element at `indexed_place` into `dest`, and reads it there.
fn store_element(
    ctx: &mut LoweringContext,
    indexed_place: Place,
    dest: Place,
    span: crate::error::syntax::Span,
) -> Operand {
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(dest.clone(), Rvalue::Use(Operand::Copy(indexed_place))),
        span,
    });
    Operand::Copy(dest)
}

/// Lowers `map[key]` to a `miri_rt_map_get_checked(map, key)` runtime call.
///
/// Uses the checked variant that aborts on missing key, consistent with
/// array out-of-bounds behavior. For safe access, use `m.get(key)` which
/// returns `V?`.
fn lower_map_index_read(
    ctx: &mut LoweringContext,
    expr: &Expression,
    obj: &Expression,
    key_expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let obj_watermark = ctx.body.local_decls.len();
    let obj_op = lower_operand(ctx, obj)?;
    let map_local = obj_op.place().map(|place| place.local);
    let key_watermark = ctx.body.local_decls.len();
    let key_op = lower_operand(ctx, key_expr)?;

    let key_op = conform_lookup_operand(ctx, key_op, key_expr, obj);
    let key_place = match &key_op {
        Operand::Copy(place) | Operand::Move(place) => Some(place.local),
        Operand::Constant(_) | Operand::Function(_) => None,
    };

    let func_op = Operand::runtime(
        crate::mir::compiler_intrinsics::MAP_GET_CHECKED.callee(),
        expr.span,
    );

    let (destination, borrows) = map_read_destination(ctx, expr, dest.as_ref());

    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![obj_op, key_op],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: destination.clone(),
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);
    // The lookup only reads the key, so a key the index expression built is
    // released here; one some binding holds is left to it.
    if let Some(key_local) = key_place {
        ctx.emit_temp_drop(key_local, key_watermark, expr.span);
    }

    let result = match dest {
        Some(d) if borrows => {
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(Operand::Copy(destination))),
                span: expr.span,
            });
            d
        }
        Some(_) | None => destination,
    };
    if let Some(map) = map_local {
        release_indexed_map(ctx, map, &result, obj_watermark, expr);
    }
    Ok(Operand::Copy(result))
}

/// Where `map[key]`, the expression `expr`, lands its result, and whether
/// that result borrows the entry the map holds.
fn map_read_destination(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<&Place>,
) -> (Place, bool) {
    // Read through the active instantiation substitution, for the reason the
    // list read gives: a value type recorded against a generic parameter says
    // nothing about whether the entry is managed.
    let result_ty = ctx
        .recorded_type(expr.id)
        .unwrap_or_else(|| Type::new(TypeKind::Int, expr.span));

    // Indexing reads through to the entry the map still owns, so the result is a
    // borrow: the intrinsic does not raise the count, and releasing it would take
    // a reference away from the map that is still holding the value. A borrowed
    // result therefore always lands in a borrowed temp; a destination that owns
    // what it holds, such as a `let` binding, takes a copy of it, which raises
    // the count for the binding to release.
    let borrows = ctx.holds_counted(&result_ty.kind)
        && (crate::mir::compiler_intrinsics::MAP_GET_CHECKED.effect()).hands_back_a_borrow();
    let destination = match dest {
        Some(d) if !borrows => d.clone(),
        Some(_) | None => {
            let temp = ctx.push_temp(result_ty, expr.span);
            if borrows {
                ctx.mark_borrowed_temp(temp);
            }
            Place::new(temp)
        }
    };
    (destination, borrows)
}

/// Releases `map`, the local an index expression read its map from, once the
/// index result read off it, `result`, no longer needs it.
///
/// Only a temporary the expression holds a reference in is released: a map it
/// built (`table()["a"]`), or one read ahead of a key that could replace the
/// binding. A map a binding or a scope holds is left to it. A borrowed entry,
/// and a resource wherever it is read into (`let h = table()["a"]`), lives only
/// as long as the map holding it, so the enclosing scope releases the temporary
/// then, after every use of the result; any other result is a value of its own
/// and needs the map no longer.
fn release_indexed_map(
    ctx: &mut LoweringContext,
    map: crate::mir::Local,
    result: &Place,
    watermark: usize,
    expr: &Expression,
) {
    if !ctx.is_released_by_expression(map, watermark) {
        return;
    }
    if ctx.borrowed_temps.contains(&result.local) || ctx.reads_a_resource(expr) {
        ctx.register_scope_temp(map);
    } else {
        ctx.emit_temp_drop(map, watermark, expr.span);
    }
}
