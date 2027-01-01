// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Renders type expressions back to Miri source syntax.
//!
//! [`TypeKind`]'s own `Display` is the compiler's internal rendering: it spells
//! a list as `List(int)`, which MIR text and the symbol tables read. Source
//! syntax is different — `[int]` — so types are rendered here rather than
//! through `Display`.
//!
//! Some kinds never come from the parser. `Meta` and `Identifier` are built
//! by later phases and have no source spelling; `Meta` renders as the type it
//! wraps, which is the closest faithful source form. `Linear` is built from a
//! written `Linear<T>` and renders as that.
//!
//! [`type_text`] is the one spelling of a type a reader is shown: every
//! diagnostic and every repair that names a type spells it here, so a type
//! copied out of a message parses back to the type the message meant.
//!
//! A built-in collection has two spellings, its class name — `List<T>`,
//! `Map<K, V>`, `Set<T>`, `Array<T, N>`, `Tuple<A, B>` — and the sugar `[T]`,
//! `{K: V}`, `{T}`, `[T; N]`, `(A, B)`. The tree keeps neither, so a rendering
//! that can read the source writes back the one the author used, and a
//! rendering from the tree alone writes the sugar. The type checker names a
//! collection by its class; that rendering is written in the sugar too, so a
//! reader is shown one type one way whichever of the two it came from.

use crate::ast::expression::Expression;
use crate::ast::type_arguments::{argument_type, TypeArgKind, TypeArgument};
use crate::ast::types::{
    is_open_argument, parameter_written_as, BuiltinCollectionKind, FunctionTypeData, Type,
    TypeKind, LINEAR_TYPE_NAME, TUPLE_TYPE_NAME, VALUE_GENERIC_MARKER,
};
use crate::error::syntax::Span;

use super::expression::expression as format_expression;
use super::helpers::parameter_list;
use super::sink::Sink;

/// The absent value, as a program writes it.
const NONE_LITERAL: &str = "None";

/// `kind` as a program writes it, rendered from the tree alone: the spelling
/// a diagnostic or a repair shows a reader, and one that parses back to the
/// same type. A collection is written in its sugar, a function type as its
/// parameters' types and its result (`fn(int) int`), a type parameter by the
/// name it is written with, and a type a module keeps private by the name its
/// declaration writes.
pub fn type_text(kind: &TypeKind) -> String {
    let mut sink = Sink::spelling_a_type();
    type_kind(&mut sink, kind);
    sink.finish().0
}

/// Render a type written at `span`, appending `?` when the type expression was
/// written nullable.
pub fn type_expression(sink: &mut Sink, ty: &Type, is_nullable: bool, span: Span) {
    if is_nullable && needs_grouping_to_be_optional(&ty.kind) {
        return optional(sink, &ty.kind);
    }
    match written_class_name(sink, &ty.kind, span) {
        Some((name, arguments)) => angled(sink, name, &arguments),
        None => type_kind(sink, &ty.kind),
    }
    if is_nullable {
        sink.emit("?");
    }
}

/// Whether `T?` written after `kind` would mark a part of it rather than the
/// whole: a function type's result, or a type set's last member.
fn needs_grouping_to_be_optional(kind: &TypeKind) -> bool {
    matches!(kind, TypeKind::Function(_) | TypeKind::OneOf(_))
}

/// `T?`, grouped as `(T)?` where the mark would otherwise bind to a part of
/// `T` (see [`needs_grouping_to_be_optional`]).
fn optional(sink: &mut Sink, inner: &TypeKind) {
    // A bare `None` names no payload, and is typed as an optional of nothing
    // until a use of it does. A reader is shown the value, never that type.
    if sink.spells_a_type() && matches!(inner, TypeKind::Void) {
        return sink.emit(NONE_LITERAL);
    }
    let grouped = needs_grouping_to_be_optional(inner);
    if grouped {
        sink.emit("(");
    }
    type_kind(sink, inner);
    if grouped {
        sink.emit(")");
    }
    sink.emit("?");
}

/// The class name and type arguments of a collection type the source at
/// `span` spells by its class name rather than in sugar.
///
/// The parser records a collection written by name at the name, and one
/// written in sugar at no position at all, so the source answers only for the
/// first. The name is compared as a whole word: the choice is between two
/// spellings of the same tree, never a reading of the type from the text.
fn written_class_name<'a>(
    sink: &Sink,
    kind: &'a TypeKind,
    span: Span,
) -> Option<(&'static str, Vec<&'a TypeArgument>)> {
    let (name, arguments) = class_spelling(kind)?;
    let written = sink.source_text(span)?;
    let rest = written.strip_prefix(name)?;
    let continues_the_word = rest
        .chars()
        .next()
        .is_some_and(|next| next.is_alphanumeric() || next == '_');
    (!continues_the_word).then_some((name, arguments))
}

