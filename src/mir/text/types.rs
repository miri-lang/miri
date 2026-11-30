// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a type.
//!
//! ```text
//! type   := int | i8 | … | u128 | float | f16 | f32 | f64 | string | bool
//!         | identifier | rawptr | void | error
//!         | '[' arg ']'              a list        | '[' arg ';' arg ']'   an array
//!         | '{' arg ':' arg '}'      a map         | '{' arg '}'           a set
//!         | '(' args ')'             a tuple, one slot written `(arg,)`
//!         | result<arg, arg> | future<arg> | oneof<args>
//!         | meta<type> | option<type> | linear<type>
//!         | fn '(' params ')' ['->' typed]
//!         | '\'' name ['(' bound, … ')']       a generic parameter
//!         | name ['<' args '>']                 a named type, `<>` kept
//! arg    := typed | '#' value                   a type, or a value generic's value
//! typed  := type ['?']                          `?`: written with a nullable mark
//! value  := integer | name | '(' value op value ')'      op: + - * / %
//! param  := [out] [gpu | host] name ':' typed
//! bound  := none | is | extends | implements | includes, then a type
//! name   := a bare word that is no keyword above, or a quoted string
//! ```
//!
//! A structural type has a spelling of its own (`[T]`, `{K: V}`), never a
//! name, so a named type that happens to share a builtin's name (`List`)
//! reads back as the named type it was. A type the form cannot carry yet —
//! a function type with generics, a guard or a default, a value generic past
//! the integer range — is reported as [`Unprintable`] rather than printed
//! lossily.

use crate::ast::bounds::{Bound, Bounds};
use crate::ast::common::Parameter;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::BindingResidency;
use crate::ast::type_arguments::{ArithOp, TypeArgKind, TypeArgument, ValueArg};
use crate::ast::types::{FunctionTypeData, Type, TypeDeclarationKind, TypeKind};
use crate::ast::IdNode;
use crate::error::syntax::Span;

use super::lexer::{Cursor, Token};
use super::ParseError;

/// A type the text form cannot carry yet, with what about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unprintable(pub String);

/// The scalar and special types, by the word that spells each.
const WORDS: [(&str, TypeKind); 20] = [
    ("int", TypeKind::Int),
    ("i8", TypeKind::I8),
    ("i16", TypeKind::I16),
    ("i32", TypeKind::I32),
    ("i64", TypeKind::I64),
    ("i128", TypeKind::I128),
    ("u8", TypeKind::U8),
    ("u16", TypeKind::U16),
    ("u32", TypeKind::U32),
    ("u64", TypeKind::U64),
    ("u128", TypeKind::U128),
    ("float", TypeKind::Float),
    ("f16", TypeKind::F16),
    ("f32", TypeKind::F32),
    ("f64", TypeKind::F64),
    ("string", TypeKind::String),
    ("bool", TypeKind::Boolean),
    ("identifier", TypeKind::Identifier),
    ("rawptr", TypeKind::RawPtr),
    ("void", TypeKind::Void),
];

/// The words the grammar reads as itself, so a name spelled like one is
/// written quoted.
const KEYWORDS: [&str; 20] = [
    "generic",
    "qualified",
    "error",
    "result",
    "future",
    "oneof",
    "meta",
    "option",
    "linear",
    "fn",
    "out",
    "gpu",
    "host",
    "none",
    "is",
    "extends",
    "implements",
    "includes",
    "true",
    "false",
];

/// The bound kinds, by the word that spells each.
const BOUND_KINDS: [(&str, TypeDeclarationKind); 5] = [
    ("none", TypeDeclarationKind::None),
    ("is", TypeDeclarationKind::Is),
    ("extends", TypeDeclarationKind::Extends),
    ("implements", TypeDeclarationKind::Implements),
    ("includes", TypeDeclarationKind::Includes),
];

/// The arithmetic a value argument is written with, by its symbol.
const OPERATORS: [(&str, ArithOp); 5] = [
    ("+", ArithOp::Add),
    ("-", ArithOp::Sub),
    ("*", ArithOp::Mul),
    ("/", ArithOp::Div),
    ("%", ArithOp::Mod),
];

/// `ty` in the text form.
pub fn print_type(ty: &Type) -> Result<String, Unprintable> {
    let mut out = String::new();
    write_type(&mut out, ty)?;
    Ok(out)
}

