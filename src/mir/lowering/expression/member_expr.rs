// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{
    frame_input_param_key, Type, TypeKind, FRAME_INPUT_FIELDS, FRAME_INPUT_IDENT,
    GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT,
};
use crate::error::lowering::LoweringError;
use crate::mir::symbol::Symbol;
use crate::mir::{
    AggregateKind, Constant, Dimension, GpuIntrinsic, Operand, Place, PlaceElem, Rvalue,
    StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::vector_reads::leading_vector_read;

use std::rc::Rc;

use crate::mir::lowering::context::{LoweringContext, NameBinding};
use crate::mir::lowering::helpers::ensure_place;

/// Returns the kernel-context field name in `<kernel>.<field>` intermediate
/// identifiers (e.g. `"thread_idx"` for `"kernel.thread_idx"`), or `None` when
/// `sym` is not a kernel-context member access.
fn kernel_context_field(sym: &str) -> Option<&str> {
    sym.strip_prefix(KERNEL_CONTEXT_IDENT)
        .and_then(|rest| rest.strip_prefix('.'))
}

/// Extract integer index from an IntegerLiteral.
pub(super) fn extract_integer_index(val: &crate::ast::literal::IntegerLiteral) -> usize {
    match val {
        crate::ast::literal::IntegerLiteral::I8(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::I16(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::I32(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::I64(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::I128(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::U8(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::U16(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::U32(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::U64(v) => *v as usize,
        crate::ast::literal::IntegerLiteral::U128(v) => *v as usize,
    }
}

/// Lower the read of element `idx` of the tuple `obj_operand` holds, a
/// position fixed at compile time: `t.1` and `t[1]` alike.
///
/// The element is reached by a `Field` projection, which every later stage
/// types by that position alone. An `Index` projection would claim the tuple
/// is homogeneous and type the read by its first element, so a counted
/// element behind a scalar one would go unretained, and an element of a tuple
/// whose elements differ in width would be read at the wrong offset.
pub(super) fn lower_tuple_element(
    ctx: &mut LoweringContext,
    obj_operand: Operand,
    obj: &Expression,
    obj_watermark: usize,
    idx: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let obj_place = ensure_place(ctx, obj_operand, obj.span);
    let base = obj_place.local;
    let result = lower_tuple_field_access(ctx, obj_place, idx, expr, dest)?;
    release_field_access_base(ctx, base, obj_watermark, &result, expr);
    Ok(result)
}

/// Lower a field access on a tuple type.
fn lower_tuple_field_access(
    ctx: &mut LoweringContext,
    mut obj_place: Place,
    idx: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    obj_place.projection.push(PlaceElem::Field(idx));

    // Reading an element leaves it in the tuple, which still releases it, so the
    // read is a copy: a binding that takes it gets a reference of its own.
    let operand = Operand::Copy(obj_place);

    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(operand)),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        Ok(operand)
    }
}

/// Lower a field access on a struct or class type.
///
/// A field holding a value held as its bytes is read by the assignment that
/// takes it, which copies those bytes, so `var inner = outer.part` gives
/// `inner` storage of its own.
fn lower_custom_field_access(
    ctx: &mut LoweringContext,
    mut place: Place,
    idx: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    place.projection.push(PlaceElem::Field(idx));

    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(Operand::Copy(place))),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        Ok(Operand::Copy(place))
    }
}

/// How many leading components the read `read` of a value of `obj_ty`
/// takes, when it is a leading read of a vector
/// ([`crate::type_checker::vector_reads`]).
fn leading_read_width_of(ctx: &LoweringContext, obj_ty: &Type, read: &str) -> Option<usize> {
    let definitions = &ctx.type_checker.type_table.global_type_definitions;
    leading_vector_read(&obj_ty.kind, read, definitions).map(|read| read.components.len())
}

/// Lower `expr`, the leading read of the first `width` components of the
/// vector `obj` lowered to `obj_operand` holds, as those component reads
/// gathered into the shorter vector, into `dest` or a fresh temp of it:
/// `v.xyz` is `Vec3(v.x, v.y, v.z)`, the reads and the aggregate every
/// backend lowers already.
fn lower_leading_read(
    ctx: &mut LoweringContext,
    (obj_operand, obj, obj_watermark): (Operand, &Expression, usize),
    width: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ty = ctx
        .recorded_type(expr.id)
        .ok_or_else(|| LoweringError::type_not_found(expr.id, expr.span))?;
    let place = ensure_place(ctx, obj_operand, obj.span);
    let components = (0..width)
        .map(|index| {
            let mut component = place.clone();
            component.projection.push(PlaceElem::Field(index));
            Operand::Copy(component)
        })
        .collect();
    let result = super::binary_expr::gathered_vector(ctx, ty, components, expr.span, dest);
    release_field_access_base(ctx, place.local, obj_watermark, &result, expr);
    Ok(result)
}

/// Whether `type_name` is the enum marked `@optional`.
fn is_optional_enum(ctx: &LoweringContext, type_name: &str) -> bool {
    (ctx.type_checker.optional_enum()).is_some_and(|optional| optional.name == type_name)
}

/// Lower the payload-free variant of the optional (`Option.None`) as the
/// `None` it is: the optional's absent value in its own layout, at the type
/// the checker gave the expression.
fn lower_absent_optional(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let absent = Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: ctx.resolved_type(expr),
        literal: crate::ast::literal::Literal::None,
    }));
    let Some(d) = dest else {
        return Ok(absent);
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(absent)),
        span: expr.span,
    });
    Ok(Operand::Copy(d))
}

