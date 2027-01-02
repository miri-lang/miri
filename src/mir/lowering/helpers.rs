// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Helper functions for MIR lowering.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::pattern::Pattern;
use crate::ast::statement::{Statement, StatementKind};
use crate::ast::type_arguments::TypeArgument;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::types::MirType;
use crate::mir::{
    Discriminant, ExecutionModel, Operand, Place, PlaceElem, Rvalue,
    StatementKind as MirStatementKind, Terminator, TerminatorKind,
};
use crate::type_checker::optional_enum::OptionalEnum;
use crate::type_checker::value_class::Holding;
use crate::type_checker::TypeChecker;

use super::context::LoweringContext;
use super::expression::lower_expression;
use super::statement::lower_statement;

/// Ensure an operand is materialized as a `Place`.
///
/// If the operand is already a `Copy` or `Move` of a place, returns it directly.
/// A constant or a function name is stored in a fresh temp local typed as the
/// operand is, and that temp's place returned.
pub fn ensure_place(ctx: &mut LoweringContext, operand: Operand, span: Span) -> Place {
    match operand {
        Operand::Copy(p) | Operand::Move(p) => p,
        value @ (Operand::Constant(_) | Operand::Function(_)) => {
            let temp = ctx.push_temp(value.ty(&ctx.body).clone(), span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(Place::new(temp), Rvalue::Use(value)),
                span,
            });
            Place::new(temp)
        }
    }
}

/// The type a type argument names, resolved as [`resolve_type`] resolves the
/// type expression it is written as; a value has no type and resolves to
/// `TypeKind::Error`.
pub fn resolve_argument_type(tc: &TypeChecker, arg: &TypeArgument) -> Type {
    match TypeChecker::argument_expression(arg) {
        Some(expr) => resolve_type(tc, &expr),
        None => Type::new(TypeKind::Error, arg.span),
    }
}

/// Resolve an AST type expression to a concrete `Type`.
///
/// This function attempts to resolve type expressions in the following order:
/// 1. Look up the expression ID in the type checker's type map
/// 2. Parse the expression structure directly (Type nodes, Identifiers)
///
/// # Returns
/// The resolved type. If resolution fails, returns `TypeKind::Error` to allow
/// graceful error propagation rather than panicking.
///
/// # Note
/// Unknown types produce `TypeKind::Error` instead of panicking. Callers should
/// check for this and report appropriate errors if needed.
pub fn resolve_type(tc: &TypeChecker, expr: &Expression) -> Type {
    // Type-wrapper expressions (`ExpressionKind::Type`) carry their resolved
    // type directly and are routinely synthesized with id=0. Reading the
    // type-checker cache by id collides with any other id=0 expression that
    // happens to have been stored last, so we trust the inner type instead.
    if let ExpressionKind::Type(t, is_nullable) = &expr.node {
        let written = tc.written_type_spelling(expr).unwrap_or(t).clone();
        if *is_nullable {
            return Type::new(TypeKind::Option(Box::new(written)), expr.span);
        }
        return written;
    }

    // Tripwire: any non-Type synthesized expression that reaches the cache
    // with id=0 will collide with other id=0 entries (same hazard the Type
    // short-circuit avoids). If this fires, allocate a real id at the
    // synthesis site via `expr_with_span` instead of constructing
    // `Expression` directly with `id: 0`.
    debug_assert!(
        expr.id != 0,
        "expression with id=0 hit the MIR type cache — synthesizer missed an id"
    );

    if let Some(ty) = tc.get_type(expr.id) {
        return ty.clone();
    }

    match &expr.node {
        ExpressionKind::Type(t, is_nullable) => {
            if *is_nullable {
                Type::new(TypeKind::Option(t.clone()), expr.span)
            } else {
                *t.clone()
            }
        }
        ExpressionKind::Identifier(name, _) => {
            if tc.type_definitions().contains_key(name) {
                Type::new(TypeKind::Custom(name.clone(), None), expr.span)
            } else {
                match name.as_str() {
                    "int" => Type::new(TypeKind::Int, expr.span),
                    "bool" => Type::new(TypeKind::Boolean, expr.span),
                    s if s == crate::ast::types::STRING_TYPE_NAME => {
                        Type::new(TypeKind::String, expr.span)
                    }
                    "float" => Type::new(TypeKind::Float, expr.span),
                    "void" => Type::new(TypeKind::Void, expr.span),
                    // Fallback: Unknown primitive type - use Error type instead of panicking
                    _ => Type::new(TypeKind::Error, expr.span),
                }
            }
        }
        // Fallback: Unsupported type expression - use Error type instead of panicking
        _ => Type::new(TypeKind::Error, expr.span),
    }
}

/// Convert a literal to u128 for SwitchInt discrimination.
/// For signed integers, we reinterpret as unsigned to preserve bit patterns,
/// then extend to u128. This ensures -1i8 becomes 255 (0xFF), not u128::MAX.
pub fn literal_to_u128(lit: &crate::ast::literal::Literal) -> Option<u128> {
    use crate::ast::literal::{IntegerLiteral, Literal};
    match lit {
        Literal::Integer(int_lit) => match int_lit {
            // Signed: reinterpret bits as unsigned first, then zero-extend to u128
            IntegerLiteral::I8(v) => Some((*v as u8) as u128),
            IntegerLiteral::I16(v) => Some((*v as u16) as u128),
            IntegerLiteral::I32(v) => Some((*v as u32) as u128),
            IntegerLiteral::I64(v) => Some((*v as u64) as u128),
            IntegerLiteral::I128(v) => Some(*v as u128),
            // Unsigned: direct conversion
            IntegerLiteral::U8(v) => Some(*v as u128),
            IntegerLiteral::U16(v) => Some(*v as u128),
            IntegerLiteral::U32(v) => Some(*v as u128),
            IntegerLiteral::U64(v) => Some(*v as u128),
            IntegerLiteral::U128(v) => Some(*v),
        },
        Literal::Boolean(b) => Some(if *b { 1 } else { 0 }),
        // String, Float, Identifier - can't be used with SwitchInt directly
        _ => None,
    }
}

/// Whether a pattern name discards its match rather than naming it.
///
/// A discard binds nothing: giving it a local would put several same-named
/// entries in one scope, and only the last of them would ever be released.
fn is_discard(name: &str) -> bool {
    name == "_"
}

