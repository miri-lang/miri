// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::{LoweringError, LoweringErrorKind};
use crate::mir::symbol::Symbol;
use crate::mir::{Constant, Operand, Place, Rvalue, StatementKind as MirStatementKind};
use crate::type_checker::context::SymbolInfo;
use crate::type_checker::CalleeKind;

use crate::mir::lowering::constant_table::{constant_table, read_constant_table};
use crate::mir::lowering::context::LoweringContext;

/// Lower an identifier in value position.
///
/// A global function name is a value here, not a call target, so it becomes a
/// closure over a forwarding thunk — see [`super::function_reference`]. Callee
/// position wants the bare symbol instead and uses
/// [`lower_identifier_symbol`].
pub(crate) fn lower_identifier_expr(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Identifier(name, _) = &expr.node else {
        unreachable!()
    };
    if let Some(&local) = ctx.variable_map.get(name.as_str()) {
        if ctx.self_references.contains_key(&local) {
            return Ok(lower_self_reference_value(ctx, local, expr.span, dest));
        }
        return lower_local_identifier(ctx, local, expr, dest);
    }
    if let Some(bound) = ctx.generic_subs.get(name.as_str()).cloned() {
        return lower_value_generic(ctx, name, &bound, expr, dest);
    }
    if let Some(value) = super::function_reference::try_lower_function_reference(
        ctx,
        expr,
        name.as_str(),
        dest.clone(),
    )? {
        return Ok(value);
    }
    lower_identifier_symbol(ctx, expr, dest)
}

/// Lower a nested function's own name, used as a value inside its body, into
/// `dest` (a fresh temporary of the function's type when `None`).
///
/// The local holds the function's closure pointer as an uncounted word,
/// borrowed from the environment. Once written at the function's type it is a
/// counted closure, and it escapes owned, so that value takes its own
/// reference, released like any other closure value.
pub(crate) fn lower_self_reference_value(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    span: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Operand {
    let source = Place::new(local);
    let target = dest.unwrap_or_else(|| {
        let ty = ctx.self_references[&local].clone();
        Place::new(ctx.push_temp(ty, span))
    });
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(target.clone(), Rvalue::Use(Operand::Copy(source))),
        span,
    });
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::IncRef(target.clone()),
        span,
    });
    Operand::Copy(target)
}

/// Lower an identifier to a local read, or to the bare symbol constant a direct
/// call needs as its callee.
pub(crate) fn lower_identifier_symbol(
    ctx: &mut LoweringContext,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let ExpressionKind::Identifier(name, _) = &expr.node else {
        unreachable!()
    };
    if let Some(&local) = ctx.variable_map.get(name.as_str()) {
        return lower_local_identifier(ctx, local, expr, dest);
    }
    if let Some(aggregate) = lower_global_aggregate(ctx, name, expr.span, dest.clone())? {
        return Ok(aggregate);
    }

    let constant = build_global_identifier_operand(ctx, name, expr)?;
    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(constant.clone())),
            span: expr.span,
        });
        Ok(Operand::Copy(d))
    } else {
        Ok(constant)
    }
}

/// Lower a reference to a local variable: copy into `dest`, else read the
/// variable by `Copy`.
///
/// A named binding keeps its own release at its scope end, so reading it never
/// transfers its reference: whoever keeps the value retains it.
///
/// A value held as its bytes is copied by the assignment that reads it, so
/// the result is independent of the variable it came from.
fn lower_local_identifier(
    ctx: &mut LoweringContext,
    local: crate::mir::Local,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let consumed = crate::mir::lowering::variable::is_consumed_here(ctx, expr);
    // A variable held by path reads the value a site consuming it takes out
    // of its slot.
    let local = if consumed {
        let local = crate::mir::lowering::held_by_path::consumed_local(ctx, local);
        let read = crate::mir::lowering::variable::ConsumedRead::Pending(local);
        ctx.consumed_reads.insert(expr.id, read);
        local
    } else {
        local
    };
    let ty = ctx.body.local_decls[local.0].ty.clone();
    let source = Place::new(local);

    if let Some(width) = adapted_width(ctx, &ty, expr) {
        return Ok(read_at_width(ctx, source, width, expr.span, dest));
    }
    if let Some(d) = dest {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(Operand::Copy(source))),
            span: expr.span,
        });
        return Ok(Operand::Copy(d));
    }
    Ok(Operand::Copy(source))
}