/// Lower a unit enum variant access (e.g., Status.Ok).
fn lower_enum_unit_variant(
    ctx: &mut LoweringContext,
    type_name: &str,
    variant_name: &str,
    discriminant: usize,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ty = ctx.resolved_type(expr);
    let discr_op = Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: Type::new(TypeKind::Int, expr.span),
        literal: crate::ast::literal::Literal::Integer(crate::ast::literal::IntegerLiteral::I32(
            discriminant as i32,
        )),
    }));

    let enum_type_rc: Rc<str> = Rc::from(type_name);
    let enum_variant_rc: Rc<str> = Rc::from(variant_name);

    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                d.clone(),
                Rvalue::Aggregate(
                    AggregateKind::Enum(enum_type_rc, enum_variant_rc),
                    vec![discr_op],
                ),
            ),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(ty, expr.span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(
                Place::new(temp),
                Rvalue::Aggregate(
                    AggregateKind::Enum(enum_type_rc, enum_variant_rc),
                    vec![discr_op],
                ),
            ),
            span: expr.span,
        });
        Ok(Operand::Copy(Place::new(temp)))
    }
}

/// Lower a zero-argument method accessed as a property (e.g., s.length).
fn lower_zero_arg_method_as_property(
    ctx: &mut LoweringContext,
    class_name: &str,
    method_name: &str,
    return_ty: &Type,
    obj_operand: Operand,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let owner = (class_name, method_name);
    crate::mir::lowering::kept_parameters::refuse_lending_to_a_keeper(ctx, owner, expr.span)?;
    let func_op = Operand::function(Symbol::method(class_name, &[], method_name, &[]), expr.span);

    let mut call_args = vec![obj_operand];
    if let Some(alloc_local) = ctx.allocator_local() {
        call_args.push(Operand::Copy(Place::new(alloc_local)));
    }

    let (destination, op) = if let Some(d) = dest {
        (d.clone(), Operand::Copy(d))
    } else {
        let temp = ctx.push_temp(return_ty.clone(), expr.span);
        let p = Place::new(temp);
        (p.clone(), Operand::Copy(p))
    };

    let target_bb = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: call_args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination,
            target: Some(target_bb),
        },
        expr.span,
    ));
    ctx.set_current_block(target_bb);
    Ok(op)
}

