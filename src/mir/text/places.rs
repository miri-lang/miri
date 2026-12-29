// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a place, an operand and a constant.
//!
//! ```text
//! place    := local step*            local := `_` digits
//! step     := '.' digits             a field
//!           | '.' '*'                a dereference
//!           | '.' '<' digits '>' digits
//!                                    a payload field of a variant, by the
//!                                    variant's discriminant and the field
//!           | '[' local ']'          an index checked in bounds
//!           | '[' local '!' ']'      an index proven in bounds
//! operand  := copy place | move place | const literal ':' type
//!           | func '(' symbol ')' ':' type
//! literal  := i8 n | … | u128 n | f32 bits | f64 bits | str "…"
//!           | bool true | bool false | ident "…" | none
//! scalar   := i8 n | … | u128 n | f32 bits | f64 bits | bool true | bool false
//! ```
//!
//! A float is written as its bits, so every value reads back exactly. A
//! function named as an operand is written by its symbol
//! ([`crate::mir::symbol::text`]). A regex literal has no form yet and is
//! reported as [`Unprintable`].

use crate::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use crate::error::syntax::Span;
use crate::mir::operand::Constant;
use crate::mir::place::{Bounds, Local, Place, PlaceElem};
use crate::mir::Operand;

use super::lexer::{Cursor, Token};
use super::types::{read_type, write_type, Unprintable};
use super::ParseError;

/// The integer literal kinds, by the word that spells each.
const INTEGER_KINDS: [&str; 10] = [
    "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128",
];

pub(super) fn write_place(out: &mut String, place: &Place) {
    out.push_str(&format!("_{}", place.local.0));
    for step in &place.projection {
        match step {
            PlaceElem::Field(field) => out.push_str(&format!(".{field}")),
            PlaceElem::Deref => out.push_str(".*"),
            PlaceElem::Index(local, Bounds::Checked) => out.push_str(&format!("[_{}]", local.0)),
            PlaceElem::Index(local, Bounds::Proven) => out.push_str(&format!("[_{}!]", local.0)),
            PlaceElem::VariantField { variant, field } => {
                out.push_str(&format!(".<{variant}>{field}"))
            }
        }
    }
}

pub(super) fn read_place(cursor: &mut Cursor) -> Result<Place, ParseError> {
    let mut place = Place::new(read_local(cursor)?);
    loop {
        if cursor.eat(".") {
            if cursor.eat("*") {
                place.projection.push(PlaceElem::Deref);
                continue;
            }
            if cursor.eat("<") {
                let variant = read_count(cursor, "a variant number")?;
                cursor.require(">")?;
                let field = read_count(cursor, "a field number")?;
                place
                    .projection
                    .push(PlaceElem::VariantField { variant, field });
                continue;
            }
            let field = read_count(cursor, "a field number")?;
            place.projection.push(PlaceElem::Field(field));
        } else if cursor.eat("[") {
            let local = read_local(cursor)?;
            let bounds = if cursor.eat("!") {
                Bounds::Proven
            } else {
                Bounds::Checked
            };
            cursor.require("]")?;
            place.projection.push(PlaceElem::Index(local, bounds));
        } else {
            return Ok(place);
        }
    }
}

/// A local, `_N`.
pub(super) fn read_local(cursor: &mut Cursor) -> Result<Local, ParseError> {
    match cursor.next()? {
        Token::Word(word) => (word.strip_prefix('_'))
            .and_then(|digits| digits.parse().ok())
            .map(Local)
            .ok_or_else(|| cursor.error_back("expected a local, `_` and its number")),
        _ => Err(cursor.error_back("expected a local, `_` and its number")),
    }
}

/// A count written as a nonnegative integer.
pub(super) fn read_count(cursor: &mut Cursor, what: &str) -> Result<usize, ParseError> {
    match cursor.next()? {
        Token::Integer(n) => {
            usize::try_from(n).map_err(|_| cursor.error_back(&format!("expected {what}")))
        }
        _ => Err(cursor.error_back(&format!("expected {what}"))),
    }
}