/// Bind pattern variables to the subject value. A name written `var` is
/// bound by its arm to the slot it names (`match_places`), not here.
///
/// A name binds the value at its position. A pattern nested in a payload or
/// element position that can not fail (`Some((low, high))`, `((a, b), c)`)
/// binds through a read of that position
/// ([`super::expression::match_nested::bind_irrefutable_nested`]); one that
/// can fail is read only once its test has passed, by the arm's tests.
pub fn bind_pattern(
    ctx: &mut LoweringContext,
    pattern: &Pattern,
    subject_local: crate::mir::Local,
    span: &crate::error::syntax::Span,
) -> Result<(), LoweringError> {
    match pattern {
        Pattern::Identifier(name) if !is_discard(name) => {
            let ty = ctx.body.local_decls[subject_local.0].ty.clone();
            let var_local = ctx.push_local(name.clone(), ty, *span);
            ctx.push_statement(crate::mir::Statement {
                kind: MirStatementKind::Assign(
                    Place::new(var_local),
                    Rvalue::Use(Operand::Copy(Place::new(subject_local))),
                ),
                span: *span,
            });
            Ok(())
        }
        Pattern::Tuple(patterns) => bind_tuple_elements(ctx, patterns, subject_local, *span),
        Pattern::EnumVariant(parent, bindings) => {
            let subject_ty = &ctx.body.local_decls[subject_local.0].ty;
            if is_option_some_pattern(ctx.type_checker, subject_ty, parent) {
                return bind_present_payload(ctx, bindings.first(), subject_local, *span);
            }
            bind_variant_payloads(ctx, parent, bindings, subject_local, *span)
        }
        Pattern::PlaceBinding(_)
        | Pattern::Identifier(_)
        | Pattern::Literal(_)
        | Pattern::Member(..)
        | Pattern::Regex(_)
        | Pattern::Default => Ok(()),
    }
}

/// Pushes the statement storing `rvalue` into `place`: a `Reassign`
/// releasing what the place held when `releases`, else an `Assign`. An
/// element slot releases the element it replaces as part of the store, the
/// way every element write does, so a store into one is an `Assign` whatever
/// `releases` says.
///
/// The payload of a present optional held as its payload's own pointer has
/// no slot of its own, since the optional's word is the payload: a store
/// into it is a store of the optional, built `Some(..)` around the value,
/// which allocates nothing; under an index that is a store of the element
/// itself. `Some(..)` retains its operand, as every
/// aggregate does, so a temporary the value was moved out of is released
/// right after, the way a `Some(..)` expression releases its argument: the
/// optional ends up holding the one reference the plain store would have.
pub(crate) fn push_place_store(
    ctx: &mut LoweringContext,
    place: Place,
    rvalue: Rvalue,
    releases: bool,
    span: Span,
) {
    let (place, rvalue, moved_from) = match into_nullable_optional(ctx, &place, &rvalue) {
        Some(wrapped) => wrapped,
        None => (place, rvalue, None),
    };
    let is_element = matches!(place.projection.last(), Some(PlaceElem::Index(_, _)));
    let kind = if releases && !is_element {
        MirStatementKind::Reassign(place, rvalue)
    } else {
        MirStatementKind::Assign(place, rvalue)
    };
    ctx.push_statement(crate::mir::Statement { kind, span });
    if let Some(local) = moved_from {
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::storage_dead(Place::new(local)),
            span,
        });
    }
}

/// The store of `rvalue` into `place` rewritten as a store of the optional
/// `place` is the payload of, built `Some(..)` at its type, when that
/// optional is held as its payload's own pointer and `rvalue` uses one
/// operand; `None` when the store stands as written.
///
/// A value moved out of a whole local comes back with that local, for the
/// caller to release after the store, as a `Some(..)` expression releases
/// the temp its argument was moved out of.
fn into_nullable_optional(
    ctx: &LoweringContext,
    place: &Place,
    rvalue: &Rvalue,
) -> Option<(Place, Rvalue, Option<crate::mir::Local>)> {
    let Rvalue::Use(operand) = rvalue else {
        return None;
    };
    let (optional, declared) = nullable_optional_of(ctx, place)?;
    let moved_from = match operand {
        Operand::Move(source) if source.projection.is_empty() => Some(source.local),
        Operand::Move(_) | Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => None,
    };
    let kind = crate::mir::AggregateKind::Option(declared);
    Some((
        optional,
        Rvalue::Aggregate(kind, vec![operand.clone()]),
        moved_from,
    ))
}

/// The optional `place` is the payload of, with its type, when that optional
/// is held as its payload's own pointer: a store into `place` is a store of
/// the optional's one word.
fn nullable_optional_of(ctx: &LoweringContext, place: &Place) -> Option<(Place, Type)> {
    let Some((PlaceElem::Field(0), prefix)) = place.projection.split_last() else {
        return None;
    };
    let optional = Place {
        local: place.local,
        projection: prefix.to_vec(),
    };
    let declared = crate::mir::place_type::PlaceTypes::of(&ctx.body).declared(&optional)?;
    let is_nullable_pointer = matches!(declared.kind, TypeKind::Option(_))
        && crate::mir::option_layout::is_nullable_pointer_optional(
            &declared.kind,
            ctx.body.layout_scope(),
        );
    is_nullable_pointer.then_some((optional, declared))
}

/// Bind each element of a tuple pattern to the field at its position of
/// `subject`, whose type is the tuple.
fn bind_tuple_elements(
    ctx: &mut LoweringContext,
    patterns: &[Pattern],
    subject: crate::mir::Local,
    span: Span,
) -> Result<(), LoweringError> {
    let tuple_ty = ctx.body.local_decls[subject.0].ty.clone();
    let TypeKind::Tuple(elements) = &tuple_ty.kind else {
        return Err(LoweringError::unsupported_expression(
            "a tuple pattern matched against a value that is not a tuple",
            span,
        ));
    };
    for (i, p) in patterns.iter().enumerate() {
        let Some(declared) = elements.get(i) else {
            return Err(LoweringError::unsupported_expression(
                "a tuple pattern with more elements than its tuple",
                span,
            ));
        };
        let elem_ty = resolve_argument_type(ctx.type_checker, declared);
        bind_at_field(
            ctx,
            p,
            (subject, PlaceElem::Field(i)),
            elem_ty,
            PayloadOf::Tuple,
            span,
        )?;
    }
    Ok(())
}

/// Bind the payload of `Some(..)`, field 0 of the optional `subject`, to the
/// one pattern written inside it. The binding of a name is recorded as a
/// payload binding (`LoweringContext::bound_payloads`); RC insertion counts
/// the `Field(0)` read of an optional through `place_is_counted`.
fn bind_present_payload(
    ctx: &mut LoweringContext,
    payload: Option<&Pattern>,
    subject: crate::mir::Local,
    span: Span,
) -> Result<(), LoweringError> {
    let Some(payload) = payload else {
        return Ok(());
    };
    let subject_ty = ctx.body.local_decls[subject.0].ty.clone();
    let TypeKind::Option(inner) = &subject_ty.kind else {
        return Err(LoweringError::unsupported_expression(
            "a `Some` pattern matched against a value that is not optional",
            span,
        ));
    };
    let inner_ty = inner.as_ref().clone();
    let at = (subject, PlaceElem::Field(0));
    bind_at_field(ctx, payload, at, inner_ty, PayloadOf::Variant, span)
}