/// The type `text` spells, read whole.
pub fn parse_type(text: &str) -> Result<Type, ParseError> {
    let mut cursor = Cursor::new(text)?;
    let ty = read_type(&mut cursor)?;
    if !cursor.is_done() {
        return Err(cursor.error("expected the end of the type"));
    }
    Ok(ty)
}

/// `ty` with every span in it empty, as a parsed type holds them.
pub fn without_spans(ty: &Type) -> Type {
    Type::new(kind_without_spans(&ty.kind), Span::default())
}

fn kind_without_spans(kind: &TypeKind) -> TypeKind {
    let arg = |a: &TypeArgument| Box::new(argument_without_spans(a));
    let args = |list: &[TypeArgument]| list.iter().map(argument_without_spans).collect();
    let boxed = |t: &Type| Box::new(without_spans(t));
    match kind {
        TypeKind::List(a) => TypeKind::List(arg(a)),
        TypeKind::Set(a) => TypeKind::Set(arg(a)),
        TypeKind::Future(a) => TypeKind::Future(arg(a)),
        TypeKind::Array(a, b) => TypeKind::Array(arg(a), arg(b)),
        TypeKind::Map(a, b) => TypeKind::Map(arg(a), arg(b)),
        TypeKind::Result(a, b) => TypeKind::Result(arg(a), arg(b)),
        TypeKind::Tuple(list) => TypeKind::Tuple(args(list)),
        TypeKind::OneOf(list) => TypeKind::OneOf(args(list)),
        TypeKind::Custom(name, list) => TypeKind::Custom(name.clone(), list.as_deref().map(args)),
        TypeKind::Generic(name, bounds) => {
            TypeKind::Generic(name.clone(), bounds.map_types(without_spans))
        }
        TypeKind::Meta(t) => TypeKind::Meta(boxed(t)),
        TypeKind::Option(t) => TypeKind::Option(boxed(t)),
        TypeKind::Linear(t) => TypeKind::Linear(boxed(t)),
        TypeKind::Function(data) => TypeKind::Function(Box::new(function_without_spans(data))),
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
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void
        | TypeKind::Error => kind.clone(),
    }
}

fn argument_without_spans(arg: &TypeArgument) -> TypeArgument {
    let node = match &arg.node {
        TypeArgKind::Type(ty, marked) => TypeArgKind::Type(Box::new(without_spans(ty)), *marked),
        TypeArgKind::Value(value) => TypeArgKind::Value(value.clone()),
    };
    IdNode::new(0, node, Span::default())
}

fn function_without_spans(data: &FunctionTypeData) -> FunctionTypeData {
    let typed = |e: &Expression| {
        if let ExpressionKind::Type(ty, marked) = &e.node {
            type_expression(without_spans(ty), *marked)
        } else {
            e.clone()
        }
    };
    let generic = |g: &Expression| {
        if let ExpressionKind::GenericType(name, bounds, kind) = &g.node {
            let bounds = bounds.iter().map(typed).collect();
            let name = IdNode::new(0, name.node.clone(), Span::default());
            IdNode::new(
                0,
                ExpressionKind::GenericType(Box::new(name), bounds, *kind),
                Span::default(),
            )
        } else {
            typed(g)
        }
    };
    FunctionTypeData {
        generics: data
            .generics
            .as_ref()
            .map(|list| list.iter().map(generic).collect()),
        params: (data.params.iter())
            .map(|param| Parameter {
                name_span: Span::default(),
                typ: Box::new(typed(&param.typ)),
                ..param.clone()
            })
            .collect(),
        return_type: data.return_type.as_deref().map(|e| Box::new(typed(e))),
    }
}

/// The expression a function type holds a written type in.
fn type_expression(ty: Type, marked: bool) -> Expression {
    IdNode::new(
        0,
        ExpressionKind::Type(Box::new(ty), marked),
        Span::default(),
    )
}

