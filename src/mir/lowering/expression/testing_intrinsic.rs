// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! MIR-level lowering for the assertion intrinsics.
//!
//! The intrinsics `assert`, `assert_eq`, `assert_ne`, and `assert_panics` are
//! declared `intrinsic`, without bodies (the standard library declares them in
//! `src/stdlib/system/testing.mi`). At call sites we
//! synthesize the failure-path MIR directly here so the runtime diagnostic
//! message can include the source file and line of the failing call without
//! requiring every assertion to thread a location parameter explicitly.
//!
//! The lowering is intentionally narrow: it dispatches on the resolved monomorphised
//! type of the receiver and emits a call to the matching runtime helper
//! (`miri_rt_assert_fail`, `miri_rt_assert_eq_fail`, `miri_rt_assert_ne_fail`,
//! `miri_rt_assert_panics`).

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
pub(crate) use crate::ast::testing_intrinsic::TestingIntrinsic;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::compiler_intrinsics::{self as intrinsics, Intrinsic};
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::expression::aggregate_to_string::emit_string_literal;
use crate::mir::lowering::expression::emit_to_string_with;
use crate::mir::lowering::expression::field_append::append_in_place;
use crate::mir::lowering::sequencing::lower_operand;
use crate::mir::place::Local;
use crate::mir::{
    BasicBlock, BinOp, Constant, Discriminant, Operand, Place, Rvalue,
    StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::runtime_fns::rt;
use crate::type_checker::CalleeKind;

/// The assertion a call to `callee` lowers to: the name must resolve, where
/// it is written, to a declaration made `intrinsic` and carry an assertion's
/// name. The declaration, not the module that holds it, decides — a function
/// named `assert_eq` stays a call wherever it is the one the name reaches.
/// Checked before `lower_call_expr` mangles a generic callee's name.
pub(crate) fn testing_intrinsic_callee(
    ctx: &LoweringContext<'_>,
    callee: &Expression,
) -> Option<TestingIntrinsic> {
    let ExpressionKind::Identifier(name, _) = &callee.node else {
        return None;
    };
    (ctx.callee_kind(callee) == CalleeKind::Intrinsic)
        .then(|| {
            TestingIntrinsic::from_name(ctx.type_checker.intrinsic_name(callee.id).unwrap_or(name))
        })
        .flatten()
}

/// Lower a call to an assertion intrinsic. Returns the void-typed call result
/// in a fresh temp so the caller can treat it like any other expression.
pub(crate) fn lower_testing_intrinsic(
    ctx: &mut LoweringContext,
    expr: &Expression,
    intrinsic: TestingIntrinsic,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let span = expr.span;

    match intrinsic {
        TestingIntrinsic::Assert => lower_assert(ctx, span, args, dest),
        TestingIntrinsic::AssertEq => lower_assert_eq(ctx, expr, span, args, dest, AssertCmp::Eq),
        TestingIntrinsic::AssertNe => lower_assert_eq(ctx, expr, span, args, dest, AssertCmp::Ne),
        TestingIntrinsic::AssertPanics => lower_assert_panics(ctx, span, args, dest),
    }
}

#[derive(Copy, Clone)]
enum AssertCmp {
    Eq,
    Ne,
}

/// Lowers `assert(condition bool, message String = "")`.
fn lower_assert(
    ctx: &mut LoweringContext,
    span: Span,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if args.is_empty() {
        return Err(LoweringError::unsupported_expression(
            "assert requires a boolean condition argument".to_string(),
            span,
        ));
    }
    let watermark = ctx.body.local_decls.len();
    let cond_op = lower_operand(ctx, &args[0])?;
    let msg_op = lower_optional_string_arg(ctx, args.get(1), span)?;

    let path_op = build_path_operand(ctx, span);
    let line_op = build_line_operand(ctx, span);
    let column_op = build_column_operand(ctx, span);
    let expr_text_op = build_expression_text_operand(ctx, span, &args[0]);

    let fail_bb = ctx.new_basic_block();
    let after_bb = ctx.new_basic_block();

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: cond_op,
            targets: vec![(Discriminant::bool_true(), after_bb)],
            otherwise: fail_bb,
        },
        span,
    ));

    ctx.set_current_block(fail_bb);
    emit_call_no_return(
        ctx,
        span,
        &intrinsics::ASSERT_FAIL,
        vec![
            expr_text_op.clone(),
            msg_op.clone(),
            path_op.clone(),
            line_op.clone(),
            column_op.clone(),
        ],
        after_bb,
    );

    ctx.set_current_block(after_bb);
    drop_managed_operands(ctx, span, &[&expr_text_op, &msg_op, &path_op], watermark);
    Ok(materialize_void(ctx, span, dest))
}