/// The width the checker read a number binding at, when it differs from the
/// width the binding is stored at.
///
/// A binding that names a number written in the source — a `const`, or a
/// `let` bound to a literal, declared without a type — takes the width of
/// each place it is used, as the literal would; the checker records that
/// width on the use. The binding itself is stored once, at its default width,
/// so a use at another width has to convert it.
fn adapted_width(ctx: &LoweringContext, stored: &Type, expr: &Expression) -> Option<Type> {
    let is_number = |kind: &TypeKind| crate::ast::types::is_signed_number(kind).is_some();
    if !is_number(&stored.kind) {
        return None;
    }
    ctx.recorded_type(expr.id)
        .filter(|read| is_number(&read.kind) && read.kind != stored.kind)
}

/// Reads the number in `source` converted to `width`, into `dest` when one is
/// given.
fn read_at_width(
    ctx: &mut LoweringContext,
    source: Place,
    width: Type,
    span: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Operand {
    let target = dest.unwrap_or_else(|| Place::new(ctx.push_temp(width.clone(), span)));
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            target.clone(),
            Rvalue::Cast(Box::new(Operand::Copy(source)), width),
        ),
        span,
    });
    Operand::Copy(target)
}

/// Build the constant operand for a global identifier. A binding with a known
/// compile-time value is inlined as that literal; everything else (functions,
/// unknown globals) emits the symbol name — preferring the original name for
/// import aliases so the linker resolves it.
///
/// A module-level binding has no storage: nothing runs a module's top-level
/// statements, so its compile-time value is the only value it has. One without
/// such a value is refused rather than read as a symbol codegen cannot
/// materialize.
pub(crate) fn build_global_identifier_operand(
    ctx: &LoweringContext,
    name: &str,
    expr: &Expression,
) -> Result<Operand, LoweringError> {
    let identifier_const = |ident: String| {
        Operand::Constant(Box::new(Constant {
            span: expr.span,
            ty: Type::new(TypeKind::Identifier, expr.span),
            literal: crate::ast::literal::Literal::Identifier(ident),
        }))
    };
    // TODO: a name the checker resolved to a local that lowering never bound
    // (a pattern binding lowering skipped) reaches this fallback and becomes
    // an identifier constant, which reads as zero at run time instead of
    // failing to lower. The checker records whether each use names a local;
    // lowering should refuse such a use here with an internal error.
    // A function of an imported module reading a `const` of its own module
    // reaches it too, unless the program also imports that `const`: the global
    // scope holds only what the program's own file sees. A number then reads
    // as zero and an array as a null reference.
    let Some(info) = ctx.type_checker.global_scope().get(name) else {
        return Ok(match unscoped_function_symbol(ctx, name, expr)? {
            Some(symbol) => Operand::function(symbol, expr.span),
            None => identifier_const(name.to_string()),
        });
    };
    if matches!(info.ty.kind, TypeKind::Function(_)) {
        let declared = declared_name(info, name);
        let symbol = global_function_symbol(ctx, expr, declared)?;
        return Ok(Operand::function(symbol, expr.span));
    }
    let has_fixed_value = info.is_constant || !info.mutable;
    // A `const` or `let` bound to a number without a type takes the width of the number beside
    // it or the place it is stored, which the checker recorded on this use.
    let ty = if info.untyped_constant {
        ctx.recorded_type(expr.id)
            .filter(|ty| crate::ast::types::scalar_width(&ty.kind).is_some())
            .unwrap_or_else(|| info.ty.clone())
    } else {
        info.ty.clone()
    };
    match &info.value {
        Some(literal) if has_fixed_value => Ok(Operand::Constant(Box::new(Constant {
            span: expr.span,
            ty,
            literal: literal.clone(),
        }))),
        _ if info.module_scope => Err(module_binding_without_value(name, expr)),
        _ => Ok(identifier_const(declared_name(info, name).to_string())),
    }
}