/// The class name a collection type can be written with, and the type
/// arguments that spelling carries.
fn class_spelling(kind: &TypeKind) -> Option<(&'static str, Vec<&TypeArgument>)> {
    match kind {
        TypeKind::List(inner) => Some((BuiltinCollectionKind::List.name(), vec![inner])),
        TypeKind::Set(inner) => Some((BuiltinCollectionKind::Set.name(), vec![inner])),
        TypeKind::Map(key, value) => Some((BuiltinCollectionKind::Map.name(), vec![key, value])),
        TypeKind::Array(inner, size) => {
            Some((BuiltinCollectionKind::Array.name(), vec![inner, size]))
        }
        TypeKind::Tuple(members) if !members.is_empty() => {
            Some((TUPLE_TYPE_NAME, members.iter().collect()))
        }
        TypeKind::Tuple(_)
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
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Identifier
        | TypeKind::Error
        | TypeKind::Result(..)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(..)
        | TypeKind::OneOf(_)
        | TypeKind::Custom(..)
        | TypeKind::Option(_)
        | TypeKind::Meta(_)
        | TypeKind::Linear(_) => None,
    }
}

/// Render a type kind in source syntax.
pub fn type_kind(sink: &mut Sink, kind: &TypeKind) {
    match kind {
        // Scalar spellings live with the type definitions, the one sanctioned
        // home for them; rendering them from there keeps a single spelling.
        TypeKind::Int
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
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Identifier
        | TypeKind::Error => sink.emit(&kind.to_string()),
        TypeKind::List(inner) => bracketed(sink, inner),
        TypeKind::Array(inner, size) => sized_array(sink, inner, size),
        TypeKind::Map(key, value) => map(sink, key, value),
        TypeKind::Set(inner) => braced(sink, inner),
        TypeKind::Tuple(members) => tuple(sink, members),
        TypeKind::OneOf(members) => one_of(sink, members),
        TypeKind::Result(ok, err) => angled(sink, "Result", &[ok.as_ref(), err.as_ref()]),
        TypeKind::Future(inner) => angled(sink, "Future", &[inner.as_ref()]),
        TypeKind::Function(data) => function_type(sink, data),
        // A parameter's bounds belong to its declaration, not to a type that
        // names it.
        TypeKind::Generic(name, _) => sink.emit(parameter_written_as(name)),
        TypeKind::Custom(name, arguments) => custom(sink, name, arguments.as_deref()),
        TypeKind::Option(inner) => optional(sink, &inner.kind),
        TypeKind::Linear(inner) => {
            sink.emit(LINEAR_TYPE_NAME);
            sink.emit("<");
            type_kind(sink, &inner.kind);
            sink.emit(">");
        }
        // Built after parsing and never written in source: render what it wraps.
        TypeKind::Meta(inner) => type_kind(sink, &inner.kind),
    }
}

/// `[T]`
fn bracketed(sink: &mut Sink, inner: &TypeArgument) {
    sink.emit("[");
    type_argument(sink, inner);
    sink.emit("]");
}

/// `{T}`
fn braced(sink: &mut Sink, inner: &TypeArgument) {
    sink.emit("{");
    type_argument(sink, inner);
    sink.emit("}");
}

/// `[T; N]`
fn sized_array(sink: &mut Sink, inner: &TypeArgument, size: &TypeArgument) {
    sink.emit("[");
    type_argument(sink, inner);
    sink.emit("; ");
    type_argument(sink, size);
    sink.emit("]");
}

/// `{K: V}`
fn map(sink: &mut Sink, key: &TypeArgument, value: &TypeArgument) {
    sink.emit("{");
    type_argument(sink, key);
    sink.emit(": ");
    type_argument(sink, value);
    sink.emit("}");
}

/// `(A, B)`, and `(A,)` for one member, which without its comma would be `A`
/// in grouping parentheses.
fn tuple(sink: &mut Sink, members: &[TypeArgument]) {
    sink.emit("(");
    for (index, member) in members.iter().enumerate() {
        if index > 0 {
            sink.emit(", ");
        }
        type_argument(sink, member);
    }
    if members.len() == 1 {
        sink.emit(",");
    }
    sink.emit(")");
}

/// `A or B or C`
fn one_of(sink: &mut Sink, members: &[TypeArgument]) {
    for (index, member) in members.iter().enumerate() {
        if index > 0 {
            sink.emit(" or ");
        }
        type_argument(sink, member);
    }
}