/// Build operands and metadata for assert_eq/assert_ne failure path.
struct AssertEqPreamble {
    watermark: usize,
    actual_op: Operand,
    expected_op: Operand,
    value_kind: TypeKind,
    user_msg: Operand,
    path_op: Operand,
    line_op: Operand,
    column_op: Operand,
    cmp_op: Operand,
}

fn build_assert_eq_preamble(
    ctx: &mut LoweringContext,
    expr: &Expression,
    span: Span,
    args: &[Expression],
) -> Result<AssertEqPreamble, LoweringError> {
    if args.len() < 2 {
        return Err(LoweringError::unsupported_expression(
            "assert_eq / assert_ne require two value arguments".to_string(),
            span,
        ));
    }

    let actual_arg = &args[0];
    let expected_arg = &args[1];
    let ast_kind = resolve_value_kind(ctx, expr, actual_arg, expected_arg, span)?;

    let watermark = ctx.body.local_decls.len();
    let actual_op = lower_compared_value(ctx, actual_arg, &ast_kind, span)?;
    let expected_op = lower_compared_value(ctx, expected_arg, &ast_kind, span)?;

    // Prefer the AST-resolved kind unless it is unusable (e.g. a generic `T`
    // that the type-checker never folded down to a primitive — happens when
    // the value flows from an unmonomorphised function return). In that case
    // pull the concrete kind from the lowered operands, where the local's
    // declared type already carries the substituted value type.
    let value_kind = if kind_is_primitive(&ast_kind) {
        ast_kind
    } else {
        pick_concrete_kind(ctx, &actual_op, &expected_op, ast_kind)
    };
    let user_msg = lower_optional_string_arg(ctx, args.get(2), span)?;

    let path_op = build_path_operand(ctx, span);
    let line_op = build_line_operand(ctx, span);
    let column_op = build_column_operand(ctx, span);

    let eq_local = emit_equality(
        ctx,
        span,
        &value_kind,
        actual_op.clone(),
        expected_op.clone(),
    )?;
    let cmp_op = Operand::Copy(Place::new(eq_local));

    Ok(AssertEqPreamble {
        watermark,
        actual_op,
        expected_op,
        value_kind,
        user_msg,
        path_op,
        line_op,
        column_op,
        cmp_op,
    })
}

/// Lower one compared value at the type `T` the assertion is instantiated
/// at, which may be wider than the value's own: `assert_eq(o, 6)` with `o` an
/// `int?` compares two optionals, so the plain `6` is wrapped as a parameter
/// of type `int?` would wrap it. A `T` still spelling a parameter names no
/// type to bring the value to, and the value is compared as it is.
fn lower_compared_value(
    ctx: &mut LoweringContext,
    arg: &Expression,
    compared_at: &TypeKind,
    span: Span,
) -> Result<Operand, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let op = lower_operand(ctx, arg)?;
    let names_no_type = matches!(compared_at, TypeKind::Generic(..) | TypeKind::Error)
        || matches!(compared_at, TypeKind::Custom(name, _)
            if !ctx.type_checker.type_definitions().contains_key(name));
    if names_no_type {
        return Ok(op);
    }
    let target = Type::new(compared_at.clone(), span);
    Ok(crate::mir::lowering::dispatch::coerce_arg_to_declared(
        ctx, op, arg, &target, watermark,
    ))
}

struct AssertEqFailArgs {
    cmp: AssertCmp,
    value_kind: TypeKind,
    actual_op: Operand,
    expected_op: Operand,
    user_msg: Operand,
    path_op: Operand,
    line_op: Operand,
    column_op: Operand,
    after_bb: BasicBlock,
}