/// Bind each payload of a user variant pattern. The aggregate is
/// `(discriminant, val1, val2, ...)`, so the payload at position `i` is field
/// `i + 1`, typed from the enum definition at the subject's instantiation.
fn bind_variant_payloads(
    ctx: &mut LoweringContext,
    parent: &Pattern,
    bindings: &[Pattern],
    subject: crate::mir::Local,
    span: Span,
) -> Result<(), LoweringError> {
    let subject_kind = &ctx.body.local_decls[subject.0].ty.kind;
    let slots = variant_payload_slots(ctx, parent, subject_kind);
    for (i, binding) in bindings.iter().enumerate() {
        // Void only when the definition can not be resolved, which a
        // successful type check rules out.
        let (elem, ty) = (slots.as_ref())
            .and_then(|(variant, types)| {
                let ty = types.get(i)?;
                Some((payload_elem(ctx, *variant, i, ty), ty.clone()))
            })
            .unwrap_or_else(|| (PlaceElem::Field(i + 1), Type::new(TypeKind::Void, span)));
        bind_at_field(ctx, binding, (subject, elem), ty, PayloadOf::Variant, span)?;
    }
    Ok(())
}

/// The step from an enum to payload `field`, of type `ty`, of its variant
/// numbered `variant`, where the value is known to hold that variant.
///
/// A payload that is one counted word is the enum's field past its tag, which
/// names no variant: the count lies behind the pointer, whatever it points at.
/// One held as its bytes has a count per counted member, so a retain of the
/// place has to know which of its words those are, and only the variant says.
pub(crate) fn payload_elem(
    ctx: &LoweringContext,
    variant: usize,
    field: usize,
    ty: &Type,
) -> PlaceElem {
    let held = (ctx.body.rc_classifier).holding(&ty.kind, &ctx.body.generics.type_params);
    if matches!(held, Holding::Inline(_)) {
        PlaceElem::VariantField { variant, field }
    } else {
        PlaceElem::Field(field + 1)
    }
}

/// What a field a pattern binds belongs to: a variant's payload, whose
/// bindings are recorded as payload bindings
/// (`LoweringContext::bound_payloads`) so a keeper handed one takes the one
/// reference out of the matched subject, or a tuple's element.
#[derive(Clone, Copy)]
pub(crate) enum PayloadOf {
    Variant,
    Tuple,
}

/// Bind `pattern`, written at the field of `subject` that `elem` steps to,
/// whose value has type `ty`: a name binds the field itself; a pattern nested there that can not
/// fail binds through a read of the field. A name written `var` binds nothing
/// here: its arm binds it to the slot it names in the matched value
/// (`match_places`).
fn bind_at_field(
    ctx: &mut LoweringContext,
    pattern: &Pattern,
    (subject, elem): (crate::mir::Local, PlaceElem),
    ty: Type,
    payload_of: PayloadOf,
    span: Span,
) -> Result<(), LoweringError> {
    if matches!(pattern, Pattern::PlaceBinding(_)) {
        return Ok(());
    }
    let Pattern::Identifier(name) = pattern else {
        return super::expression::match_nested::bind_irrefutable_nested(
            ctx,
            pattern,
            (subject, elem),
            ty,
            payload_of,
            span,
        );
    };
    if is_discard(name) {
        return Ok(());
    }
    let elem_local = ctx.push_local(name.clone(), ty, span);
    let mut place = Place::new(subject);
    place.projection.push(elem);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(elem_local),
            Rvalue::Use(Operand::Copy(place.clone())),
        ),
        span,
    });
    if matches!(payload_of, PayloadOf::Variant) {
        ctx.bound_payloads.insert(elem_local, place);
    }
    Ok(())
}

/// Whether a variant pattern whose variant is written `parent` names the
/// present variant of the optional (`Some(..)` or `Option.Some(..)`), matched
/// against an optional of type `subject_ty`.
pub(crate) fn is_option_some_pattern(
    type_checker: &TypeChecker,
    subject_ty: &Type,
    parent: &Pattern,
) -> bool {
    let Some(optional) = type_checker.optional_enum() else {
        return false;
    };
    if !matches!(subject_ty.kind, TypeKind::Option(_)) {
        return false;
    }
    match parent {
        Pattern::Identifier(name) => *name == optional.present_variant,
        Pattern::Member(enum_pat, variant) => {
            names_optional_enum(optional, enum_pat) && *variant == optional.present_variant
        }
        Pattern::Literal(_)
        | Pattern::PlaceBinding(_)
        | Pattern::EnumVariant(..)
        | Pattern::Tuple(_)
        | Pattern::Regex(_)
        | Pattern::Default => false,
    }
}

/// Whether `pattern` is the absent variant of the optional written through
/// the enum (`Option.None`), matched against an optional of type `value_ty`.
pub(crate) fn is_option_none_pattern(
    type_checker: &TypeChecker,
    value_ty: &Type,
    pattern: &Pattern,
) -> bool {
    let (Some(optional), Pattern::Member(type_pattern, variant)) =
        (type_checker.optional_enum(), pattern)
    else {
        return false;
    };
    matches!(value_ty.kind, TypeKind::Option(_))
        && *variant == optional.absent_variant
        && names_optional_enum(optional, type_pattern)
}

/// Whether `type_pattern`, the enum a member pattern is written through,
/// names the enum marked `@optional`.
fn names_optional_enum(optional: &OptionalEnum, type_pattern: &Pattern) -> bool {
    matches!(type_pattern, Pattern::Identifier(name) if *name == optional.name)
}

/// The identity of the enum a variant pattern matched against a value of
/// type `matched` names: the value's own enum, which checking has already
/// proven the pattern names. `None` when the value's type names no declared
/// type.
pub(crate) fn pattern_enum_identity(matched: &TypeKind) -> Option<&str> {
    if let TypeKind::Custom(identity, _) = matched {
        return Some(identity);
    }
    None
}