/// `Name<A, B>`
fn angled(sink: &mut Sink, name: &str, arguments: &[&TypeArgument]) {
    sink.emit(name);
    sink.emit("<");
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            sink.emit(", ");
        }
        type_argument(sink, argument);
    }
    sink.emit(">");
}

/// `fn(x int) float`, or `fn(int) float` when the sink spells a type.
fn function_type(sink: &mut Sink, data: &FunctionTypeData) {
    sink.emit("fn");
    generic_arguments(sink, data.generics.as_deref());
    if sink.spells_a_type() {
        parameter_types(sink, data);
    } else {
        parameter_list(sink, &data.params);
    }
    if let Some(return_type) = &data.return_type {
        sink.emit(" ");
        format_expression(sink, return_type, 0);
    }
}

/// `(out int, float)`: each parameter of a function type as the type it takes,
/// with the `out` that changes how it is passed.
fn parameter_types(sink: &mut Sink, data: &FunctionTypeData) {
    sink.emit("(");
    for (index, parameter) in data.params.iter().enumerate() {
        if index > 0 {
            sink.emit(", ");
        }
        if parameter.is_out {
            sink.emit("out ");
        }
        format_expression(sink, &parameter.typ, 0);
    }
    sink.emit(")");
}

/// `Name` or `Name<A, B>`, or the sugar when `Name` is a built-in collection.
///
/// A value generic's marker stands for the value it wraps, and a type another
/// module keeps private is registered under an identity no reader wrote; each
/// is written as the reader knows it.
fn custom(sink: &mut Sink, name: &str, arguments: Option<&[TypeArgument]>) {
    if let (VALUE_GENERIC_MARKER, Some([value])) = (name, arguments) {
        return type_argument(sink, value);
    }
    let name = crate::ast::type_identity::source_name(name);
    let collection = BuiltinCollectionKind::from_name(name);
    if let (Some(collection), Some(arguments)) = (collection, arguments) {
        if collection_sugar(sink, collection, arguments) {
            return;
        }
    }
    sink.emit(name);
    type_arguments(sink, arguments);
}

/// Render a collection the type checker named by its class in the sugar, when
/// its arguments are the ones that sugar has room for. Answers whether it did.
fn collection_sugar(
    sink: &mut Sink,
    collection: BuiltinCollectionKind,
    arguments: &[TypeArgument],
) -> bool {
    match (collection, arguments) {
        (BuiltinCollectionKind::List, [inner]) => bracketed(sink, inner),
        (BuiltinCollectionKind::Set, [inner]) => braced(sink, inner),
        (BuiltinCollectionKind::Map, [key, value]) => map(sink, key, value),
        // An array literal with no elements names no element type: a reader is
        // shown the literal, not a parameter nothing declares.
        (BuiltinCollectionKind::Array, [inner, _])
            if sink.spells_a_type() && is_open_argument_type(inner) =>
        {
            sink.emit("[]")
        }
        (BuiltinCollectionKind::Array, [inner, size]) => sized_array(sink, inner, size),
        (
            BuiltinCollectionKind::List
            | BuiltinCollectionKind::Set
            | BuiltinCollectionKind::Map
            | BuiltinCollectionKind::Array,
            _,
        ) => return false,
    }
    true
}

/// Whether `argument` is a type a value left open (see [`is_open_argument`]).
fn is_open_argument_type(argument: &TypeArgument) -> bool {
    matches!(
        argument_type(argument).map(|ty| &ty.kind),
        Some(TypeKind::Generic(name, _)) if is_open_argument(name)
    )
}

/// `<A, B>`, or nothing when there are no arguments.
pub fn generic_arguments(sink: &mut Sink, arguments: Option<&[Expression]>) {
    let Some(arguments) = arguments else {
        return;
    };
    if arguments.is_empty() {
        return;
    }
    sink.emit("<");
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            sink.emit(", ");
        }
        format_expression(sink, argument, 0);
    }
    sink.emit(">");
}

/// `<A, B>` for a type's arguments, or nothing when there are none.
fn type_arguments(sink: &mut Sink, arguments: Option<&[TypeArgument]>) {
    let Some(arguments) = arguments.filter(|arguments| !arguments.is_empty()) else {
        return;
    };
    sink.emit("<");
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            sink.emit(", ");
        }
        type_argument(sink, argument);
    }
    sink.emit(">");
}

/// One type argument: a type as written, or a value as the expression it was
/// written as.
fn type_argument(sink: &mut Sink, argument: &TypeArgument) {
    match &argument.node {
        TypeArgKind::Type(ty, nullable) => type_expression(sink, ty, *nullable, argument.span),
        TypeArgKind::Value(value) => format_expression(sink, &value.expression(argument.span), 0),
    }
}