fn emit_assert_eq_fail_block(
    ctx: &mut LoweringContext,
    span: Span,
    args: AssertEqFailArgs,
) -> Result<(), LoweringError> {
    let AssertEqFailArgs {
        cmp,
        value_kind,
        actual_op,
        expected_op,
        user_msg,
        path_op,
        line_op,
        column_op,
        after_bb,
    } = args;
    let expected_str_local =
        emit_value_to_quoted_string(ctx, &value_kind, expected_op.clone(), span)?;
    let actual_str_local = emit_value_to_quoted_string(ctx, &value_kind, actual_op.clone(), span)?;

    let expected_op_s = Operand::Copy(Place::new(expected_str_local));
    let actual_op_s = Operand::Copy(Place::new(actual_str_local));

    let (fail_fn, fail_args) = match cmp {
        AssertCmp::Eq => (
            &intrinsics::ASSERT_EQ_FAIL,
            vec![
                expected_op_s,
                actual_op_s,
                emit_difference(ctx, (&expected_op, &actual_op), &value_kind, span)?,
                user_msg,
                path_op,
                line_op,
                column_op,
            ],
        ),
        AssertCmp::Ne => (
            &intrinsics::ASSERT_NE_FAIL,
            vec![actual_op_s, user_msg, path_op, line_op, column_op],
        ),
    };
    emit_call_no_return(ctx, span, fail_fn, fail_args, after_bb);
    Ok(())
}

/// Where the two compared values first differ, as the failure reports it:
/// for two lists or two arrays, the first index at which they differ;
/// for every other type, an empty string.
fn emit_difference(
    ctx: &mut LoweringContext,
    (expected, actual): (&Operand, &Operand),
    kind: &TypeKind,
    span: Span,
) -> Result<Operand, LoweringError> {
    let note = crate::mir::lowering::expression::sequence_difference::emit_sequence_difference(
        ctx,
        (expected, actual),
        kind,
        span,
        emit_value_to_quoted_string,
    );
    match note {
        Some(note) => Ok(Operand::Copy(Place::new(note?))),
        None => Ok(string_literal_operand(ctx, span, String::new())),
    }
}

/// Lowers `assert_eq<T>(actual T, expected T, message String = "")` and
/// `assert_ne<T>(a T, b T, message String = "")`, which differ only in `cmp`.
fn lower_assert_eq(
    ctx: &mut LoweringContext,
    expr: &Expression,
    span: Span,
    args: &[Expression],
    dest: Option<Place>,
    cmp: AssertCmp,
) -> Result<Operand, LoweringError> {
    let preamble = build_assert_eq_preamble(ctx, expr, span, args)?;
    let AssertEqPreamble {
        watermark,
        actual_op,
        expected_op,
        value_kind,
        user_msg,
        path_op,
        line_op,
        column_op,
        cmp_op,
    } = preamble;

    let fail_bb = ctx.new_basic_block();
    let after_bb = ctx.new_basic_block();

    let (eq_target, ne_target) = match cmp {
        AssertCmp::Eq => (after_bb, fail_bb),
        AssertCmp::Ne => (fail_bb, after_bb),
    };

    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: cmp_op,
            targets: vec![(Discriminant::bool_true(), eq_target)],
            otherwise: ne_target,
        },
        span,
    ));

    ctx.set_current_block(fail_bb);
    emit_assert_eq_fail_block(
        ctx,
        span,
        AssertEqFailArgs {
            cmp,
            value_kind,
            actual_op: actual_op.clone(),
            expected_op: expected_op.clone(),
            user_msg: user_msg.clone(),
            path_op: path_op.clone(),
            line_op: line_op.clone(),
            column_op: column_op.clone(),
            after_bb,
        },
    )?;

    ctx.set_current_block(after_bb);
    drop_managed_operands(
        ctx,
        span,
        &[&actual_op, &expected_op, &user_msg, &path_op],
        watermark,
    );
    Ok(materialize_void(ctx, span, dest))
}