pub(super) fn write_type(out: &mut String, ty: &Type) -> Result<(), Unprintable> {
    match &ty.kind {
        TypeKind::List(a) => write_wrapped(out, ("[", "]"), &[a]),
        TypeKind::Set(a) => write_wrapped(out, ("{", "}"), &[a]),
        TypeKind::Array(a, n) => {
            write_wrapped(out, ("[", ""), &[a])?;
            out.push_str("; ");
            write_wrapped(out, ("", "]"), &[n])
        }
        TypeKind::Map(k, v) => {
            write_wrapped(out, ("{", ""), &[k])?;
            out.push_str(": ");
            write_wrapped(out, ("", "}"), &[v])
        }
        TypeKind::Tuple(slots) => write_tuple(out, slots),
        TypeKind::Result(a, b) => write_wrapped(out, ("result<", ">"), &[a, b]),
        TypeKind::Future(a) => write_wrapped(out, ("future<", ">"), &[a]),
        TypeKind::OneOf(list) => {
            let list: Vec<&TypeArgument> = list.iter().collect();
            write_wrapped(out, ("oneof<", ">"), &list)
        }
        TypeKind::Meta(t) => write_inner(out, "meta", t),
        TypeKind::Option(t) => write_inner(out, "option", t),
        TypeKind::Linear(t) => write_inner(out, "linear", t),
        TypeKind::Function(data) => write_function(out, data),
        TypeKind::Generic(name, bounds) => write_generic(out, name, bounds),
        TypeKind::Custom(name, args) => write_custom(out, name, args.as_deref()),
        TypeKind::Error => {
            out.push_str("error");
            Ok(())
        }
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
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::Void => write_word(out, &ty.kind),
    }
}

/// A scalar or special type's word.
fn write_word(out: &mut String, kind: &TypeKind) -> Result<(), Unprintable> {
    let word = WORDS.iter().find(|(_, candidate)| candidate == kind);
    let (word, _) = word.ok_or_else(|| Unprintable(format!("no word for {kind:?}")))?;
    out.push_str(word);
    Ok(())
}

/// `args` comma-separated between `open` and `close`.
fn write_wrapped(
    out: &mut String,
    (open, close): (&str, &str),
    args: &[&TypeArgument],
) -> Result<(), Unprintable> {
    out.push_str(open);
    for (position, arg) in args.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_argument(out, arg)?;
    }
    out.push_str(close);
    Ok(())
}

fn write_tuple(out: &mut String, slots: &[TypeArgument]) -> Result<(), Unprintable> {
    let slots: Vec<&TypeArgument> = slots.iter().collect();
    write_wrapped(out, ("(", ""), &slots)?;
    out.push_str(if slots.len() == 1 { ",)" } else { ")" });
    Ok(())
}

fn write_inner(out: &mut String, word: &str, ty: &Type) -> Result<(), Unprintable> {
    out.push_str(word);
    out.push('<');
    write_type(out, ty)?;
    out.push('>');
    Ok(())
}

fn write_argument(out: &mut String, arg: &TypeArgument) -> Result<(), Unprintable> {
    match &arg.node {
        TypeArgKind::Type(ty, marked) => write_typed(out, ty, *marked),
        TypeArgKind::Value(value) => {
            out.push('#');
            write_value(out, value)
        }
    }
}

fn write_typed(out: &mut String, ty: &Type, marked: bool) -> Result<(), Unprintable> {
    write_type(out, ty)?;
    if marked {
        out.push('?');
    }
    Ok(())
}

fn write_value(out: &mut String, value: &ValueArg) -> Result<(), Unprintable> {
    match value {
        ValueArg::Int(n) => out.push_str(&n.to_string()),
        ValueArg::Name(name) => write_name(out, name),
        ValueArg::Binary(op, lhs, rhs) => {
            let symbol = (OPERATORS.iter())
                .find(|(_, candidate)| candidate == op)
                .map_or("+", |(symbol, _)| symbol);
            out.push('(');
            write_value(out, lhs)?;
            out.push_str(&format!(" {symbol} "));
            write_value(out, rhs)?;
            out.push(')');
        }
        ValueArg::OutOfRange { .. } => {
            return Err(Unprintable(
                "a value generic past the integer range".to_string(),
            ))
        }
    }
    Ok(())
}

fn write_function(out: &mut String, data: &FunctionTypeData) -> Result<(), Unprintable> {
    out.push_str("fn");
    if let Some(generics) = &data.generics {
        out.push('<');
        for (position, generic) in generics.iter().enumerate() {
            if position > 0 {
                out.push_str(", ");
            }
            write_generic_expression(out, generic)?;
        }
        out.push('>');
    }
    out.push('(');
    for (position, param) in data.params.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_parameter(out, param)?;
    }
    out.push(')');
    if let Some(returned) = &data.return_type {
        out.push_str(" -> ");
        write_type_expression(out, returned)?;
    }
    Ok(())
}