/// Reads the array or tuple a global binding that cannot be reassigned holds
/// at compile time, into `dest` when one is given: an array the body counts
/// as the constant table every read shares
/// ([`constant_table`](crate::mir::lowering::constant_table::constant_table)),
/// anything else built where it is read, as the literal it holds would be
/// built there. `None` when `name` holds none. A table is read at `read`, the
/// expression naming it: the declaration may be in another module, whose
/// spans index a file that is not this body's.
pub(crate) fn lower_global_aggregate(
    ctx: &mut LoweringContext,
    name: &str,
    read: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Result<Option<Operand>, LoweringError> {
    // The type checker outlives the lowering context, so the value is read in
    // place: a read never copies the literal, however many elements it holds.
    let type_checker = ctx.type_checker;
    let Some(info) =
        (type_checker.global_scope().get(name)).filter(|info| info.is_constant || !info.mutable)
    else {
        return Ok(None);
    };
    let Some(aggregate) = info.aggregate_value.as_deref() else {
        return Ok(None);
    };
    if let Some(table) = constant_table(ctx, aggregate, &info.ty) {
        return Ok(Some(read_constant_table(ctx, table, dest, read)));
    }
    super::lower_expression(ctx, aggregate, dest).map(Some)
}

/// The name the global `info`, written as `written`, is declared under: the
/// original name when `written` is an import alias.
pub(crate) fn declared_name<'n>(info: &'n SymbolInfo, written: &'n str) -> &'n str {
    info.original_name.as_deref().unwrap_or(written)
}

/// The function an identifier the program's global scope does not hold names:
/// one private to the module whose body the reference sits in, which is linked
/// like any other declared function. `None` when the identifier names no
/// function, and stands for the name itself.
fn unscoped_function_symbol(
    ctx: &LoweringContext,
    name: &str,
    expr: &Expression,
) -> Result<Option<Symbol>, LoweringError> {
    let names_function = ctx.callee_kind(expr) == CalleeKind::Runtime
        || ctx
            .type_checker
            .get_type(expr.id)
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Function(_)));
    if names_function {
        global_function_symbol(ctx, expr, name).map(Some)
    } else {
        Ok(None)
    }
}

/// The symbol a reference `expr` to the global function declared as
/// `declared` is called through: the function the runtime library exports
/// when the reference resolved to a `runtime` declaration, otherwise the
/// function the reference resolved to, in the module that declares it.
pub(crate) fn global_function_symbol(
    ctx: &LoweringContext,
    expr: &Expression,
    declared: &str,
) -> Result<Symbol, LoweringError> {
    if ctx.callee_kind(expr) == CalleeKind::Runtime {
        return Ok(Symbol::runtime(ctx.declared_runtime(declared, expr.span)?));
    }
    let callee = ctx.declared_callee(expr, declared)?;
    Ok(Symbol::declared_function(&callee.module, &callee.name))
}

/// The refusal for reading a module-level binding that has no compile-time
/// value.
fn module_binding_without_value(name: &str, expr: &Expression) -> LoweringError {
    LoweringError::new(
        LoweringErrorKind::Coded {
            code: DiagnosticCode::MirUndefinedVariable,
            message: format!(
                "module-level binding '{name}' has no value at run time: a module's top-level \
                 statements never run, so only a binding with a compile-time value can be read"
            ),
            help: Some(format!(
                "initialize '{name}' with a literal or a constant expression, or read it through \
                 a function that computes the value."
            )),
            notes: Vec::new(),
        },
        expr.span,
    )
}

/// Lower a generic parameter read as a value to the integer the instance
/// being lowered binds it to. A parameter bound to a type has no value.
fn lower_value_generic(
    ctx: &mut LoweringContext,
    name: &str,
    bound: &crate::ast::types::Type,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let value = crate::type_checker::generics::extract_value_generic(bound)
        .and_then(|value| crate::type_checker::TypeChecker::try_eval_const_argument(value, None))
        .and_then(|value| i64::try_from(value).ok())
        .ok_or_else(|| {
            LoweringError::coded(
                crate::diagnostics::DiagnosticCode::TypUndefinedName,
                format!(
                    "`{name}` is a type parameter, bound here to a type, so it has no value to read"
                ),
                expr.span,
                Some(format!(
                    "read a value of type `{name}` instead, or declare `{name}` where a size is written, e.g. `Array<T, {name}>`"
                )),
            )
        })?;
    let constant = crate::mir::lowering::constructors::int_constant(value, &expr.span);
    match dest {
        Some(place) => {
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(place.clone(), Rvalue::Use(constant)),
                span: expr.span,
            });
            Ok(Operand::Copy(place))
        }
        None => Ok(constant),
    }
}