/// Lowers `assert_panics(f fn(), expected String = "")`.
fn lower_assert_panics(
    ctx: &mut LoweringContext,
    span: Span,
    args: &[Expression],
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    if args.is_empty() {
        return Err(LoweringError::unsupported_expression(
            "assert_panics requires a zero-arg closure argument".to_string(),
            span,
        ));
    }
    let watermark = ctx.body.local_decls.len();
    let closure_op = lower_operand(ctx, &args[0])?;
    let expected_op = lower_optional_string_arg(ctx, args.get(1), span)?;

    let path_op = build_path_operand(ctx, span);
    let line_op = build_line_operand(ctx, span);
    let column_op = build_column_operand(ctx, span);

    let next_bb = ctx.new_basic_block();
    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let func_op = Operand::runtime(intrinsics::ASSERT_PANICS.callee(), span);

    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args: vec![
                closure_op.clone(),
                expected_op.clone(),
                path_op.clone(),
                line_op.clone(),
                column_op.clone(),
            ],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(void_temp),
            target: Some(next_bb),
        },
        span,
    ));

    ctx.set_current_block(next_bb);
    drop_managed_operands(ctx, span, &[&closure_op, &expected_op, &path_op], watermark);
    Ok(materialize_void(ctx, span, dest))
}

/// Emit `StorageDead` for every managed temp local that backs one of these
/// operands and was created after `watermark`. Mirrors the cleanup pass that
/// `lower_direct_call` runs after a normal function call so the runtime
/// helpers receive balanced IncRef/DecRef pairs.
fn drop_managed_operands(
    ctx: &mut LoweringContext,
    span: Span,
    operands: &[&Operand],
    watermark: usize,
) {
    for op in operands {
        if let Operand::Copy(place) | Operand::Move(place) = op {
            ctx.emit_temp_drop(place.local, watermark, span);
        }
    }
}

/// Build an `Operand` carrying the source file path as a string.
/// Returns empty string if no path is available.
fn build_path_operand(ctx: &mut LoweringContext, span: Span) -> Operand {
    let path = ctx.source_path.unwrap_or("").to_string();
    string_literal_operand(ctx, span, path)
}

/// Build an `Operand` carrying the line number as an i64.
fn build_line_operand(ctx: &mut LoweringContext, span: Span) -> Operand {
    use crate::ast::literal::IntegerLiteral;
    let line = ctx.line_of(span.start) as i64;
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::I64, span),
        literal: Literal::Integer(IntegerLiteral::I64(line)),
    }))
}

/// Build an `Operand` carrying the column number as an i64.
fn build_column_operand(ctx: &mut LoweringContext, span: Span) -> Operand {
    use crate::ast::literal::IntegerLiteral;
    let column = ctx.column_of(span.start) as i64;
    Operand::Constant(Box::new(Constant {
        span,
        ty: Type::new(TypeKind::I64, span),
        literal: Literal::Integer(IntegerLiteral::I64(column)),
    }))
}

/// Build an `Operand` carrying the expression text for the argument expression.
/// Uses the span of the argument to extract text from the source.
/// Returns empty string if source is unavailable or the span is unusable.
fn build_expression_text_operand(
    ctx: &mut LoweringContext,
    span: Span,
    arg_expr: &Expression,
) -> Operand {
    let expr_text = extract_expression_text(ctx, arg_expr);
    string_literal_operand(ctx, span, expr_text)
}

/// Extract the source text of an expression from its span.
/// Returns empty string if source is unavailable or the span is out of bounds.
fn extract_expression_text(ctx: &LoweringContext, expr: &Expression) -> String {
    let Some(src) = ctx.source else {
        return String::new();
    };
    let span = expr.span;

    // Bounds check both ends of the span
    if span.start > src.len() || span.end > src.len() || span.start > span.end {
        return String::new();
    }

    // Extract the text slice
    src[span.start..span.end].to_string()
}

/// Lower an optional `String` argument, falling back to an empty literal when
/// the caller omitted it (default-argument case).
fn lower_optional_string_arg(
    ctx: &mut LoweringContext,
    arg: Option<&Expression>,
    span: Span,
) -> Result<Operand, LoweringError> {
    match arg {
        Some(expr) => lower_operand(ctx, expr),
        None => Ok(string_literal_operand(ctx, span, String::new())),
    }
}