/// One generic a function type declares: a written type, or a parameter
/// with its bounds, `generic name kind [bound, …]`.
fn write_generic_expression(out: &mut String, generic: &Expression) -> Result<(), Unprintable> {
    let ExpressionKind::GenericType(name, bounds, kind) = &generic.node else {
        return write_type_expression(out, generic);
    };
    let ExpressionKind::Identifier(name, qualifier) = &name.node else {
        return Err(Unprintable(
            "a function type generic named by no identifier".to_string(),
        ));
    };
    out.push_str("generic ");
    write_name(out, name);
    if let Some(qualifier) = qualifier {
        out.push_str(" qualified ");
        write_name(out, qualifier);
    }
    let word = (BOUND_KINDS.iter())
        .find(|(_, k)| k == kind)
        .map_or("none", |(word, _)| word);
    out.push_str(&format!(" {word} ["));
    for (position, bound) in bounds.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_type_expression(out, bound)?;
    }
    out.push(']');
    Ok(())
}

fn write_parameter(out: &mut String, param: &Parameter) -> Result<(), Unprintable> {
    if param.guard.is_some() || param.default_value.is_some() {
        return Err(Unprintable(format!(
            "parameter `{}` of a function type has a guard or a default",
            param.name
        )));
    }
    if param.is_out {
        out.push_str("out ");
    }
    match param.residency {
        Some(BindingResidency::Gpu) => out.push_str("gpu "),
        Some(BindingResidency::Host) => out.push_str("host "),
        None => {}
    }
    write_name(out, &param.name);
    out.push_str(": ");
    write_type_expression(out, &param.typ)
}

fn write_type_expression(out: &mut String, written: &Expression) -> Result<(), Unprintable> {
    let ExpressionKind::Type(ty, marked) = &written.node else {
        return Err(Unprintable(
            "a function type whose parameter or result is no written type".to_string(),
        ));
    };
    write_typed(out, ty, *marked)
}

fn write_generic(out: &mut String, name: &str, bounds: &Bounds) -> Result<(), Unprintable> {
    out.push('\'');
    write_name(out, name);
    if bounds.is_empty() {
        return Ok(());
    }
    out.push('(');
    for (position, bound) in bounds.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        let word = (BOUND_KINDS.iter())
            .find(|(_, kind)| *kind == bound.kind)
            .map_or("none", |(word, _)| word);
        out.push_str(word);
        out.push(' ');
        write_type(out, &bound.ty)?;
    }
    out.push(')');
    Ok(())
}

fn write_custom(
    out: &mut String,
    name: &str,
    args: Option<&[TypeArgument]>,
) -> Result<(), Unprintable> {
    write_name(out, name);
    let Some(args) = args else {
        return Ok(());
    };
    let args: Vec<&TypeArgument> = args.iter().collect();
    write_wrapped(out, ("<", ">"), &args)
}

/// `name` bare when it reads back as itself, quoted otherwise.
fn write_name(out: &mut String, name: &str) {
    if is_bare_name(name) {
        out.push_str(name);
        return;
    }
    out.push('"');
    for c in name.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn is_bare_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts_well = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    starts_well
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
        && !WORDS.iter().any(|(word, _)| *word == name)
}

pub(super) fn read_type(cursor: &mut Cursor) -> Result<Type, ParseError> {
    let kind = match cursor.next()? {
        Token::Punct("[") => read_sequence(cursor)?,
        Token::Punct("{") => read_keyed(cursor)?,
        Token::Punct("(") => TypeKind::Tuple(read_arguments(cursor, ")")?),
        Token::Punct("'") => read_generic(cursor)?,
        Token::Quoted(name) => read_custom(cursor, name)?,
        Token::Word(word) => read_word(cursor, &word)?,
        _ => return Err(cursor.error_back("expected a type")),
    };
    Ok(Type::new(kind, Span::default()))
}