/// The discriminant of the variant `parent` names, matched against a value
/// of type `subject_kind`, and its payload types at the value's arguments, so
/// the locals a pattern binds are typed from the enum definition (e.g. `int`
/// rather than `void`) instead of defaulting to a pointer slot.
///
/// A generic enum spells its payloads as type parameters, so they are resolved
/// through the subject's instantiation arguments — otherwise a `Result<f64, E>`
/// payload would be typed `T` and read back at pointer width instead of the
/// float width it was stored at. Returns `None` when the pattern names no
/// variant of the value's enum.
pub(crate) fn variant_payload_slots(
    ctx: &LoweringContext,
    parent: &Pattern,
    subject_kind: &TypeKind,
) -> Option<(usize, Vec<Type>)> {
    let Pattern::Member(type_pattern, variant_name) = parent else {
        return None;
    };
    let Pattern::Identifier(_) = type_pattern.as_ref() else {
        return None;
    };
    let Some(crate::type_checker::context::TypeDefinition::Enum(enum_def)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(pattern_enum_identity(subject_kind)?)
    else {
        return None;
    };
    let discriminant = enum_def.variants.tag_of(variant_name)?;
    let declared = enum_def.variants.get(variant_name.as_str())?;
    let type_args = enum_instantiation_args(subject_kind);
    let types = substitute_variant_field_types(declared, type_args.as_deref(), enum_def);
    Some((discriminant, types))
}

/// The tag a value built as `variant` of the enum `enum_name` stores; `None`
/// when `enum_name` is no enum or declares no such variant.
pub(crate) fn variant_tag(ctx: &LoweringContext, enum_name: &str, variant: &str) -> Option<usize> {
    let Some(crate::type_checker::context::TypeDefinition::Enum(definition)) = ctx
        .type_checker
        .type_table
        .global_type_definitions
        .get(enum_name)
    else {
        return None;
    };
    definition.variants.tag_of(variant)
}

/// The type arguments of an enum instantiation, in the order the enum declares
/// its parameters.
///
/// The type checker normalizes `Result<T, E>` to `TypeKind::Custom`, but the
/// dedicated `TypeKind::Result` spelling also reaches lowering, so both forms
/// are recognized. Any other type carries no enum instantiation arguments.
fn enum_instantiation_args(kind: &TypeKind) -> Option<Vec<TypeArgument>> {
    if let TypeKind::Custom(_, Some(args)) = kind {
        Some(args.clone())
    } else if let TypeKind::Result(ok_ty, err_ty) = kind {
        Some(vec![(**ok_ty).clone(), (**err_ty).clone()])
    } else {
        None
    }
}

/// Resolve a variant's declared payload types against an instantiation's type
/// arguments, so a payload spelled as a type parameter takes the concrete type
/// bound at the match site. A payload that stays generic (no arguments known,
/// as inside a generic function body) is left alone and keeps its pointer-sized
/// representation.
///
/// Substitution recovers a payload's *storage width*, which only differs from
/// the pointer-sized default for scalars, and its *ownership*: a payload named
/// concretely as a reference-counted type makes the bound local managed, so
/// RC insertion retains it at the bind. That retain is what balances the release the
/// enum's drop path emits for the same field once it resolves the instantiation
/// (the enum's [`crate::mir::type_facts::DropPlan`]). Both sides
/// read the same instantiation arguments through the one rule,
/// [`crate::mir::instantiation::member_type_at`], so a payload is managed at the
/// bind exactly when it is released at the drop; substituting differently on
/// either side leaks (no release) or double-frees (release without retain).
fn substitute_variant_field_types(
    declared: &[Type],
    type_args: Option<&[TypeArgument]>,
    enum_def: &crate::type_checker::context::EnumDefinition,
) -> Vec<Type> {
    declared
        .iter()
        .map(|ty| {
            crate::mir::instantiation::member_type_at(enum_def.generics.as_deref(), type_args, ty)
        })
        .collect()
}

/// Returns true when two MirTypes have the same outer constructor, ignoring inner type args.
///
/// Used in `lower_as_return` to detect structurally-compatible generic collection types.
/// For example, `List(Generic)` vs `List(Custom("T"))` both represent list pointers and
/// are safe to assign via DPS without an intermediate Cast.
///
/// Two optionals are one value only when neither is provably an optional layer
/// short of the other and their payloads are laid out alike: `Option<T>` and
/// `Option<int>` are one box, but an `int?` stored where an `Option<int?>` is
/// declared still needs its outer `Some` box, an `Option<T>` of a type
/// parameter is a box where an `Option<Node>` is the bare `Node` pointer, and
/// an `i8?` holds a narrower payload than the `int?` it is stored as.
pub(crate) fn mir_types_structurally_match(a: &MirType, b: &MirType) -> bool {
    match (a, b) {
        (MirType::Option(_), MirType::Option(_)) => {
            !is_missing_optional_layer(a, b)
                && !is_missing_optional_layer(b, a)
                && !are_payloads_laid_out_apart(a, b)
        }
        _ => matches!(
            (a, b),
            (MirType::List(_), MirType::List(_))
                | (MirType::Map(_, _), MirType::Map(_, _))
                | (MirType::Set(_), MirType::Set(_))
                | (MirType::Array(_), MirType::Array(_))
                | (MirType::Result(_, _), MirType::Result(_, _))
                | (MirType::Tuple(_), MirType::Tuple(_))
                | (MirType::Future(_), MirType::Future(_))
        ),
    }
}

/// Whether `source` is provably at least one optional layer shallower than
/// `target`.
pub(crate) fn is_missing_optional_layer(source: &MirType, target: &MirType) -> bool {
    missing_optional_layers(source, target) > 0
}

/// How many `Some` boxes `source` needs before it is the same shape as `target`.
///
/// Peels one `Option` off both sides at a time. Once `source` has reached a
/// concrete type, every `Option` still wrapping `target` is a layer the source
/// lacks. A placeholder whose own depth is unknown — a generic parameter, an
/// unresolved type, or the `Void` a `None` literal is typed at — could stand for
/// any number of layers, so it is never short.
pub(crate) fn missing_optional_layers(source: &MirType, target: &MirType) -> usize {
    match (source, target) {
        (MirType::Option(source_inner), MirType::Option(target_inner)) => {
            missing_optional_layers(source_inner, target_inner)
        }
        (MirType::Generic | MirType::Unknown | MirType::Void | MirType::Error, _) => 0,
        (_, target) => option_depth(target),
    }
}

/// Whether the payloads two optionals wrap, peeled together, may be laid out
/// differently: one as a box and the other as its bare payload pointer.
///
/// A payload that names a type by its bare name — a class, an alias, a type
/// parameter spelled by name — is laid out by what the name stands for, which
/// these types do not say. Two different such names, or one beside a pointer
/// payload or a generic parameter, may therefore differ; one beside a scalar
/// cannot, since a scalar only meets a name standing for a scalar or for a
/// parameter, both boxed. The `void` a `None` literal is typed at, an
/// unresolved type and an error hold no payload and agree with any.
///
/// Two scalar payloads agree only when they are one scalar: an optional holds
/// its scalar as that scalar's own bytes, so an `i8?` read where an `int?` is
/// declared reads one byte of payload as eight, and an `f32?` read as a
/// `float?` reads its bits as another number.
fn are_payloads_laid_out_apart(a: &MirType, b: &MirType) -> bool {
    if let (MirType::Option(a), MirType::Option(b)) = (a, b) {
        return are_payloads_laid_out_apart(a, b);
    }
    if a == b {
        return false;
    }
    if let (Some(a), Some(b)) = (held_scalar(a), held_scalar(b)) {
        return a != b;
    }
    match (payload_layout(a), payload_layout(b)) {
        (PayloadLayout::Absent, _)
        | (_, PayloadLayout::Absent)
        | (PayloadLayout::Pointer, PayloadLayout::Pointer)
        | (
            PayloadLayout::Boxed | PayloadLayout::Parameter,
            PayloadLayout::Boxed | PayloadLayout::Parameter,
        )
        | (PayloadLayout::Named, PayloadLayout::Boxed)
        | (PayloadLayout::Boxed, PayloadLayout::Named) => false,
        (
            PayloadLayout::Pointer,
            PayloadLayout::Boxed | PayloadLayout::Parameter | PayloadLayout::Named,
        )
        | (
            PayloadLayout::Boxed | PayloadLayout::Parameter | PayloadLayout::Named,
            PayloadLayout::Pointer,
        )
        | (PayloadLayout::Named, PayloadLayout::Named | PayloadLayout::Parameter)
        | (PayloadLayout::Parameter, PayloadLayout::Named) => true,
    }
}

/// The scalar a payload of this MIR type is held as, `int` and `float` read
/// as the widths they stand for; `None` for a payload that is no scalar.
fn held_scalar(payload: &MirType) -> Option<&MirType> {
    match payload {
        MirType::Int => Some(&MirType::I64),
        MirType::Float => Some(&MirType::F64),
        MirType::I8
        | MirType::I16
        | MirType::I32
        | MirType::I64
        | MirType::I128
        | MirType::U8
        | MirType::U16
        | MirType::U32
        | MirType::U64
        | MirType::U128
        | MirType::F16
        | MirType::F32
        | MirType::F64
        | MirType::Boolean => Some(payload),
        MirType::Void
        | MirType::Identifier
        | MirType::RawPtr
        | MirType::Error
        | MirType::String
        | MirType::List(_)
        | MirType::Array(_)
        | MirType::Map(_, _)
        | MirType::Set(_)
        | MirType::Tuple(_)
        | MirType::Result(_, _)
        | MirType::Option(_)
        | MirType::Future(_)
        | MirType::Custom(_)
        | MirType::Function
        | MirType::Generic
        | MirType::Unknown => None,
    }
}

/// How an optional lays out a payload of one MIR type, as far as the type says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PayloadLayout {
    /// Held in a box.
    Boxed,
    /// The payload's own pointer, null when absent.
    Pointer,
    /// A generic parameter: held in a box until substitution names its type.
    Parameter,
    /// Decided by what a bare type name stands for.
    Named,
    /// No payload to lay out.
    Absent,
}