pub(super) fn write_operand(out: &mut String, operand: &Operand) -> Result<(), Unprintable> {
    match operand {
        Operand::Copy(place) => {
            out.push_str("copy ");
            write_place(out, place);
        }
        Operand::Move(place) => {
            out.push_str("move ");
            write_place(out, place);
        }
        Operand::Constant(constant) => write_constant(out, constant)?,
        Operand::Function(function) => {
            out.push_str("func (");
            crate::mir::symbol::text::write_symbol(out, &function.symbol);
            out.push_str("): ");
            write_type(out, &function.ty)?;
        }
    }
    Ok(())
}

pub(super) fn read_operand(cursor: &mut Cursor) -> Result<Operand, ParseError> {
    if cursor.eat_word("copy") {
        return Ok(Operand::Copy(read_place(cursor)?));
    }
    if cursor.eat_word("move") {
        return Ok(Operand::Move(read_place(cursor)?));
    }
    if cursor.eat_word("const") {
        return Ok(Operand::Constant(Box::new(read_constant(cursor)?)));
    }
    if cursor.eat_word("func") {
        cursor.require("(")?;
        let symbol = crate::mir::symbol::text::read_symbol(cursor)?;
        cursor.require(")")?;
        cursor.require(":")?;
        let ty = read_type(cursor)?;
        return Ok(Operand::Function(Box::new(
            crate::mir::operand::FunctionConstant {
                span: Span::default(),
                ty,
                symbol,
            },
        )));
    }
    Err(cursor.error("expected an operand: `copy`, `move`, `const` or `func`"))
}

fn write_constant(out: &mut String, constant: &Constant) -> Result<(), Unprintable> {
    out.push_str("const ");
    write_literal(out, &constant.literal)?;
    out.push_str(": ");
    write_type(out, &constant.ty)
}

fn read_constant(cursor: &mut Cursor) -> Result<Constant, ParseError> {
    let literal = read_literal(cursor)?;
    cursor.require(":")?;
    let ty = read_type(cursor)?;
    Ok(Constant {
        span: Span::default(),
        ty,
        literal,
    })
}

/// `literal` in the text form, as a constant writes it before its type.
pub fn print_literal(literal: &Literal) -> Result<String, Unprintable> {
    let mut out = String::new();
    write_literal(&mut out, literal)?;
    Ok(out)
}

pub(super) fn write_literal(out: &mut String, literal: &Literal) -> Result<(), Unprintable> {
    match literal {
        Literal::Integer(value) if value.above_i128().is_some() => {
            let big = value.above_i128().unwrap_or_default();
            out.push_str(&format!("u128 {big}"));
        }
        Literal::Integer(value) => {
            let kind = INTEGER_KINDS[integer_kind(value)];
            out.push_str(&format!("{kind} {}", value.to_i128()));
        }
        Literal::Float(FloatLiteral::F32(bits)) => out.push_str(&format!("f32 {bits}")),
        Literal::Float(FloatLiteral::F64(bits)) => out.push_str(&format!("f64 {bits}")),
        Literal::String(text) => {
            out.push_str("str ");
            out.push_str(&quoted(text));
        }
        Literal::Boolean(value) => out.push_str(&format!("bool {value}")),
        Literal::Identifier(name) => {
            out.push_str("ident ");
            out.push_str(&quoted(name));
        }
        Literal::None => out.push_str("none"),
        Literal::Regex(_) => {
            return Err(Unprintable("a regex literal has no form yet".to_string()))
        }
    }
    Ok(())
}

/// The position of `value`'s kind in [`INTEGER_KINDS`].
fn integer_kind(value: &IntegerLiteral) -> usize {
    match value {
        IntegerLiteral::I8(_) => 0,
        IntegerLiteral::I16(_) => 1,
        IntegerLiteral::I32(_) => 2,
        IntegerLiteral::I64(_) => 3,
        IntegerLiteral::I128(_) => 4,
        IntegerLiteral::U8(_) => 5,
        IntegerLiteral::U16(_) => 6,
        IntegerLiteral::U32(_) => 7,
        IntegerLiteral::U64(_) => 8,
        IntegerLiteral::U128(_) => 9,
    }
}

/// Whether `word` spells the kind of a scalar literal: an integer, a float
/// or a boolean.
pub(super) fn is_scalar_kind(word: &str) -> bool {
    INTEGER_KINDS.contains(&word) || matches!(word, "f32" | "f64" | "bool")
}