/// Emit a runtime call that ends a basic block with a `Call` terminator. The
/// call has a void return type; the destination temp is created here. The
/// successor block is `after_bb` — the assertion-failure helpers themselves
/// abort the process, but the CFG must still be well-formed.
fn emit_call_no_return(
    ctx: &mut LoweringContext,
    span: Span,
    runtime_fn: &Intrinsic,
    args: Vec<Operand>,
    after_bb: crate::mir::BasicBlock,
) {
    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    let func_op = Operand::runtime(runtime_fn.callee(), span);
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func: func_op,
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(void_temp),
            target: Some(after_bb),
        },
        span,
    ));
}

/// Create a `Constant` operand carrying a String literal value.
fn string_literal_operand(ctx: &mut LoweringContext, span: Span, value: String) -> Operand {
    let ty = Type::new(TypeKind::String, span);
    let temp = ctx.push_temp(ty.clone(), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(temp),
            Rvalue::Use(Operand::Constant(Box::new(Constant {
                span,
                ty,
                literal: Literal::String(value),
            }))),
        ),
        span,
    });
    Operand::Copy(Place::new(temp))
}

/// Materialise a `void`-typed return value for the assert intrinsics. The
/// callers ignore the result, but call_expr lowering expects every expression
/// path to return an `Operand`.
fn materialize_void(ctx: &mut LoweringContext, span: Span, dest: Option<Place>) -> Operand {
    if let Some(d) = dest {
        return Operand::Copy(d);
    }
    let void_temp = ctx.push_temp(Type::new(TypeKind::Void, span), span);
    Operand::Copy(Place::new(void_temp))
}

/// Returns true if `kind` is one of the primitive scalar kinds that the
/// runtime assertion helpers know how to display. The set mirrors the
/// branches handled in `emit_equality` / `emit_to_string`.
fn kind_is_primitive(kind: &TypeKind) -> bool {
    matches!(
        kind,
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
            | TypeKind::F32
            | TypeKind::F64
            | TypeKind::String
    )
}

/// Pick the most specific `TypeKind` to drive the equality + display path of
/// `assert_eq`/`assert_ne`. Operand-derived kinds win over the AST-side
/// resolution: the type checker can fail to propagate a function's return
/// type back onto the binding (`let r = call_returning_float()`), but the
/// operand's underlying local was already typed during lowering. Constants
/// carry their declared `ty` directly. Falls back to `fallback` only when
/// neither operand offers a usable kind.
fn pick_concrete_kind(
    ctx: &LoweringContext<'_>,
    actual_op: &Operand,
    expected_op: &Operand,
    fallback: TypeKind,
) -> TypeKind {
    fn kind_of(ctx: &LoweringContext<'_>, op: &Operand) -> Option<TypeKind> {
        match op {
            Operand::Copy(place) | Operand::Move(place) => {
                // A projected place (`t.0`, `s.field`, `xs[i]`) has a value
                // type distinct from the base local — `local_decls` doesn't
                // record that, so leave this operand out of the vote and let
                // the AST-side fallback win.
                if !place.projection.is_empty() {
                    return None;
                }
                let local_kind = &ctx.body.local_decls[place.local.0].ty.kind;
                if matches!(local_kind, TypeKind::Error) {
                    None
                } else {
                    Some(local_kind.clone())
                }
            }
            Operand::Constant(c) if !matches!(c.ty.kind, TypeKind::Error) => {
                Some(c.ty.kind.clone())
            }
            Operand::Constant(_) | Operand::Function(_) => None,
        }
    }

    if let Some(kind) = kind_of(ctx, actual_op) {
        return kind;
    }
    if let Some(kind) = kind_of(ctx, expected_op) {
        return kind;
    }
    fallback
}

/// Resolve the monomorphised T for `assert_eq<T>` / `assert_ne<T>`. Reads the
/// type-checker's generic mapping on the call expression, then falls back to
/// the argument's resolved type if the mapping is missing.
fn resolve_value_kind(
    ctx: &LoweringContext<'_>,
    call_expr: &Expression,
    actual_arg: &Expression,
    expected_arg: &Expression,
    span: Span,
) -> Result<TypeKind, LoweringError> {
    if let Some(args) = ctx.instantiated_call_mapping(call_expr.id) {
        if let Some((_, ty)) = args.iter().find(|(name, _)| name == "T") {
            return Ok(ty.kind.clone());
        }
    }

    if let Some(ty) = ctx.type_checker.get_type(actual_arg.id) {
        return Ok(ty.kind.clone());
    }

    if let Some(ty) = ctx.type_checker.get_type(expected_arg.id) {
        return Ok(ty.kind.clone());
    }

    Err(LoweringError::unsupported_expression(
        "assert_eq/assert_ne: cannot resolve the type of compared values".to_string(),
        span,
    ))
}

