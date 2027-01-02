// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Expression lowering - converts AST expressions to MIR.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind, GPU_CONTEXT_TYPE_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::{LoweringError, LoweringErrorKind};
use crate::error::syntax::Span;
use crate::mir::instantiation::shape::open_parameter_names;
use crate::mir::symbol::Symbol;
use crate::mir::{
    Constant, Operand, Place, Rvalue, StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::context::SymbolInfo;
use crate::type_checker::CalleeKind;

use crate::mir::lowering::constant_table::{constant_table, read_constant_table};
use crate::mir::lowering::context::{LoweringContext, NameBinding};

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
    match ctx.resolve_name(name) {
        Some(NameBinding::Local(local)) => {
            let local = *local;
            if ctx.self_references.contains_key(&local) {
                return Ok(lower_self_reference_value(ctx, local, expr.span, dest));
            }
            return lower_local_identifier(ctx, local, expr, dest);
        }
        Some(NameBinding::ElementSlot(slot)) => {
            let slot = slot.clone().read_place(ctx, expr.span);
            return Ok(read_element_slot(ctx, slot, expr, dest));
        }
        None => {}
    }
    if let Some(value) =
        crate::mir::lowering::field_groups::lower_grouped_read(ctx, name, expr, dest.clone())?
    {
        return Ok(value);
    }
    if let Some(bound) = ctx.generic_subs.get(name.as_str()).cloned() {
        if names_open_parameter(ctx, &bound) {
            return Ok(read_open_value_parameter(ctx, expr.span, dest));
        }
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
    match ctx.resolve_name(name) {
        Some(NameBinding::Local(local)) => {
            let local = *local;
            return lower_local_identifier(ctx, local, expr, dest);
        }
        Some(NameBinding::ElementSlot(slot)) => {
            let slot = slot.clone().read_place(ctx, expr.span);
            return Ok(read_element_slot(ctx, slot, expr, dest));
        }
        None => {}
    }
    let type_checker = ctx.type_checker;
    let constant =
        (type_checker.module_binding(expr.id)).or_else(|| type_checker.kernel_constant(expr.id));
    if let Some(binding) = constant {
        return lower_module_binding(ctx, binding, name, expr, dest);
    }
    if names_kernel_context(ctx, expr) {
        return Ok(kernel_context_marker(name, expr));
    }
    if ctx.body.generics.open_params.contains(name) {
        return Ok(read_open_value_parameter(ctx, expr.span, dest));
    }
    let function = function_operand(ctx, name, expr)?;
    Ok(write_operand(ctx, function, expr.span, dest))
}

/// Whether `expr`, which names no local, names the context a GPU function's
/// body reads its thread's position from. The type checker alone gives that
/// type to a name, so a program's own `kernel` is never taken for it.
fn names_kernel_context(ctx: &LoweringContext, expr: &Expression) -> bool {
    ctx.type_checker.get_type(expr.id).is_some_and(
        |ty| matches!(&ty.kind, TypeKind::Custom(name, _) if name == GPU_CONTEXT_TYPE_NAME),
    )
}

/// The kernel context, written as `name`, as its members are read off it: a
/// marker naming it, which holds no value of its own. Reading a member turns
/// it into the intrinsic that member is.
fn kernel_context_marker(name: &str, expr: &Expression) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: Type::new(TypeKind::Identifier, expr.span),
        literal: Literal::Identifier(name.to_string()),
    }))
}

/// Whether `bound`, what a parameter of an inherited body is pinned to, is a
/// parameter the body being lowered leaves open: `class Kid<T, Size> extends
/// Base<T, Size>` pins the base's `Size` to the child's, which only an
/// instantiation of the child gives a value.
fn names_open_parameter(ctx: &LoweringContext, bound: &Type) -> bool {
    let definitions = ctx.type_checker.type_definitions();
    open_parameter_names(bound, definitions)
        .iter()
        .any(|open| ctx.body.generics.open_params.contains(open))
}

/// Lower a read of a value parameter (`Size`) the body being lowered leaves
/// open: one of a body shared by every instantiation of its declaration, which
/// is compiled in case a runtime thunk names it. The parameter has a value only
/// in an instantiation's own copy, so control never gets past the read here:
/// what follows it is lowered into a block nothing reaches, and a shared body
/// that did run would stop rather than go on with a value nobody wrote.
fn read_open_value_parameter(
    ctx: &mut LoweringContext,
    span: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Operand {
    ctx.set_terminator(Terminator::new(TerminatorKind::Unreachable, span));
    let unreached = ctx.new_basic_block();
    ctx.set_current_block(unreached);
    let placeholder = crate::mir::lowering::constructors::int_constant(0, &span);
    write_operand(ctx, placeholder, span, dest)
}

/// Writes `operand` into `dest` and reads it from there, or hands it back when
/// no destination is given.
fn write_operand(
    ctx: &mut LoweringContext,
    operand: Operand,
    span: crate::error::syntax::Span,
    dest: Option<Place>,
) -> Operand {
    let Some(d) = dest else {
        return operand;
    };
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(d.clone(), Rvalue::Use(operand)),
        span,
    });
    Operand::Copy(d)
}