pub(super) fn read_literal(cursor: &mut Cursor) -> Result<Literal, ParseError> {
    let word = match cursor.next()? {
        Token::Word(word) => word,
        _ => return Err(cursor.error_back("expected a literal kind")),
    };
    if let Some(at) = INTEGER_KINDS.iter().position(|kind| *kind == word) {
        return read_integer(cursor, at).map(Literal::Integer);
    }
    match word.as_str() {
        "f32" => {
            let bits = read_bits(cursor)?;
            let bits =
                u32::try_from(bits).map_err(|_| cursor.error_back("expected 32 float bits"))?;
            Ok(Literal::Float(FloatLiteral::F32(bits)))
        }
        "f64" => {
            let bits = read_bits(cursor)?;
            let bits =
                u64::try_from(bits).map_err(|_| cursor.error_back("expected 64 float bits"))?;
            Ok(Literal::Float(FloatLiteral::F64(bits)))
        }
        "str" => Ok(Literal::String(read_quoted(cursor)?)),
        "ident" => Ok(Literal::Identifier(read_quoted(cursor)?)),
        "bool" if cursor.eat_word("true") => Ok(Literal::Boolean(true)),
        "bool" if cursor.eat_word("false") => Ok(Literal::Boolean(false)),
        "none" => Ok(Literal::None),
        _ => Err(cursor.error_back("expected a literal kind")),
    }
}

fn read_bits(cursor: &mut Cursor) -> Result<i128, ParseError> {
    match cursor.next()? {
        Token::Integer(bits) if bits >= 0 => Ok(bits),
        _ => Err(cursor.error_back("expected float bits")),
    }
}

/// An integer literal of the kind at `at` in [`INTEGER_KINDS`].
fn read_integer(cursor: &mut Cursor, at: usize) -> Result<IntegerLiteral, ParseError> {
    let value = match cursor.next()? {
        Token::Integer(value) => value,
        Token::Big(big) if at == 9 => return Ok(IntegerLiteral::U128(big)),
        Token::Big(_) | Token::Word(_) | Token::Quoted(_) | Token::Punct(_) => {
            return Err(cursor.error_back("expected an integer"))
        }
    };
    let out_of_range = || cursor.error_back(&format!("`{value}` is no {}", INTEGER_KINDS[at]));
    Ok(match at {
        0 => IntegerLiteral::I8(i8::try_from(value).map_err(|_| out_of_range())?),
        1 => IntegerLiteral::I16(i16::try_from(value).map_err(|_| out_of_range())?),
        2 => IntegerLiteral::I32(i32::try_from(value).map_err(|_| out_of_range())?),
        3 => IntegerLiteral::I64(i64::try_from(value).map_err(|_| out_of_range())?),
        4 => IntegerLiteral::I128(value),
        5 => IntegerLiteral::U8(u8::try_from(value).map_err(|_| out_of_range())?),
        6 => IntegerLiteral::U16(u16::try_from(value).map_err(|_| out_of_range())?),
        7 => IntegerLiteral::U32(u32::try_from(value).map_err(|_| out_of_range())?),
        8 => IntegerLiteral::U64(u64::try_from(value).map_err(|_| out_of_range())?),
        _ => IntegerLiteral::U128(u128::try_from(value).map_err(|_| out_of_range())?),
    })
}

/// `text` quoted, its quotes, backslashes and newlines escaped.
pub(super) fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn read_quoted(cursor: &mut Cursor) -> Result<String, ParseError> {
    let Token::Quoted(text) = cursor.next()? else {
        return Err(cursor.error_back("expected a quoted string"));
    };
    Ok(text)
}

/// `operand` with every span in it empty, as a parsed operand holds them.
pub(super) fn operand_without_spans(operand: &Operand) -> Operand {
    match operand {
        Operand::Constant(constant) => Operand::Constant(Box::new(Constant {
            span: Span::default(),
            ty: super::types::without_spans(&constant.ty),
            literal: constant.literal.clone(),
        })),
        Operand::Function(function) => {
            let mut function = function.clone();
            function.span = Span::default();
            function.ty = super::types::without_spans(&function.ty);
            Operand::Function(function)
        }
        Operand::Copy(_) | Operand::Move(_) => operand.clone(),
    }
}