/// Emit an equality test producing a `bool` local. `String` comparison goes
/// through the runtime `miri_rt_string_equals` helper; everything else uses
/// the direct `Rvalue::BinaryOp(BinOp::Eq, ...)` path that the codegen
/// already implements for primitive types.
fn emit_equality(
    ctx: &mut LoweringContext,
    span: Span,
    kind: &TypeKind,
    a: Operand,
    b: Operand,
) -> Result<Local, LoweringError> {
    match kind {
        TypeKind::String => emit_string_equality(ctx, span, a, b),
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
        | TypeKind::F32
        | TypeKind::F64 => Ok(emit_primitive_equality(ctx, span, a, b)),
        other => {
            reject_class_without_equality(ctx, other, span)?;
            crate::mir::lowering::expression::structural_equality::emit_structural_equality(
                ctx, span, other, a, b, true,
            )
        }
    }
}

/// Refuse a class that defines no `equals`.
///
/// `==` answers "the same object" for such a class, and an assertion that
/// silently compared addresses would report two equal values as different — or
/// pass for the wrong reason. The class's own equality has to be defined
/// before a test can assert on it.
///
/// TODO: this refusal is raised from lowering, so it reaches the user as an
/// internal error (MER_CG_008) asking for a bug report, and its wording speaks
/// of object identity, which a class instance, being a value, does not have.
/// It belongs in the type checker as a refusal with a repair, or the
/// assertion should compare such a class as `==` on it does.
fn reject_class_without_equality(
    ctx: &LoweringContext<'_>,
    kind: &TypeKind,
    span: Span,
) -> Result<(), LoweringError> {
    let TypeKind::Custom(name, _) = kind else {
        return Ok(());
    };
    let is_class = matches!(
        ctx.type_checker.type_definitions().get(name),
        Some(crate::type_checker::context::TypeDefinition::Class(_))
    );
    if is_class
        && !crate::mir::lowering::expression::structural_equality::type_supplies_equality(ctx, name)
    {
        return Err(LoweringError::unsupported_expression(
            format!(
                "assert_eq/assert_ne cannot compare values of class '{}': it defines no `equals` method, so `==` compares object identity rather than contents. Implement `equals` (see the `Equatable` trait) to make the comparison meaningful.",
                name
            ),
            span,
        ));
    }
    Ok(())
}

/// Emit `miri_rt_string_equals(a, b)` and return the boolean result local.
fn emit_string_equality(
    ctx: &mut LoweringContext,
    span: Span,
    a: Operand,
    b: Operand,
) -> Result<Local, LoweringError> {
    let func = ctx.declared_runtime_operand(rt::STRING_EQUALS, span)?;
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let next = ctx.new_basic_block();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::Call {
            func,
            args: vec![a, b],
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: crate::mir::CallFlags::default(),
            destination: Place::new(result),
            target: Some(next),
        },
        span,
    ));
    ctx.set_current_block(next);
    Ok(result)
}

/// Emit `a == b` as a `BinaryOp::Eq` and return the boolean result local.
fn emit_primitive_equality(ctx: &mut LoweringContext, span: Span, a: Operand, b: Operand) -> Local {
    let result = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(result),
            Rvalue::BinaryOp(BinOp::Eq, Box::new(a), Box::new(b)),
        ),
        span,
    });
    result
}