fn read_word(cursor: &mut Cursor, word: &str) -> Result<TypeKind, ParseError> {
    if let Some((_, kind)) = WORDS.iter().find(|(spelled, _)| *spelled == word) {
        return Ok(kind.clone());
    }
    let one = |cursor: &mut Cursor| -> Result<Box<TypeArgument>, ParseError> {
        let mut list = read_angled(cursor)?;
        let only = list.pop().filter(|_| list.is_empty());
        only.map(Box::new)
            .ok_or_else(|| cursor.error_back("expected one argument"))
    };
    Ok(match word {
        "error" => TypeKind::Error,
        "future" => TypeKind::Future(one(cursor)?),
        "result" => {
            let mut list = read_angled(cursor)?;
            let (Some(err), Some(ok), true) = (list.pop(), list.pop(), list.is_empty()) else {
                return Err(cursor.error_back("expected two arguments"));
            };
            TypeKind::Result(Box::new(ok), Box::new(err))
        }
        "oneof" => TypeKind::OneOf(read_angled(cursor)?),
        "meta" => TypeKind::Meta(Box::new(read_inner(cursor)?)),
        "option" => TypeKind::Option(Box::new(read_inner(cursor)?)),
        "linear" => TypeKind::Linear(Box::new(read_inner(cursor)?)),
        "fn" => TypeKind::Function(Box::new(read_function(cursor)?)),
        _ if KEYWORDS.contains(&word) => {
            return Err(cursor.error_back("a keyword is no type; quote a name spelled like one"))
        }
        name => read_custom(cursor, name.to_string())?,
    })
}

/// A list `[T]` or an array `[T; N]`, past its `[`.
fn read_sequence(cursor: &mut Cursor) -> Result<TypeKind, ParseError> {
    let element = Box::new(read_argument(cursor)?);
    if cursor.eat(";") {
        let size = Box::new(read_argument(cursor)?);
        cursor.require("]")?;
        return Ok(TypeKind::Array(element, size));
    }
    cursor.require("]")?;
    Ok(TypeKind::List(element))
}

/// A map `{K: V}` or a set `{T}`, past its `{`.
fn read_keyed(cursor: &mut Cursor) -> Result<TypeKind, ParseError> {
    let first = Box::new(read_argument(cursor)?);
    if cursor.eat(":") {
        let value = Box::new(read_argument(cursor)?);
        cursor.require("}")?;
        return Ok(TypeKind::Map(first, value));
    }
    cursor.require("}")?;
    Ok(TypeKind::Set(first))
}

/// `<args>`.
fn read_angled(cursor: &mut Cursor) -> Result<Vec<TypeArgument>, ParseError> {
    cursor.require("<")?;
    read_arguments(cursor, ">")
}

/// Comma-separated arguments up to and past `close`, a trailing comma
/// allowed.
fn read_arguments(cursor: &mut Cursor, close: &str) -> Result<Vec<TypeArgument>, ParseError> {
    let mut list = Vec::new();
    while !cursor.eat(close) {
        list.push(read_argument(cursor)?);
        if !cursor.eat(",") {
            cursor.require(close)?;
            break;
        }
    }
    Ok(list)
}

fn read_inner(cursor: &mut Cursor) -> Result<Type, ParseError> {
    cursor.require("<")?;
    let ty = read_type(cursor)?;
    cursor.require(">")?;
    Ok(ty)
}

fn read_argument(cursor: &mut Cursor) -> Result<TypeArgument, ParseError> {
    let node = if cursor.eat("#") {
        TypeArgKind::Value(read_value(cursor)?)
    } else {
        let ty = read_type(cursor)?;
        TypeArgKind::Type(Box::new(ty), cursor.eat("?"))
    };
    Ok(IdNode::new(0, node, Span::default()))
}

fn read_value(cursor: &mut Cursor) -> Result<ValueArg, ParseError> {
    match cursor.next()? {
        Token::Integer(n) => Ok(ValueArg::Int(n)),
        Token::Word(name) | Token::Quoted(name) => Ok(ValueArg::Name(name)),
        Token::Punct("(") => {
            let lhs = read_value(cursor)?;
            let op = if let Token::Punct(symbol) = cursor.next()? {
                OPERATORS.iter().find(|(s, _)| *s == symbol)
            } else {
                None
            };
            let Some((_, op)) = op else {
                return Err(cursor.error_back("expected one of `+ - * / %`"));
            };
            let rhs = read_value(cursor)?;
            cursor.require(")")?;
            Ok(ValueArg::Binary(*op, Box::new(lhs), Box::new(rhs)))
        }
        _ => Err(cursor.error_back("expected a value: an integer, a name or `(a op b)`")),
    }
}