/// The layout an optional gives a `payload` of this MIR type.
fn payload_layout(payload: &MirType) -> PayloadLayout {
    match payload {
        MirType::String
        | MirType::List(_)
        | MirType::Array(_)
        | MirType::Map(_, _)
        | MirType::Set(_)
        | MirType::Tuple(_)
        | MirType::Function => PayloadLayout::Pointer,
        MirType::Custom(_) => PayloadLayout::Named,
        MirType::Void | MirType::Error | MirType::Unknown => PayloadLayout::Absent,
        MirType::Int
        | MirType::I8
        | MirType::I16
        | MirType::I32
        | MirType::I64
        | MirType::I128
        | MirType::U8
        | MirType::U16
        | MirType::U32
        | MirType::U64
        | MirType::U128
        | MirType::Float
        | MirType::F16
        | MirType::F32
        | MirType::F64
        | MirType::Boolean
        | MirType::Identifier
        | MirType::RawPtr
        | MirType::Result(_, _)
        | MirType::Future(_)
        | MirType::Option(_) => PayloadLayout::Boxed,
        MirType::Generic => PayloadLayout::Parameter,
    }
}

/// The number of `Option` layers wrapping `ty`.
fn option_depth(ty: &MirType) -> usize {
    match ty {
        MirType::Option(inner) => 1 + option_depth(inner),
        _ => 0,
    }
}

/// Whether two types are the same value at the MIR level, differing only in how
/// their type is spelled.
///
/// `Array<int, 3>` and `Array<int, SIZE>` are one array; `List(T)` and
/// `List(Custom("T"))` are one list. Coercing between them would hand the same
/// object a second holder while both holders still get released, so the pair is
/// passed through untouched instead. So are a built-in type and the class
/// spelled by its name: `self` in a `String` method is the `String` a runtime
/// function declares.
pub fn spellings_of_one_value(from_ty: &Type, to_ty: &Type) -> bool {
    let from = MirType::from_type_kind(&primitive_spelling(&from_ty.kind));
    let to = MirType::from_type_kind(&primitive_spelling(&to_ty.kind));
    from == to || mir_types_structurally_match(&from, &to)
}

/// Whether two types are one value once every alias in them is read as the
/// type it stands for, at the top and through optional layers:
/// `Id<Node>?` for `type Id<T> is T` is `Node?`. A cast between them hands
/// the value on unchanged, and would give it a second holder for nothing.
pub fn aliases_of_one_value(
    from_ty: &Type,
    to_ty: &Type,
    definitions: &std::collections::HashMap<String, crate::type_checker::context::TypeDefinition>,
) -> bool {
    let from = without_aliases(from_ty, definitions);
    let to = without_aliases(to_ty, definitions);
    from.kind == to.kind || spellings_of_one_value(&from, &to)
}

/// `ty` with every alias at its top and through its optional layers read as
/// the type it stands for.
fn without_aliases(
    ty: &Type,
    definitions: &std::collections::HashMap<String, crate::type_checker::context::TypeDefinition>,
) -> Type {
    let resolved = crate::mir::option_layout::resolve_alias(&ty.kind, definitions)
        .unwrap_or_else(|| ty.clone());
    match &resolved.kind {
        TypeKind::Option(payload) => Type::new(
            TypeKind::Option(Box::new(without_aliases(payload, definitions))),
            resolved.span,
        ),
        _ => resolved,
    }
}

/// The built-in type a class name with no type arguments spells, or `kind`
/// itself.
fn primitive_spelling(kind: &TypeKind) -> TypeKind {
    match kind {
        TypeKind::Custom(name, None) => {
            crate::ast::types::primitive_type_kind(name).unwrap_or_else(|| kind.clone())
        }
        other => other.clone(),
    }
}

/// Whether coercing `op_ty` into `target_ty` builds a `Some` around the value: a
/// box, or, for an optional laid out as its reference-counted payload's own
/// pointer, that pointer with no box.
///
/// A bare `T` stored as a `T?` is wrapped, and so is an optional one layer short
/// of its target: an `int?` stored as an `Option<int?>` becomes `Some(inner)`.
/// Left bare, the inner box would stand where the outer one is expected, and the
/// consumer would read the inner payload as the address of an optional.
///
/// The wrap is also what hands the value a second holder: building an aggregate
/// makes RC insertion retain every managed place it reads, and a value a callee has
/// just donated lives in a temp no scope releases, so that retain has to be
/// answered — which is what [`release_coerced_source`] asks this for.
pub fn coercion_wraps_in_some(op_ty: &Type, target_ty: &Type) -> bool {
    match (&op_ty.kind, &target_ty.kind) {
        (TypeKind::Option(_), TypeKind::Option(_)) => is_missing_optional_layer(
            &MirType::from_type_kind(&op_ty.kind),
            &MirType::from_type_kind(&target_ty.kind),
        ),
        (_, TypeKind::Option(_)) => true,
        _ => false,
    }
}

/// Release the temp a retaining coercion read, when the expression being lowered
/// is what created it.
///
/// A coercion retains its source when it boxes it into an optional, or when it
/// casts a value it reads by copy; a cast that moves its source takes over the
/// reference the temp held, and releasing the temp as well would free it twice.
/// `emit_temp_drop` leaves named locals, borrowed temps and scope-owned locals
/// untouched, so a value some other holder still owns keeps its reference.
pub fn release_coerced_source(
    ctx: &mut LoweringContext,
    operand: &Operand,
    op_ty: &Type,
    target_ty: &Type,
    watermark: usize,
    span: Span,
) {
    let place = match operand {
        Operand::Copy(place) if op_ty.kind != target_ty.kind => place,
        Operand::Copy(place) | Operand::Move(place) if coercion_wraps_in_some(op_ty, target_ty) => {
            place
        }
        _ => return,
    };
    ctx.emit_temp_drop(place.local, watermark, span);
}