/// Render a compared value for the failure message.
///
/// A list or an array is rendered element by element (the middle of a long
/// one elided), a map or a set through its iterator, and a class, a struct or
/// a tuple part by part, forms reachable only from here; every other type
/// takes the form string interpolation gives it. Every part of a value built
/// from others — an element, a field, a payload — is rendered as a compared
/// value is, so a string inside one is quoted and a tuple or a struct inside
/// one is shown part by part.
///
/// A value is rendered by expanding its type in place, so a type met again
/// inside its own rendering — an enum holding itself, a class holding a list
/// of itself — is shown as `…` there, as is any part nested deeper than
/// [`MAX_RENDERED_DEPTH`]: the expansion would otherwise have no end.
fn emit_assertion_value_string(
    ctx: &mut LoweringContext,
    operand: Operand,
    kind: &TypeKind,
    span: Span,
) -> Result<Local, LoweringError> {
    if ctx.rendered_types.contains(kind) || ctx.rendered_types.len() >= MAX_RENDERED_DEPTH {
        return Ok(emit_string_literal(ctx, ELIDED_PART, span));
    }
    ctx.rendered_types.push(kind.clone());
    let rendered = emit_rendered_value(ctx, operand, kind, span);
    ctx.rendered_types.pop();
    rendered
}

/// How a part the rendering stops at reads in a failure message.
const ELIDED_PART: &str = "…";

/// How many types deep a failure message renders a value before it shows
/// the rest as [`ELIDED_PART`].
const MAX_RENDERED_DEPTH: usize = 16;

/// Render `operand`, a value of `kind` whose type is not already being
/// rendered around it.
fn emit_rendered_value(
    ctx: &mut LoweringContext,
    operand: Operand,
    kind: &TypeKind,
    span: Span,
) -> Result<Local, LoweringError> {
    // Rendering a value written inline — `assert_eq(Some(1), None)` — needs it
    // in a place to project from, which materialises a temp nothing else owns.
    // It is released once rendering has read it, and before the failure call,
    // which never sees it: only the rendered string is passed on.
    let watermark = ctx.body.local_decls.len();
    let operand = match operand {
        constant @ Operand::Constant(_) => {
            let place = crate::mir::lowering::helpers::ensure_place(ctx, constant, span);
            Operand::Copy(place)
        }
        place_operand => place_operand,
    };
    let rendered = emit_assertion_value_string_inner(ctx, operand.clone(), kind, span)?;
    if let Operand::Copy(place) | Operand::Move(place) = &operand {
        ctx.emit_temp_drop(place.local, watermark, span);
    }
    Ok(rendered)
}

/// Pick the rendering for the value's type.
fn emit_assertion_value_string_inner(
    ctx: &mut LoweringContext,
    operand: Operand,
    kind: &TypeKind,
    span: Span,
) -> Result<Local, LoweringError> {
    if let Some(rendered) =
        crate::mir::lowering::expression::sequence_to_string::emit_sequence_debug_string(
            ctx,
            &operand,
            kind,
            span,
            emit_value_to_quoted_string,
        )
    {
        return rendered;
    }
    if let Some(rendered) =
        crate::mir::lowering::expression::walked_to_string::emit_walked_debug_string(
            ctx,
            &operand,
            kind,
            span,
            emit_value_to_quoted_string,
        )
    {
        return rendered;
    }
    if let Some(rendered) =
        crate::mir::lowering::expression::aggregate_to_string::emit_aggregate_debug_string(
            ctx,
            operand.clone(),
            kind,
            &span,
            emit_value_to_quoted_string,
        )
    {
        return rendered;
    }
    emit_to_string_with(ctx, operand, kind, &span, emit_value_to_quoted_string)
}

/// Convert a value to its display string, with string values wrapped in
/// surrounding `"..."` quotes so the failure message disambiguates them from
/// numeric values.
///
/// Every intermediate string is released once appended, so the rendering
/// holds no reference but the one it returns when it runs once per element.
fn emit_value_to_quoted_string(
    ctx: &mut LoweringContext,
    kind: &TypeKind,
    operand: Operand,
    span: Span,
) -> Result<Local, LoweringError> {
    let watermark = ctx.body.local_decls.len();
    let value_local = emit_assertion_value_string(ctx, operand, kind, span)?;

    if !matches!(kind, TypeKind::String) {
        return Ok(value_local);
    }

    let quoted = emit_string_literal(ctx, "\"", span);
    for piece in [value_local, emit_string_literal(ctx, "\"", span)] {
        append_in_place(ctx, quoted, piece, span);
        ctx.emit_temp_drop(piece, watermark, span);
    }
    Ok(quoted)
}