fn read_function(cursor: &mut Cursor) -> Result<FunctionTypeData, ParseError> {
    let generics = if cursor.eat("<") {
        let mut generics = Vec::new();
        while !cursor.eat(">") {
            generics.push(read_generic_expression(cursor)?);
            if !cursor.eat(",") {
                cursor.require(">")?;
                break;
            }
        }
        Some(generics)
    } else {
        None
    };
    cursor.require("(")?;
    let mut params = Vec::new();
    while !cursor.eat(")") {
        params.push(read_parameter(cursor)?);
        if !cursor.eat(",") {
            cursor.require(")")?;
            break;
        }
    }
    let return_type = if cursor.eat("->") {
        Some(Box::new(read_type_expression(cursor)?))
    } else {
        None
    };
    Ok(FunctionTypeData {
        generics,
        params,
        return_type,
    })
}

fn read_generic_expression(cursor: &mut Cursor) -> Result<Expression, ParseError> {
    if !cursor.eat_word("generic") {
        return read_type_expression(cursor);
    }
    let name = read_name(cursor)?;
    let qualifier = if cursor.eat_word("qualified") {
        Some(read_name(cursor)?)
    } else {
        None
    };
    let found = if let Token::Word(word) = cursor.next()? {
        BOUND_KINDS
            .iter()
            .find(|(w, _)| *w == word)
            .map(|(_, k)| *k)
    } else {
        None
    };
    let kind = found.ok_or_else(|| cursor.error_back("expected a bound kind"))?;
    cursor.require("[")?;
    let mut bounds = Vec::new();
    while !cursor.eat("]") {
        bounds.push(read_type_expression(cursor)?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    let name = IdNode::new(
        0,
        ExpressionKind::Identifier(name, qualifier),
        Span::default(),
    );
    let generic = ExpressionKind::GenericType(Box::new(name), bounds, kind);
    Ok(IdNode::new(0, generic, Span::default()))
}

fn read_parameter(cursor: &mut Cursor) -> Result<Parameter, ParseError> {
    let is_out = eat_word(cursor, "out");
    let residency = if eat_word(cursor, "gpu") {
        Some(BindingResidency::Gpu)
    } else if eat_word(cursor, "host") {
        Some(BindingResidency::Host)
    } else {
        None
    };
    let name = read_name(cursor)?;
    cursor.require(":")?;
    Ok(Parameter {
        name,
        name_span: Span::default(),
        typ: Box::new(read_type_expression(cursor)?),
        guard: None,
        default_value: None,
        is_out,
        residency,
    })
}

fn read_type_expression(cursor: &mut Cursor) -> Result<Expression, ParseError> {
    let ty = read_type(cursor)?;
    Ok(type_expression(ty, cursor.eat("?")))
}

fn read_generic(cursor: &mut Cursor) -> Result<TypeKind, ParseError> {
    let name = read_name(cursor)?;
    let mut bounds = Vec::new();
    if cursor.eat("(") {
        loop {
            let kind = if let Token::Word(word) = cursor.next()? {
                BOUND_KINDS.iter().find(|(w, _)| *w == word)
            } else {
                None
            };
            let Some((_, kind)) = kind else {
                return Err(cursor.error_back(
                    "expected a bound kind: none, is, extends, implements or includes",
                ));
            };
            bounds.push(Bound::new(*kind, read_type(cursor)?));
            if !cursor.eat(",") {
                cursor.require(")")?;
                break;
            }
        }
    }
    Ok(TypeKind::Generic(name, Bounds::new(bounds)))
}

fn read_custom(cursor: &mut Cursor, name: String) -> Result<TypeKind, ParseError> {
    let args = if matches!(cursor.peek(), Some(Token::Punct("<"))) {
        Some(read_angled(cursor)?)
    } else {
        None
    };
    Ok(TypeKind::Custom(name, args))
}

fn read_name(cursor: &mut Cursor) -> Result<String, ParseError> {
    match cursor.next()? {
        Token::Quoted(name) => Ok(name),
        Token::Word(word) if !KEYWORDS.contains(&word.as_str()) => Ok(word),
        _ => Err(cursor.error_back("expected a name")),
    }
}

fn eat_word(cursor: &mut Cursor, word: &str) -> bool {
    cursor.eat_word(word)
}