/// Lower `M.NAME`, a module binding or function read through the module's
/// alias, exactly as the bare `NAME` a plain import reads. Any other member —
/// a type — is left to the general member path.
fn try_module_alias_binding(
    ctx: &mut LoweringContext,
    obj: &Expression,
    prop: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let (ExpressionKind::Identifier(..), ExpressionKind::Identifier(prop_name, _)) =
        (&obj.node, &prop.node)
    else {
        return Ok(None);
    };
    if !ctx.type_checker.read_as_module_alias(obj) {
        return Ok(None);
    }
    if let Some(reference) =
        super::function_reference::try_lower_module_member_reference(ctx, expr, prop, dest.clone())?
    {
        return Ok(Some(reference));
    }
    let type_checker = ctx.type_checker;
    let Some(binding) = type_checker.module_binding(prop.id) else {
        return Ok(None);
    };
    super::identifier_expr::lower_module_binding(ctx, binding, prop_name, expr, dest).map(Some)
}

/// Handle GPU intrinsics accessed via kernel context (e.g., kernel.thread_idx.x).
fn emit_gpu_intrinsic_assign(
    ctx: &mut LoweringContext,
    rvalue: Rvalue,
    dest: Option<Place>,
    expr: &Expression,
) -> Operand {
    match &dest {
        Some(d) => {
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(d.clone(), rvalue),
                span: expr.span,
            });
            Operand::Copy(d.clone())
        }
        None => {
            let temp = ctx.push_temp(Type::new(TypeKind::Int, expr.span), expr.span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(temp), rvalue),
                span: expr.span,
            });
            Operand::Copy(Place::new(temp))
        }
    }
}

/// Try to match a GPU dimension name (x, y, z) to a Dimension enum.
fn try_parse_gpu_dimension(name: &str) -> Result<Dimension, LoweringError> {
    match name {
        "x" => Ok(Dimension::X),
        "y" => Ok(Dimension::Y),
        "z" => Ok(Dimension::Z),
        _ => Err(LoweringError::unsupported_expression(
            format!("Invalid GPU dimension: {}", name),
            crate::error::syntax::Span::default(),
        )),
    }
}

fn try_gpu_intrinsic(
    ctx: &mut LoweringContext,
    obj_operand: &Operand,
    prop: &Expression,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    if let Operand::Constant(c) = obj_operand {
        if let crate::ast::literal::Literal::Identifier(sym) = &c.literal {
            if sym == KERNEL_CONTEXT_IDENT || sym == GPU_CONTEXT_DEPRECATED_IDENT {
                if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
                    return Ok(Some(Operand::Constant(Box::new(Constant {
                        span: expr.span,
                        ty: Type::new(TypeKind::Void, expr.span),
                        literal: crate::ast::literal::Literal::Identifier(format!(
                            "{}.{}",
                            KERNEL_CONTEXT_IDENT, prop_name
                        )),
                    }))));
                }
            } else if let Some(field) = kernel_context_field(sym) {
                if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
                    // Handle warp intrinsics: kernel.warp.size, kernel.warp.lane_id
                    if field == "warp" {
                        let rvalue = match prop_name.as_str() {
                            "size" => Rvalue::GpuIntrinsic(GpuIntrinsic::WarpSize),
                            "lane_id" => Rvalue::GpuIntrinsic(GpuIntrinsic::LaneId),
                            _ => {
                                return Err(LoweringError::unsupported_expression(
                                    format!("Unknown warp intrinsic: kernel.warp.{}", prop_name),
                                    expr.span,
                                ));
                            }
                        };
                        return Ok(Some(emit_gpu_intrinsic_assign(ctx, rvalue, dest, expr)));
                    }

                    // Handle dimension intrinsics: kernel.thread_idx.x, etc.
                    let dim = try_parse_gpu_dimension(prop_name.as_str())?;

                    let rvalue = match field {
                        "thread_idx" => Rvalue::GpuIntrinsic(GpuIntrinsic::ThreadIdx(dim)),
                        "block_idx" => Rvalue::GpuIntrinsic(GpuIntrinsic::BlockIdx(dim)),
                        "block_dim" => Rvalue::GpuIntrinsic(GpuIntrinsic::BlockDim(dim)),
                        "grid_dim" => Rvalue::GpuIntrinsic(GpuIntrinsic::GridDim(dim)),
                        "global_idx" => Rvalue::GpuIntrinsic(GpuIntrinsic::GlobalIdx(dim)),
                        _ => {
                            return Err(LoweringError::unsupported_expression(
                                format!("Unknown GPU intrinsic: {}", sym),
                                expr.span,
                            ));
                        }
                    };

                    return Ok(Some(emit_gpu_intrinsic_assign(ctx, rvalue, dest, expr)));
                }
            } else if sym == FRAME_INPUT_IDENT {
                if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
                    return lower_frame_input_field(ctx, prop_name, expr, dest);
                }
            }
        }
    }
    Ok(None)
}