/// Lower a reference to a local variable: copy into `dest`, else read the
/// variable by `Copy`.
///
/// A named binding keeps its own release at its scope end, so reading it never
/// transfers its reference: whoever keeps the value retains it.
///
/// A value held as its bytes is copied by the assignment that reads it, so
/// the result is independent of the variable it came from.
pub(crate) fn lower_local_identifier(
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

/// Lower a mention of the binding of a loop the body writes through: a read
/// of `slot`, the element slot it names, as it stands, into `dest` when one
/// is given.
///
/// The collection keeps holding the element, so the read is a borrow of it,
/// as a read of the written-out indexed path is; a site that keeps the value
/// copies it. A site the checker records as consuming the binding is told
/// the binding was never the reader's to end, since the element stays where
/// it is.
fn read_element_slot(
    ctx: &mut LoweringContext,
    slot: Place,
    expr: &Expression,
    dest: Option<Place>,
) -> Operand {
    if crate::mir::lowering::variable::is_consumed_here(ctx, expr) {
        let read = crate::mir::lowering::variable::ConsumedRead::Ended;
        ctx.consumed_reads.insert(expr.id, read);
    }
    write_operand(ctx, Operand::Copy(slot), expr.span, dest)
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

/// Lower a read of `binding`, the module-level `const` or `let` the type
/// checker resolved `expr`, written as `name`, to, or of the `const` the
/// function launching a kernel declares, read in that kernel. `expr` is the
/// whole expression read: the name, or the `M.NAME` a module alias reaches it
/// by.
///
/// A module-level binding has no storage: nothing runs a module's top-level
/// statements, so its compile-time value is the only value it has, and a
/// kernel has none of the launching function's locals. A number, a
/// boolean or a string is inlined as that literal; an array the body counts is
/// read as the constant table every read shares
/// ([`constant_table`](crate::mir::lowering::constant_table::constant_table)),
/// and any other array or tuple is built where it is read, as the literal it
/// holds would be built there. A binding without such a value is refused.
///
/// Every one is read at the span of `expr`: the declaration may be in another
/// module, whose spans index a file that is not this body's.
pub(crate) fn lower_module_binding(
    ctx: &mut LoweringContext,
    binding: &SymbolInfo,
    name: &str,
    expr: &Expression,
    dest: Option<Place>,
) -> Result<Operand, LoweringError> {
    let has_fixed_value = binding.is_constant || !binding.mutable;
    if let Some(aggregate) = binding
        .aggregate_value
        .as_deref()
        .filter(|_| has_fixed_value)
    {
        return match constant_table(ctx, aggregate, &binding.ty) {
            Some(table) => Ok(read_constant_table(ctx, table, dest, expr.span)),
            None => {
                let mut read = aggregate.clone();
                move_to(&mut read, expr.span);
                super::lower_expression(ctx, &read, dest)
            }
        };
    }
    let Some(literal) = binding.value.as_ref().filter(|_| has_fixed_value) else {
        return Err(module_binding_without_value(name, expr));
    };
    // A `const` or `let` bound to a number without a type takes the width of the number beside
    // it or the place it is stored, which the checker recorded on this use.
    let recorded = (binding.untyped_constant)
        .then(|| ctx.recorded_type(expr.id))
        .flatten()
        .filter(|ty| crate::ast::types::scalar_width(&ty.kind).is_some());
    let constant = Operand::Constant(Box::new(Constant {
        span: expr.span,
        ty: recorded.unwrap_or_else(|| binding.ty.clone()),
        literal: literal.clone(),
    }));
    Ok(write_operand(ctx, constant, expr.span, dest))
}

/// Gives `value`, the array or tuple a constant holds, and everything in it
/// the span it is read at. The type checker writes each of its elements as a
/// literal, an array or a tuple.
fn move_to(value: &mut Expression, span: Span) {
    value.span = span;
    if let ExpressionKind::List(items)
    | ExpressionKind::Array(items, _)
    | ExpressionKind::Tuple(items) = &mut value.node
    {
        for item in items {
            move_to(item, span);
        }
    }
}

/// The function `expr`, written as `name`, names: one the program or a module
/// declares, linked by the declaration the type checker resolved the name to.
/// A name that reaches here and names no function is one lowering lost, which
/// is refused rather than read as a value it does not have.
fn function_operand(
    ctx: &LoweringContext,
    name: &str,
    expr: &Expression,
) -> Result<Operand, LoweringError> {
    let names_function = ctx.callee_kind(expr) == CalleeKind::Runtime
        || ctx
            .type_checker
            .get_type(expr.id)
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Function(_)));
    if !names_function {
        return Err(LoweringError::internal(
            DiagnosticCode::MirUndefinedVariable,
            format!("`{name}` was resolved to no binding lowering knows where it is read"),
            expr.span,
        ));
    }
    let symbol = global_function_symbol(ctx, expr, name)?;
    Ok(Operand::function(symbol, expr.span))
}

/// The symbol a reference `expr`, written as `name`, to a global function is
/// called through: the function the runtime library exports when the reference
/// resolved to a `runtime` declaration, otherwise the function the reference
/// resolved to, in the module that declares it. A reference reaching here to
/// a function a body declares is one written where that body's closure over
/// it is not bound, such as a kernel, and calls the function directly.
pub(crate) fn global_function_symbol(
    ctx: &LoweringContext,
    expr: &Expression,
    name: &str,
) -> Result<Symbol, LoweringError> {
    if ctx.callee_kind(expr) == CalleeKind::Runtime {
        let exported = ctx.type_checker.runtime_name(expr.id).unwrap_or(name);
        return Ok(Symbol::runtime(ctx.declared_runtime(exported, expr.span)?));
    }
    Ok(ctx.function_symbol(ctx.declared_callee(expr, name)?))
}

/// The refusal for reading a module-level binding that has no compile-time
/// value.
pub(crate) fn module_binding_without_value(name: &str, expr: &Expression) -> LoweringError {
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