/// The type of the value `op` reads: a projected place's own type — an
/// element, a field, a tuple member — not its root local's.
pub fn operand_value_type(ctx: &LoweringContext, op: &Operand) -> Type {
    if let Operand::Copy(place) | Operand::Move(place) = op {
        if !place.projection.is_empty() {
            if let Some(ty) = crate::mir::place_type::PlaceTypes::of(&ctx.body).declared(place) {
                return ty;
            }
        }
    }
    op.ty(&ctx.body).clone()
}

/// Wrap a bare value about to be stored into an optional slot as `Some(value)`.
///
/// The type checker lets a `T` stand where a `T?` is declared, and both a
/// collection's element slot and a field declaration are such a declaration. A
/// store writes the operand it is handed, so a value kept bare would leave the
/// slot holding the raw payload, and the next read would take that payload for
/// the address of an optional. Returns the operand to store together with its
/// type; a value that is already optional, or a slot that is not, passes
/// through unchanged.
pub fn wrap_for_optional_slot(
    ctx: &mut LoweringContext,
    operand: Operand,
    op_ty: Type,
    slot_ty: &Type,
    watermark: usize,
    span: Span,
) -> (Operand, Type) {
    if !coercion_wraps_in_some(&op_ty, slot_ty) {
        return (operand, op_ty);
    }
    let wrapped = ctx.push_temp(slot_ty.clone(), span);
    let rvalue = coerce_rvalue_in(ctx, operand.clone(), &op_ty, slot_ty, span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(Place::new(wrapped), rvalue),
        span,
    });
    release_coerced_source(ctx, &operand, &op_ty, slot_ty, watermark, span);
    (Operand::Copy(Place::new(wrapped)), slot_ty.clone())
}

/// The optional types a value of type `op_ty` passes through on its way to
/// `target_ty`, innermost first and excluding `target_ty` itself.
///
/// A target `n` layers deeper than its source needs `n` boxes but only `n - 1`
/// intermediate types, because the last box is `target_ty` itself. Each entry
/// peels one more `Option` off the target, so every step of the chain is exactly
/// one layer — which is all [`coerce_rvalue`] can build at a time.
fn intermediate_optional_layers(op_ty: &Type, target_ty: &Type) -> Vec<Type> {
    let missing = missing_optional_layers(
        &MirType::from_type_kind(&op_ty.kind),
        &MirType::from_type_kind(&target_ty.kind),
    );
    let mut layers = Vec::with_capacity(missing.saturating_sub(1));
    let mut layer = target_ty;
    for _ in 1..missing {
        // `MirType::Option` is produced by `TypeKind::Option` alone, so a
        // non-zero count guarantees the spellings peeled here exist.
        let TypeKind::Option(inner) = &layer.kind else {
            break;
        };
        layer = inner;
        layers.push(layer.clone());
    }
    layers.reverse();
    layers
}

/// Box `operand` into every `Some` layer `target_ty` is deeper than `op_ty`,
/// the outermost included, and return the temp holding the outermost box.
/// `None` when the target is at most one layer deeper, which one Rvalue holds.
///
/// One `Rvalue` holds one `Aggregate(Option, ..)`, so a target two or more
/// layers deeper than its source — an `int` stored as an `Option<int?>`, or a
/// `String?` as an `Option<Option<String?>>` — would otherwise be boxed once and
/// the consumer would read the payload as the address of an optional.
///
/// Each layer is a temp the next box up retains, so it is released right after
/// that box is built: the value inside has one holder, the outermost box,
/// before anything else runs, and no exit path can leave a layer's reference
/// behind. Every layer but the innermost is a box; the innermost, around a
/// reference-counted pointer, is that pointer.
fn fill_optional_layers(
    ctx: &mut LoweringContext,
    operand: Operand,
    op_ty: &Type,
    target_ty: &Type,
    span: Span,
) -> Option<crate::mir::Local> {
    let layers = intermediate_optional_layers(op_ty, target_ty);
    if layers.is_empty() {
        return None;
    }
    let mut inner = operand;
    let mut inner_ty = op_ty.clone();
    let mut held: Option<crate::mir::Local> = None;
    for layer_ty in layers.into_iter().chain(std::iter::once(target_ty.clone())) {
        let temp = ctx.push_temp(layer_ty.clone(), span);
        let rvalue = coerce_rvalue(inner, &inner_ty, &layer_ty);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(Place::new(temp), rvalue),
            span,
        });
        if let Some(layer) = held.replace(temp) {
            ctx.emit_temp_drop(layer, layer.0, span);
        }
        inner = Operand::Copy(Place::new(temp));
        inner_ty = layer_ty;
    }
    held
}

/// Coerce `operand` into `target_ty`, emitting whatever statements the coercion
/// needs before the Rvalue that completes it.
///
/// The counterpart to [`coerce_rvalue`] for callers that assign the result: they
/// have a `ctx` to emit into, so a target several optional layers deep can be
/// boxed layer by layer instead of once, its outermost box moved into the place
/// the caller assigns.
pub fn coerce_rvalue_in(
    ctx: &mut LoweringContext,
    operand: Operand,
    op_ty: &Type,
    target_ty: &Type,
    span: Span,
) -> Rvalue {
    match fill_optional_layers(ctx, operand.clone(), op_ty, target_ty, span) {
        Some(outermost) => Rvalue::Use(Operand::Move(Place::new(outermost))),
        None => coerce_rvalue(operand, op_ty, target_ty),
    }
}

/// Helper to construct an Rvalue that coerces `operand` of type `op_ty` into `target_ty`.
/// If `target_ty` is one optional layer deeper than `op_ty` (`T` into `T?`, or
/// `T?` into `T??`), it builds a `Some` aggregate, which codegen lays out as a
/// box or, around a reference-counted pointer, as the pointer itself.
/// Otherwise, it emits a standard type Cast.
///
/// Builds the one layer an Rvalue can hold; a target that needs more than one
/// is reached through [`coerce_rvalue_in`].
pub fn coerce_rvalue(operand: Operand, op_ty: &Type, target_ty: &Type) -> Rvalue {
    if coercion_wraps_in_some(op_ty, target_ty) {
        crate::mir::Rvalue::Aggregate(
            crate::mir::AggregateKind::Option(target_ty.clone()),
            vec![operand],
        )
    } else {
        crate::mir::Rvalue::Cast(Box::new(operand), target_ty.clone())
    }
}

/// Lower a branch's value expression into `target_local`, as a store of
/// that value alone would write it
/// ([`super::variable::store_branch_value`]).
fn assign_expr_to_local(
    ctx: &mut LoweringContext,
    expr: &Expression,
    target_local: crate::mir::Local,
) -> Result<(), LoweringError> {
    super::variable::store_branch_value(ctx, target_local, expr, expr.span)
}