/// Lower a frame input field access (e.g., frame.time).
/// Reads the value from the corresponding frame input parameter (f0..f10).
fn lower_frame_input_field(
    ctx: &mut LoweringContext,
    field_name: &str,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    let field_idx = match FRAME_INPUT_FIELDS.iter().position(|f| f.name == field_name) {
        Some(idx) => idx,
        None => {
            return Err(LoweringError::unsupported_expression(
                format!("Unknown frame field: {}", field_name),
                expr.span,
            ));
        }
    };

    let param_key: std::rc::Rc<str> = frame_input_param_key(field_idx).into();
    let param_local = match ctx.resolve_name(param_key.as_ref()) {
        Some(NameBinding::Local(local)) => *local,
        // The key is reserved: no user binding, slot or local, takes it.
        Some(NameBinding::ElementSlot(_)) | None => return Ok(None),
    };

    let operand = Operand::Copy(Place::new(param_local));

    match &dest {
        Some(d) => {
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(operand)),
                span: expr.span,
            });
            Ok(Some(Operand::Copy(d.clone())))
        }
        None => Ok(Some(operand)),
    }
}

/// Release the object the field access `expr` read through, when that object
/// is a value this expression produced and nothing else names.
///
/// `make().tag` leaves the returned object in a temp no local binds, so nothing
/// else would ever release it. Once the field value has been materialized
/// somewhere of its own the object is dead and is dropped immediately. While the
/// result is still a projection of the object, or is a resource, which has no
/// holder but the object wherever it is read into (`let h = make().handle`),
/// the object has to outlive this expression, so the statement takes the
/// release, performing it where the statement ends, or on any exit out of
/// it, unless a binding the statement stores borrows from the object, which
/// then lives as long as the binding's scope
/// ([`LoweringContext::register_statement_temp`]).
///
/// A base older than `watermark` is a name the caller keeps, a borrowed temp
/// holds a value another local owns, and a base a scope already owns is already
/// released once; all three are left alone.
fn release_field_access_base(
    ctx: &mut LoweringContext,
    base: crate::mir::Local,
    watermark: usize,
    result: &Operand,
    expr: &Expression,
) {
    if !ctx.is_released_by_expression(base, watermark) {
        return;
    }
    let is_projection = result.place().is_some_and(|place| place.local == base);
    if is_projection || ctx.reads_a_resource(expr) {
        ctx.register_statement_temp(base);
    } else {
        ctx.emit_temp_drop(base, watermark, expr.span);
    }
}

// Note: Class methods accessed as values require closure binding over receivers
// to avoid signature mismatch declarations during code generation.
/// The local a field read through `super` reads from: the method's own
/// `self`.
///
/// `super` names the instance the method runs on, seen as its base class. A
/// class's layout begins with its base's fields in the base's order, so the
/// field the base's definition indexes sits at that index of `self` too. The
/// `super` value itself lowers to a marker only method dispatch reads; a field
/// projected off it would read nothing.
fn super_receiver(ctx: &LoweringContext, obj: &Expression) -> Option<crate::mir::Local> {
    if !matches!(obj.node, ExpressionKind::Super) {
        return None;
    }
    ctx.receiver_local()
}

/// The enum and discriminant of `obj.prop` when it names a variant without a
/// payload. The enum is named bare (`GE.Nothing`) or with its arguments
/// (`GE<int>.Nothing`); either way the checker recorded which type it names,
/// and the type expression is never lowered as a value.
fn enum_unit_variant(
    ctx: &LoweringContext,
    obj: &Expression,
    prop: &Expression,
) -> Option<(String, usize)> {
    let type_name = ctx.type_checker.type_identity_named_by(obj)?;
    let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(type_name)
    else {
        return None;
    };
    let ExpressionKind::Identifier(variant_name, _) = &prop.node else {
        return None;
    };
    let (discriminant, (_, associated_types)) = enum_def
        .variants
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name.as_str() == variant_name)?;
    associated_types
        .is_empty()
        .then(|| (type_name.to_string(), discriminant))
}