/// Lower `stmt`, the statement ending a match arm, its value stored into
/// `target_local`. Written after a `return`, `break` or `continue`, it lands
/// in a block nothing reaches, as any statement there does
/// ([`LoweringContext::leave_terminated_block`]).
pub fn lower_to_local(
    ctx: &mut LoweringContext,
    stmt: &Statement,
    target_local: crate::mir::Local,
    result_ty: &Type,
) -> Result<(), LoweringError> {
    ctx.leave_terminated_block();
    if matches!(result_ty.kind, TypeKind::Void) {
        lower_statement(ctx, stmt)?;
        return Ok(());
    }

    match &stmt.node {
        StatementKind::Expression(expr) => assign_expr_to_local(ctx, expr, target_local)?,
        StatementKind::Block(stmts) => {
            ctx.push_scope();
            let last_meaningful_idx = stmts
                .iter()
                .enumerate()
                .rev()
                .find(|(_, s)| !matches!(&s.node, StatementKind::Block(inner) if inner.is_empty()))
                .map(|(i, _)| i);

            for (i, s) in stmts.iter().enumerate() {
                if Some(i) == last_meaningful_idx {
                    lower_to_local(ctx, s, target_local, result_ty)?;
                } else {
                    lower_statement(ctx, s)?;
                }
            }
            ctx.pop_scope(stmt.span);
        }
        // An `if` with an `else` ending a match arm yields the value of the
        // branch that runs, as one ending a function body does.
        StatementKind::If(cond, then_stmt, else_stmt @ Some(_), if_type) => {
            let parts = IfTail {
                cond,
                then_stmt,
                else_stmt: else_stmt.as_deref(),
                if_type,
                span: stmt.span,
            };
            lower_if_tail(ctx, parts, &mut |ctx, branch| {
                lower_to_local(ctx, branch, target_local, result_ty)
            })?;
        }
        _ => lower_statement(ctx, stmt)?,
    }
    Ok(())
}

/// Lower `expr`, a body's implicitly returned value, into the return place `_0`.
fn lower_return_expression(
    ctx: &mut LoweringContext,
    expr: &Expression,
    ret_ty: &Type,
) -> Result<(), LoweringError> {
    // A payload binding returned hands the caller the reference of the
    // optional it was matched out of, as storing it would.
    if super::variable::store_hands_over_payload(ctx, expr) {
        super::variable::store_handed_payload(ctx, crate::mir::Local(0), expr, expr.span)?;
        return super::variable::release_consumed_binding(ctx, expr, expr.span);
    }
    // Read through the instantiation substitution: a body lowered for
    // `Container<String>` returns `String` where the type checker
    // recorded `T`. Read raw, the two spellings never match, so the
    // value takes a detour through a temp that is retained for the read
    // and released after it, leaving the returned value with no holder.
    let expr_ty = ctx.recorded_type(expr.id);
    let types_match = expr_ty
        .as_ref()
        .map(|t| {
            let em = MirType::from_type_kind(&t.kind);
            let rm = MirType::from_type_kind(&ret_ty.kind);
            // Exact match OR structurally-equivalent outer type.  The latter
            // handles generic collection returns where element types differ
            // (e.g. MirType::List(Generic) vs MirType::List(Custom("T"))):
            // both sides are compatible pointer-sized values, so DPS is safe.
            em == rm || mir_types_structurally_match(&em, &rm)
        })
        .unwrap_or(false);

    if types_match {
        // DPS: write directly to _0 to avoid a temp that would leak.
        lower_expression(ctx, expr, Some(Place::new(crate::mir::Local(0))))?;
    } else {
        let watermark = ctx.body.local_decls.len();
        let operand = lower_expression(ctx, expr, None)?;
        let op_ty = operand_value_type(ctx, &operand);
        // A tail of no value — a `match` or `if` every path of which returns —
        // is reached by no path, and has nothing to return.
        if matches!(op_ty.kind, TypeKind::Void) {
            return Ok(());
        }
        let rvalue = coerce_rvalue_in(ctx, operand.clone(), &op_ty, ret_ty, expr.span);
        ctx.push_statement(crate::mir::Statement {
            kind: MirStatementKind::Assign(Place::new(crate::mir::Local(0)), rvalue),
            span: expr.span,
        });
        release_coerced_source(ctx, &operand, &op_ty, ret_ty, watermark, expr.span);
    }
    Ok(())
}

/// Lowers the function or closure body `body`, its final expression
/// assigned to `_0`, and refuses it when an operand the type checker holds
/// in it was not read where it is evaluated
/// ([`super::sequencing::check_every_hold_lowered`]). Every read a call
/// marked ended where it handed the binding over has been taken by the
/// site consuming it by then ([`super::variable::ConsumedRead::Ended`]).
pub fn lower_body_as_return(
    ctx: &mut LoweringContext,
    body: &Statement,
    ret_ty: &Type,
) -> Result<(), LoweringError> {
    lower_as_return(ctx, body, ret_ty)?;
    debug_assert!(
        !(ctx.consumed_reads.values())
            .any(|read| matches!(read, super::variable::ConsumedRead::Ended)),
        "a call ended a consumed read that no site consuming it took"
    );
    super::sequencing::check_every_hold_lowered(ctx, body)
}

/// Recursively lowers statements to assign the final expression to `_0` (return place).
///
/// A last statement written after a `return`, `break` or `continue` lands in
/// a block nothing reaches, as any statement there does
/// ([`LoweringContext::leave_terminated_block`]): lowered into the ended
/// block, it would run before the terminator and replace it with its own.
pub fn lower_as_return(
    ctx: &mut LoweringContext,
    stmt: &Statement,
    ret_ty: &Type,
) -> Result<(), LoweringError> {
    ctx.leave_terminated_block();
    if matches!(ret_ty.kind, TypeKind::Void) {
        lower_statement(ctx, stmt)?;
        return Ok(());
    }

    match &stmt.node {
        StatementKind::Expression(expr) => lower_return_expression(ctx, expr, ret_ty)?,
        StatementKind::Block(stmts) => {
            ctx.push_scope();

            // Find the index of the last non-empty statement for return value
            // (skip trailing empty blocks which can be created by trailing whitespace)
            let last_meaningful_idx = stmts
                .iter()
                .enumerate()
                .rev()
                .find(|(_, s)| !matches!(&s.node, StatementKind::Block(inner) if inner.is_empty()))
                .map(|(i, _)| i);

            for (i, s) in stmts.iter().enumerate() {
                if Some(i) == last_meaningful_idx {
                    lower_as_return(ctx, s, ret_ty)?;
                } else {
                    lower_statement(ctx, s)?;
                }
            }
            ctx.pop_scope(stmt.span);
        }
        StatementKind::If(cond, then_stmt, else_stmt, if_type) => {
            let parts = IfTail {
                cond,
                then_stmt,
                else_stmt: else_stmt.as_deref(),
                if_type,
                span: stmt.span,
            };
            lower_if_tail(ctx, parts, &mut |ctx, branch| {
                lower_as_return(ctx, branch, ret_ty)
            })?;
        }
        _ => lower_statement(ctx, stmt)?,
    }
    Ok(())
}