pub(crate) fn lower_member_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Member(obj, prop) = &expr.node else {
        unreachable!()
    };

    if let Some(result) = try_module_alias_binding(ctx, obj, prop, expr, dest.clone())? {
        return Ok(result);
    }

    // A field of a gpu-resident struct binding is a binding of its own.
    if let Some(local) = crate::mir::lowering::field_groups::field_binding_local(ctx, expr) {
        return super::identifier_expr::lower_local_identifier(ctx, local, expr, dest);
    }

    // Handle frame.* field access before lowering obj
    if let ExpressionKind::Identifier(name, _) = &obj.node {
        if name == FRAME_INPUT_IDENT {
            if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
                if let Some(operand) = lower_frame_input_field(ctx, prop_name, expr, dest.clone())?
                {
                    return Ok(operand);
                }
            }
        }
    }

    if let Some((type_name, discriminant)) = enum_unit_variant(ctx, obj, prop) {
        let ExpressionKind::Identifier(variant_name, _) = &prop.node else {
            unreachable!("enum_unit_variant matched a variant by its identifier")
        };
        if is_optional_enum(ctx, &type_name) {
            return lower_absent_optional(ctx, expr, dest);
        }
        return lower_enum_unit_variant(ctx, &type_name, variant_name, discriminant, expr, dest);
    }

    let obj_watermark = ctx.body.local_decls.len();
    let obj_operand = match super_receiver(ctx, obj) {
        Some(receiver) => Operand::Copy(Place::new(receiver)),
        None => crate::mir::lowering::lower_expression(ctx, obj, None)?,
    };

    if let Some(result) = try_gpu_intrinsic(ctx, &obj_operand, prop, expr, dest.clone())? {
        return Ok(result);
    }

    // Read through the instantiation substitution: inside a body compiled for
    // `walk<Dog>`, a receiver the checker recorded as the bounded parameter `T`
    // is a `Dog`, and only the concrete class names the field's slot.
    let obj_ty = ctx
        .recorded_type(obj.id)
        .ok_or_else(|| LoweringError::type_not_found(obj.id, expr.span))?;

    // Handle Tuple Member Access
    if let TypeKind::Tuple(_) = &obj_ty.kind {
        if let ExpressionKind::Literal(crate::ast::literal::Literal::Integer(val)) = &prop.node {
            let idx = extract_integer_index(val);
            return lower_tuple_element(ctx, obj_operand, obj, obj_watermark, idx, expr, dest);
        }
    }

    if let TypeKind::Custom(struct_name, _) = &obj_ty.kind {
        if let Some(crate::type_checker::context::TypeDefinition::Struct(def)) = ctx
            .type_checker
            .type_table
            .global_type_definitions
            .get(struct_name)
        {
            if let ExpressionKind::Identifier(field_name, _) = &prop.node {
                if let Some(idx) = def.fields.iter().position(|(f, _, _)| f == field_name) {
                    let place = ensure_place(ctx, obj_operand, obj.span);
                    let base = place.local;
                    let result = lower_custom_field_access(ctx, place, idx, expr, dest)?;
                    release_field_access_base(ctx, base, obj_watermark, &result, expr);
                    return Ok(result);
                } else if let Some(width) = leading_read_width_of(ctx, &obj_ty, field_name) {
                    let read = (obj_operand, &**obj, obj_watermark);
                    return lower_leading_read(ctx, read, width, expr, dest);
                } else {
                    return Err(LoweringError::unsupported_lhs(
                        format!(
                            "Field '{}' not found in struct '{}'",
                            field_name, struct_name
                        ),
                        obj.span,
                    ));
                }
            }
        }

        if let Some(crate::type_checker::context::TypeDefinition::Class(def)) = ctx
            .type_checker
            .type_table
            .global_type_definitions
            .get(struct_name)
        {
            if let ExpressionKind::Identifier(field_name, _) = &prop.node {
                let all_fields = crate::type_checker::context::collect_class_fields_all(
                    def,
                    ctx.type_checker.type_definitions(),
                );
                if let Some(idx) = all_fields
                    .iter()
                    .position(|(n, _)| *n == field_name.as_str())
                {
                    let place = ensure_place(ctx, obj_operand, obj.span);
                    let base = place.local;
                    let result = lower_custom_field_access(ctx, place, idx, expr, dest)?;
                    release_field_access_base(ctx, base, obj_watermark, &result, expr);
                    return Ok(result);
                }
            }
        }
    }

    // Handle Option member access — delegate to the inner type.
    // For example, Option<String>.length should still work via unwrap semantics.
    // Note: most Option method calls (unwrap, is_some, is_none) are handled in
    // lower_call in control_flow.rs. This handles property-style access.
    if let TypeKind::Option(_) = &obj_ty.kind {
        // Option member access as property is not supported directly.
        // Method calls like .unwrap(), .is_some(), .is_none() go through lower_call.
        // If we get here, it means a non-call member access on Option which the
        // type checker should have rejected. Return a clear error.
        if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
            return Err(LoweringError::unsupported_expression(
                format!(
                    "Cannot access property '{}' on optional type '{}'. Use .unwrap() first",
                    prop_name,
                    crate::ast::formatter::types::type_text(&obj_ty.kind)
                ),
                expr.span,
            ));
        }
    }

    let class_name = match &obj_ty.kind {
        TypeKind::String => Some(crate::ast::types::STRING_TYPE_NAME.to_string()),
        TypeKind::Custom(name, _) => Some(name.clone()),
        k => k.as_builtin_collection().map(|b| b.name().to_string()),
    };

    if let Some(class_name) = class_name {
        if let ExpressionKind::Identifier(prop_name, _) = &prop.node {
            if let Some(crate::type_checker::context::TypeDefinition::Class(class_def)) = ctx
                .type_checker
                .type_table
                .global_type_definitions
                .get(&class_name)
            {
                if let Some(method_info) = class_def.methods.get(prop_name.as_str()) {
                    if method_info.params.is_empty() {
                        return lower_zero_arg_method_as_property(
                            ctx,
                            &class_name,
                            prop_name,
                            &method_info.return_type,
                            obj_operand,
                            expr,
                            dest,
                        );
                    }
                }
            }
        }
    }

    Err(LoweringError::unsupported_expression(
        format!(
            "Unsupported member access on type: {}",
            crate::ast::formatter::types::type_text(&obj_ty.kind)
        ),
        expr.span,
    ))
}