/// The parts of an `if` statement whose branches each yield the value of the
/// construct it ends: a function body, or a match arm.
struct IfTail<'a> {
    cond: &'a Expression,
    then_stmt: &'a Statement,
    else_stmt: Option<&'a Statement>,
    if_type: &'a crate::ast::statement::IfStatementType,
    span: Span,
}

/// Lower an `if` that ends a construct yielding a value: its condition, a
/// switch to its branches, each lowered by `lower_branch` into the place the
/// value goes, and the join both continue at.
fn lower_if_tail(
    ctx: &mut LoweringContext,
    tail: IfTail<'_>,
    lower_branch: &mut dyn FnMut(&mut LoweringContext, &Statement) -> Result<(), LoweringError>,
) -> Result<(), LoweringError> {
    let IfTail {
        cond,
        then_stmt,
        else_stmt,
        if_type,
        span,
    } = tail;
    let cond_op = lower_tail_condition(ctx, cond, span)?;
    let then_bb = ctx.new_basic_block();
    let else_bb = ctx.new_basic_block();
    let join_bb = ctx.new_basic_block();
    let taken = match if_type {
        crate::ast::statement::IfStatementType::If => 1,
        crate::ast::statement::IfStatementType::Unless => 0,
    };
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: cond_op,
            targets: vec![(Discriminant::from(taken), then_bb)],
            otherwise: else_bb,
        },
        span,
    ));
    lower_tail_branch(ctx, then_bb, Some(then_stmt), join_bb, span, lower_branch)?;
    lower_tail_branch(ctx, else_bb, else_stmt, join_bb, span, lower_branch)?;
    ctx.set_current_block(join_bb);
    Ok(())
}

/// The condition of a tail `if`, as a bool: an optional condition is true
/// when it holds a value.
fn lower_tail_condition(
    ctx: &mut LoweringContext,
    cond: &Expression,
    span: Span,
) -> Result<Operand, LoweringError> {
    let cond_op = lower_expression(ctx, cond, None)?;
    let Some(TypeKind::Option(inner_ty)) = ctx.type_checker.get_type(cond.id).map(|t| &t.kind)
    else {
        return Ok(cond_op);
    };
    let none_val = Operand::Constant(Box::new(crate::mir::Constant {
        span,
        ty: inner_ty.as_ref().clone(),
        literal: crate::ast::literal::Literal::None,
    }));
    let temp = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    ctx.push_statement(crate::mir::Statement {
        kind: MirStatementKind::Assign(
            Place::new(temp),
            Rvalue::BinaryOp(crate::mir::BinOp::Ne, Box::new(cond_op), Box::new(none_val)),
        ),
        span,
    });
    Ok(Operand::Copy(Place::new(temp)))
}

/// Lower `branch`, when there is one, in `block` by `lower_branch`, and go on
/// to `join` unless it left already.
fn lower_tail_branch(
    ctx: &mut LoweringContext,
    block: crate::mir::BasicBlock,
    branch: Option<&Statement>,
    join: crate::mir::BasicBlock,
    span: Span,
    lower_branch: &mut dyn FnMut(&mut LoweringContext, &Statement) -> Result<(), LoweringError>,
) -> Result<(), LoweringError> {
    ctx.set_current_block(block);
    if let Some(branch) = branch {
        lower_branch(ctx, branch)?;
    }
    if ctx.body.basic_blocks[ctx.current_block.0]
        .terminator
        .is_none()
    {
        ctx.set_terminator(Terminator::new(TerminatorKind::Goto { target: join }, span));
    }
    Ok(())
}

/// Adjust math intrinsic return type for GPU kernels.
///
/// In GPU kernel execution, math intrinsics that take f32 arguments must produce
/// f32 results, not f64. This prevents buffer width mismatches (e.g., sqrt on
/// f32 input must emit f32 WGSL, not f64, to avoid zeros on Metal).
///
/// # Arguments
///
/// * `ctx` - The lowering context with execution model and type checker
/// * `args` - AST expressions for the intrinsic arguments
/// * `declared` - The declared return type from type checking
/// * `span` - Source span for error reporting
///
/// # Returns
///
/// The adjusted return type: f32 when in a GpuKernel and *any* argument is f32,
/// else the declared type. Multi-argument intrinsics (clamp/mix/smoothstep/
/// atan2/step) may carry the f32 witness in any position, so all args are
/// scanned rather than just the first.
pub fn gpu_math_return_type(
    ctx: &LoweringContext,
    args: &[Expression],
    declared: Type,
    span: Span,
) -> Type {
    if ctx.body.execution_model == ExecutionModel::GpuKernel && !args.is_empty() {
        for arg_expr in args {
            if let Some(arg_ty) = ctx.type_checker.get_type(arg_expr.id) {
                if arg_ty.kind == TypeKind::F32 {
                    return Type::new(TypeKind::F32, span);
                }
            }
        }
    }
    declared
}

/// The type an argument expression carries, read from the type checker rather
/// than from the operand's place.
///
/// `Operand::ty` answers for a place's base local and ignores its projections,
/// so an argument spelled `o.amount` reports the struct's type instead of the
/// field's. A temp declared at that type is reference-counted as a pointer when
/// it holds a plain integer, and given a pointer-width slot when it holds a
/// float. The checked type of the expression is already recorded, so read that
/// and resolve `Self` against the enclosing class.
///
/// The base-local type is still the answer when nothing was recorded, which
/// keeps an expression the type checker never saw lowering exactly as before.
pub(super) fn resolve_arg_type(
    ctx: &LoweringContext,
    arg_expr: &Expression,
    arg_op: &Operand,
) -> Type {
    ctx.recorded_type(arg_expr.id)
        .map(|ty| ctx.resolve_self_in(&ty))
        .unwrap_or_else(|| arg_op.ty(&ctx.body).clone())
}

/// The index `operand` of `index_expr`, converted to `int` when the program
/// wrote it at a narrower integer type, which the checker admits only where an
/// `int` holds every value of it. A collection is indexed at `int`.
pub(crate) fn index_at_int(
    ctx: &mut LoweringContext,
    operand: Operand,
    index_expr: &crate::ast::expression::Expression,
) -> Operand {
    let Some(written) = ctx.recorded_type(index_expr.id) else {
        return operand;
    };
    let narrower_integer = !matches!(written.kind, TypeKind::Int)
        && crate::ast::types::holds_every_value_of(&TypeKind::Int, &written.kind);
    // A GPU holds an `int` as an `i32`, so an `i32` index there needs nothing.
    let already_int_on_device = ctx.body.is_gpu() && matches!(written.kind, TypeKind::I32);
    if !narrower_integer || already_int_on_device {
        return operand;
    }
    let target = Type::new(TypeKind::Int, index_expr.span);
    let converted = ctx.push_temp(target.clone(), index_expr.span);
    ctx.push_statement(crate::mir::Statement {
        kind: crate::mir::StatementKind::Assign(
            crate::mir::Place::new(converted),
            crate::mir::Rvalue::Cast(Box::new(operand), target),
        ),
        span: index_expr.span,
    });
    Operand::Copy(crate::mir::Place::new(converted))
}
