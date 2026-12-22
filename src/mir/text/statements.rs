// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a statement and the value it computes.
//!
//! ```text
//! statement := place '=' rvalue          an assignment to fresh storage
//!            | place ':=' rvalue         a reassignment, releasing the old value
//!            | live place | dead place (scope | consumed | moved)
//!            | incref place | decref place | dealloc place
//!            | readheader place over block ':' '[' block, … ']' | nop
//! rvalue    := use operand | ref place | len place | cast operand as type
//!            | bin op '(' operand ',' operand ')' | un op '(' operand ')'
//!            | math name '(' operands ')' | gpu intrinsic
//!            | atomic op '(' place ',' operand [',' operand] ')'
//!            | aggregate kind '(' operands ')' | table
//! table     := table '<' type '>' '[' leaf, … ']'
//! leaf      := scalar | str "…" | table | '(' leaf, … ')'
//! block     := `bb` digits
//! ```
//!
//! A closure aggregate names the body it calls by its symbol
//! (`aggregate closure (symbol): type (captures)`).

use crate::ast::literal::Literal;
use crate::ast::math_intrinsic::MathIntrinsic;
use crate::error::syntax::Span;
use crate::gpu_target::GpuAtomicOp;
use crate::mir::block::BasicBlock;
use crate::mir::constant_table::{ConstantLeaf, ConstantTable};
use crate::mir::rvalue::{AggregateKind, BinOp, Dimension, FilledFields, GpuIntrinsic, UnOp};
use crate::mir::statement::{EndCause, HeaderRead};
use crate::mir::{Operand, Rvalue, Statement, StatementKind};

use std::rc::Rc;

use super::lexer::{Cursor, RuntimeLookup, Token};
use super::places::{
    is_scalar_kind, quoted, read_count, read_literal, read_operand, read_place, read_quoted,
    write_literal, write_operand, write_place,
};
use super::types::{read_type, write_type, Unprintable};
use super::ParseError;

/// The binary operators, by the word that spells each.
const BINARY: [(&str, BinOp); 17] = [
    ("add", BinOp::Add),
    ("sub", BinOp::Sub),
    ("mul", BinOp::Mul),
    ("div", BinOp::Div),
    ("rem", BinOp::Rem),
    ("xor", BinOp::BitXor),
    ("and", BinOp::BitAnd),
    ("or", BinOp::BitOr),
    ("shl", BinOp::Shl),
    ("shr", BinOp::Shr),
    ("eq", BinOp::Eq),
    ("lt", BinOp::Lt),
    ("le", BinOp::Le),
    ("ne", BinOp::Ne),
    ("ge", BinOp::Ge),
    ("gt", BinOp::Gt),
    ("offset", BinOp::Offset),
];

/// The unary operators, by the word that spells each.
const UNARY: [(&str, UnOp); 4] = [
    ("not", UnOp::Not),
    ("bitnot", UnOp::BitwiseNot),
    ("neg", UnOp::Neg),
    ("await", UnOp::Await),
];

/// The atomic operations, by the word that spells each.
const ATOMIC: [(&str, GpuAtomicOp); 9] = [
    ("add", GpuAtomicOp::Add),
    ("sub", GpuAtomicOp::Sub),
    ("and", GpuAtomicOp::And),
    ("or", GpuAtomicOp::Or),
    ("xor", GpuAtomicOp::Xor),
    ("min", GpuAtomicOp::Min),
    ("max", GpuAtomicOp::Max),
    ("exchange", GpuAtomicOp::Exchange),
    ("compare_exchange", GpuAtomicOp::CompareExchange),
];

/// The math intrinsics, by the word that spells each.
const MATH: [(&str, MathIntrinsic); 32] = [
    ("abs", MathIntrinsic::Abs),
    ("min", MathIntrinsic::Min),
    ("max", MathIntrinsic::Max),
    ("pow", MathIntrinsic::Pow),
    ("sqrt", MathIntrinsic::Sqrt),
    ("floor", MathIntrinsic::Floor),
    ("ceil", MathIntrinsic::Ceil),
    ("round", MathIntrinsic::Round),
    ("sin", MathIntrinsic::Sin),
    ("cos", MathIntrinsic::Cos),
    ("tan", MathIntrinsic::Tan),
    ("ln", MathIntrinsic::Ln),
    ("exp", MathIntrinsic::Exp),
    ("tanh", MathIntrinsic::Tanh),
    ("exp2", MathIntrinsic::Exp2),
    ("log2", MathIntrinsic::Log2),
    ("atan2", MathIntrinsic::Atan2),
    ("fract", MathIntrinsic::Fract),
    ("clamp", MathIntrinsic::Clamp),
    ("mix", MathIntrinsic::Mix),
    ("smoothstep", MathIntrinsic::Smoothstep),
    ("step", MathIntrinsic::Step),
    ("sign", MathIntrinsic::Sign),
    ("wrapping_add", MathIntrinsic::WrappingAdd),
    ("wrapping_sub", MathIntrinsic::WrappingSub),
    ("wrapping_mul", MathIntrinsic::WrappingMul),
    ("vec_dot", MathIntrinsic::VecDot),
    ("vec_length", MathIntrinsic::VecLength),
    ("vec_normalize", MathIntrinsic::VecNormalize),
    ("vec_cross", MathIntrinsic::VecCross),
    ("vec_reflect", MathIntrinsic::VecReflect),
    ("vec_mix", MathIntrinsic::VecMix),
];

/// The ends of a binding's storage, by the word that spells each.
const END_CAUSES: [(&str, EndCause); 3] = [
    ("scope", EndCause::Scope),
    ("consumed", EndCause::Consumed),
    ("moved", EndCause::Moved),
];

/// `statement` in the text form.
pub fn print_statement(statement: &Statement) -> Result<String, Unprintable> {
    let mut out = String::new();
    write_statement_kind(&mut out, &statement.kind)?;
    Ok(out)
}

/// The statement `text` spells, read whole, naming runtime entry points
/// `runtime` answers for.
pub fn parse_statement(text: &str, runtime: RuntimeLookup<'_>) -> Result<Statement, ParseError> {
    let mut cursor = Cursor::with_runtime(text, runtime)?;
    let kind = read_statement(&mut cursor)?;
    if !cursor.is_done() {
        return Err(cursor.error("expected the end of the statement"));
    }
    Ok(Statement {
        kind,
        span: Span::default(),
    })
}

pub(super) fn write_statement_kind(
    out: &mut String,
    kind: &StatementKind,
) -> Result<(), Unprintable> {
    let mut placed = |word: &str, place| {
        out.push_str(word);
        out.push(' ');
        write_place(out, place);
    };
    match kind {
        StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
            write_place(out, place);
            let is_reassign = matches!(kind, StatementKind::Reassign(..));
            out.push_str(if is_reassign { " := " } else { " = " });
            write_rvalue(out, rvalue)?;
        }
        StatementKind::StorageLive(place) => placed("live", place),
        StatementKind::StorageDead(place, cause) => {
            placed("dead", place);
            let word = END_CAUSES
                .iter()
                .find(|(_, c)| c == cause)
                .map_or("scope", |(w, _)| w);
            out.push(' ');
            out.push_str(word);
        }
        StatementKind::IncRef(place) => placed("incref", place),
        StatementKind::DecRef(place) => placed("decref", place),
        StatementKind::Dealloc(place) => placed("dealloc", place),
        StatementKind::ReadHeader(read) => write_header_read(out, read),
        StatementKind::Nop => out.push_str("nop"),
    }
    Ok(())
}

fn write_header_read(out: &mut String, read: &HeaderRead) {
    out.push_str("readheader ");
    write_place(out, &read.collection);
    let blocks: Vec<String> = read.blocks.iter().map(|b| format!("bb{}", b.0)).collect();
    out.push_str(&format!(
        " over bb{}: [{}]",
        read.header.0,
        blocks.join(", ")
    ));
}

pub(super) fn read_statement(cursor: &mut Cursor) -> Result<StatementKind, ParseError> {
    let Some(Token::Word(word)) = cursor.peek().cloned() else {
        return Err(cursor.error("expected a statement"));
    };
    let placed = |cursor: &mut Cursor| {
        let _ = cursor.next();
        read_place(cursor)
    };
    Ok(match word.as_str() {
        "live" => StatementKind::StorageLive(placed(cursor)?),
        "dead" => {
            let place = placed(cursor)?;
            let cause = if let Token::Word(w) = cursor.next()? {
                END_CAUSES.iter().find(|(spelled, _)| *spelled == w)
            } else {
                None
            };
            let Some((_, cause)) = cause else {
                return Err(cursor.error_back("expected `scope`, `consumed` or `moved`"));
            };
            StatementKind::StorageDead(place, *cause)
        }
        "incref" => StatementKind::IncRef(placed(cursor)?),
        "decref" => StatementKind::DecRef(placed(cursor)?),
        "dealloc" => StatementKind::Dealloc(placed(cursor)?),
        "readheader" => StatementKind::ReadHeader(read_header_read(cursor)?),
        "nop" => {
            let _ = cursor.next();
            StatementKind::Nop
        }
        _ => {
            let place = read_place(cursor)?;
            let is_reassign = cursor.eat(":=");
            if !is_reassign {
                cursor.require("=")?;
            }
            let rvalue = read_rvalue(cursor)?;
            match is_reassign {
                true => StatementKind::Reassign(place, rvalue),
                false => StatementKind::Assign(place, rvalue),
            }
        }
    })
}

fn read_header_read(cursor: &mut Cursor) -> Result<HeaderRead, ParseError> {
    let _ = cursor.next();
    let collection = read_place(cursor)?;
    cursor.require_word("over")?;
    let header = read_block(cursor)?;
    cursor.require(":")?;
    cursor.require("[")?;
    let mut blocks = Vec::new();
    while !cursor.eat("]") {
        blocks.push(read_block(cursor)?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(HeaderRead {
        collection,
        header,
        blocks,
    })
}

/// A block, `bbN`.
pub(super) fn read_block(cursor: &mut Cursor) -> Result<BasicBlock, ParseError> {
    match cursor.next()? {
        Token::Word(word) => (word.strip_prefix("bb"))
            .and_then(|digits| digits.parse().ok())
            .map(BasicBlock)
            .ok_or_else(|| cursor.error_back("expected a block, `bb` and its number")),
        _ => Err(cursor.error_back("expected a block, `bb` and its number")),
    }
}

fn write_rvalue(out: &mut String, rvalue: &Rvalue) -> Result<(), Unprintable> {
    match rvalue {
        Rvalue::Use(operand) => {
            out.push_str("use ");
            write_operand(out, operand)?;
        }
        Rvalue::Ref(place) => {
            out.push_str("ref ");
            write_place(out, place);
        }
        Rvalue::Len(place) => {
            out.push_str("len ");
            write_place(out, place);
        }
        Rvalue::SameClass(left, right) => {
            out.push_str("same_class(");
            write_place(out, left);
            out.push_str(", ");
            write_place(out, right);
            out.push(')');
        }
        Rvalue::Cast(operand, ty) => {
            out.push_str("cast ");
            write_operand(out, operand)?;
            out.push_str(" as ");
            write_type(out, ty)?;
        }
        Rvalue::BinaryOp(op, lhs, rhs) => {
            let word = BINARY
                .iter()
                .find(|(_, o)| o == op)
                .map_or("add", |(w, _)| w);
            out.push_str(&format!("bin {word}"));
            write_operands(out, [lhs.as_ref(), rhs.as_ref()])?;
        }
        Rvalue::UnaryOp(op, operand) => {
            let word = UNARY
                .iter()
                .find(|(_, o)| o == op)
                .map_or("not", |(w, _)| w);
            out.push_str(&format!("un {word}"));
            write_operands(out, [operand.as_ref()])?;
        }
        Rvalue::MathIntrinsic(intrinsic, operands) => {
            let word = MATH
                .iter()
                .find(|(_, m)| m == intrinsic)
                .map_or("abs", |(w, _)| w);
            out.push_str(&format!("math {word}"));
            write_operands(out, operands)?;
        }
        Rvalue::GpuIntrinsic(intrinsic) => write_gpu_intrinsic(out, intrinsic)?,
        Rvalue::AtomicOp {
            op,
            element,
            value,
            compare_expected,
        } => write_atomic(out, *op, element, (value, compare_expected.as_deref()))?,
        Rvalue::Aggregate(kind, operands) => {
            out.push_str("aggregate ");
            write_aggregate_kind(out, kind)?;
            write_operands(out, operands)?;
        }
        Rvalue::ConstantTable(table) => write_table(out, table)?,
    }
    Ok(())
}

/// `table` as its type and its leaves: `table <type> [leaf, …]`.
fn write_table(out: &mut String, table: &ConstantTable) -> Result<(), Unprintable> {
    out.push_str("table <");
    write_type(out, &table.ty)?;
    out.push_str("> [");
    write_leaves(out, &table.elements)?;
    out.push(']');
    Ok(())
}

fn write_leaves(out: &mut String, leaves: &[ConstantLeaf]) -> Result<(), Unprintable> {
    for (position, leaf) in leaves.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_leaf(out, leaf)?;
    }
    Ok(())
}

fn write_leaf(out: &mut String, leaf: &ConstantLeaf) -> Result<(), Unprintable> {
    match leaf {
        ConstantLeaf::Scalar(
            literal @ (Literal::Integer(_) | Literal::Float(_) | Literal::Boolean(_)),
        ) => write_literal(out, literal)?,
        ConstantLeaf::Scalar(
            Literal::String(_) | Literal::Identifier(_) | Literal::Regex(_) | Literal::None,
        ) => {
            return Err(Unprintable(
                "a constant table's scalar leaf holds a number or a boolean".to_string(),
            ))
        }
        ConstantLeaf::String(text) => {
            out.push_str("str ");
            out.push_str(&quoted(text));
        }
        ConstantLeaf::Table(table) => write_table(out, table)?,
        ConstantLeaf::Tuple(members) => {
            out.push('(');
            write_leaves(out, members)?;
            out.push(')');
        }
    }
    Ok(())
}

/// `operands` comma-separated in parentheses.
fn write_operands<'o>(
    out: &mut String,
    operands: impl IntoIterator<Item = &'o Operand>,
) -> Result<(), Unprintable> {
    out.push('(');
    for (position, operand) in operands.into_iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_operand(out, operand)?;
    }
    out.push(')');
    Ok(())
}

fn write_atomic(
    out: &mut String,
    op: GpuAtomicOp,
    element: &crate::mir::Place,
    (value, expected): (&Operand, Option<&Operand>),
) -> Result<(), Unprintable> {
    let word = ATOMIC
        .iter()
        .find(|(_, o)| *o == op)
        .map_or("add", |(w, _)| w);
    out.push_str(&format!("atomic {word}("));
    write_place(out, element);
    out.push_str(", ");
    write_operand(out, value)?;
    if let Some(expected) = expected {
        out.push_str(", ");
        write_operand(out, expected)?;
    }
    out.push(')');
    Ok(())
}

fn write_gpu_intrinsic(out: &mut String, intrinsic: &GpuIntrinsic) -> Result<(), Unprintable> {
    out.push_str("gpu ");
    let dimension = |d: &Dimension| match d {
        Dimension::X => "x",
        Dimension::Y => "y",
        Dimension::Z => "z",
    };
    match intrinsic {
        GpuIntrinsic::ThreadIdx(d) => out.push_str(&format!("thread_idx.{}", dimension(d))),
        GpuIntrinsic::BlockIdx(d) => out.push_str(&format!("block_idx.{}", dimension(d))),
        GpuIntrinsic::BlockDim(d) => out.push_str(&format!("block_dim.{}", dimension(d))),
        GpuIntrinsic::GridDim(d) => out.push_str(&format!("grid_dim.{}", dimension(d))),
        GpuIntrinsic::GlobalIdx(d) => out.push_str(&format!("global_idx.{}", dimension(d))),
        GpuIntrinsic::SyncThreads => out.push_str("sync_threads"),
        GpuIntrinsic::WarpSize => out.push_str("warp_size"),
        GpuIntrinsic::LaneId => out.push_str("lane_id"),
        GpuIntrinsic::ShuffleDown(operand, delta) => {
            out.push_str("shuffle_down(");
            write_operand(out, operand)?;
            out.push_str(&format!(", {delta})"));
        }
    }
    Ok(())
}

fn write_aggregate_kind(out: &mut String, kind: &AggregateKind) -> Result<(), Unprintable> {
    let typed = |out: &mut String, word: &str, ty| -> Result<(), Unprintable> {
        out.push_str(word);
        out.push('<');
        write_type(out, ty)?;
        out.push('>');
        Ok(())
    };
    match kind {
        AggregateKind::Tuple(ty) => typed(out, "tuple", ty)?,
        AggregateKind::Struct(ty) => typed(out, "struct", ty)?,
        AggregateKind::Class(ty, filled) => {
            typed(out, "class", ty)?;
            if let FilledFields::Only(fields) = filled {
                let fields: Vec<String> = fields.iter().map(usize::to_string).collect();
                out.push_str(&format!(" only [{}] ", fields.join(", ")));
            }
        }
        AggregateKind::Option(ty) => typed(out, "option", ty)?,
        AggregateKind::Array => out.push_str("array"),
        AggregateKind::List => out.push_str("list"),
        AggregateKind::Set => out.push_str("set"),
        AggregateKind::Map => out.push_str("map"),
        AggregateKind::FormattedString => out.push_str("fstring"),
        AggregateKind::Enum(name, variant) => {
            out.push_str(&format!("enum {} {}", quoted(name), quoted(variant)));
        }
        AggregateKind::Closure(symbol, ty) => {
            out.push_str("closure (");
            crate::mir::symbol::text::write_symbol(out, symbol);
            out.push_str("): ");
            write_type(out, ty)?;
            out.push(' ');
        }
    }
    Ok(())
}

fn read_rvalue(cursor: &mut Cursor) -> Result<Rvalue, ParseError> {
    let word = match cursor.next()? {
        Token::Word(word) => word,
        _ => return Err(cursor.error_back("expected a value")),
    };
    Ok(match word.as_str() {
        "use" => Rvalue::Use(read_operand(cursor)?),
        "ref" => Rvalue::Ref(read_place(cursor)?),
        "len" => Rvalue::Len(read_place(cursor)?),
        "same_class" => read_same_class(cursor)?,
        "cast" => {
            let operand = read_operand(cursor)?;
            cursor.require_word("as")?;
            Rvalue::Cast(Box::new(operand), read_type(cursor)?)
        }
        "bin" => {
            let op = read_named(cursor, &BINARY, "a binary operator")?;
            let [lhs, rhs] = read_exactly(cursor)?;
            Rvalue::BinaryOp(op, Box::new(lhs), Box::new(rhs))
        }
        "un" => {
            let op = read_named(cursor, &UNARY, "a unary operator")?;
            let [operand] = read_exactly(cursor)?;
            Rvalue::UnaryOp(op, Box::new(operand))
        }
        "math" => read_math(cursor)?,
        "gpu" => Rvalue::GpuIntrinsic(read_gpu_intrinsic(cursor)?),
        "atomic" => read_atomic(cursor)?,
        "aggregate" => {
            let kind = read_aggregate_kind(cursor)?;
            Rvalue::Aggregate(kind, read_operand_list(cursor)?)
        }
        "table" => Rvalue::ConstantTable(Rc::new(read_table(cursor)?)),
        _ => return Err(cursor.error_back("expected a value: `use`, `ref`, `len`, `same_class`, `cast`, `bin`, `un`, `math`, `gpu`, `atomic`, `aggregate` or `table`")),
    })
}

/// A constant table past its `table` word.
fn read_table(cursor: &mut Cursor) -> Result<ConstantTable, ParseError> {
    cursor.require("<")?;
    let ty = read_type(cursor)?;
    cursor.require(">")?;
    cursor.require("[")?;
    let elements = read_leaves(cursor, "]")?;
    Ok(ConstantTable { ty, elements })
}

/// Comma-separated leaves up to and past `close`.
fn read_leaves(cursor: &mut Cursor, close: &str) -> Result<Vec<ConstantLeaf>, ParseError> {
    let mut leaves = Vec::new();
    while !cursor.eat(close) {
        leaves.push(read_leaf(cursor)?);
        if !cursor.eat(",") {
            cursor.require(close)?;
            break;
        }
    }
    Ok(leaves)
}

fn read_leaf(cursor: &mut Cursor) -> Result<ConstantLeaf, ParseError> {
    if cursor.eat_word("table") {
        return Ok(ConstantLeaf::Table(Rc::new(read_table(cursor)?)));
    }
    if cursor.eat_word("str") {
        return Ok(ConstantLeaf::String(read_quoted(cursor)?));
    }
    if cursor.eat("(") {
        return Ok(ConstantLeaf::Tuple(read_leaves(cursor, ")")?));
    }
    match cursor.peek() {
        Some(Token::Word(word)) if is_scalar_kind(word) => {
            Ok(ConstantLeaf::Scalar(read_literal(cursor)?))
        }
        _ => {
            Err(cursor
                .error("expected a table leaf: a number, a boolean, `str`, `table` or a tuple"))
        }
    }
}

/// The entry of `table` the next word names.
fn read_named<T: Copy>(
    cursor: &mut Cursor,
    table: &[(&str, T)],
    what: &str,
) -> Result<T, ParseError> {
    let found = if let Token::Word(word) = cursor.next()? {
        table.iter().find(|(spelled, _)| *spelled == word)
    } else {
        None
    };
    found
        .map(|(_, value)| *value)
        .ok_or_else(|| cursor.error_back(&format!("expected {what}")))
}

fn read_operand_list(cursor: &mut Cursor) -> Result<Vec<Operand>, ParseError> {
    cursor.require("(")?;
    let mut operands = Vec::new();
    while !cursor.eat(")") {
        operands.push(read_operand(cursor)?);
        if !cursor.eat(",") {
            cursor.require(")")?;
            break;
        }
    }
    Ok(operands)
}

fn read_exactly<const N: usize>(cursor: &mut Cursor) -> Result<[Operand; N], ParseError> {
    let operands = read_operand_list(cursor)?;
    <[Operand; N]>::try_from(operands)
        .map_err(|_| cursor.error_back(&format!("expected {N} operands")))
}

fn read_math(cursor: &mut Cursor) -> Result<Rvalue, ParseError> {
    let intrinsic = read_named(cursor, &MATH, "a math intrinsic")?;
    Ok(Rvalue::MathIntrinsic(intrinsic, read_operand_list(cursor)?))
}

fn read_gpu_intrinsic(cursor: &mut Cursor) -> Result<GpuIntrinsic, ParseError> {
    let word = match cursor.next()? {
        Token::Word(word) => word,
        _ => return Err(cursor.error_back("expected a gpu intrinsic")),
    };
    let dimension = |cursor: &mut Cursor| -> Result<Dimension, ParseError> {
        cursor.require(".")?;
        match cursor.next()? {
            Token::Word(axis) if axis == "x" => Ok(Dimension::X),
            Token::Word(axis) if axis == "y" => Ok(Dimension::Y),
            Token::Word(axis) if axis == "z" => Ok(Dimension::Z),
            _ => Err(cursor.error_back("expected `x`, `y` or `z`")),
        }
    };
    Ok(match word.as_str() {
        "thread_idx" => GpuIntrinsic::ThreadIdx(dimension(cursor)?),
        "block_idx" => GpuIntrinsic::BlockIdx(dimension(cursor)?),
        "block_dim" => GpuIntrinsic::BlockDim(dimension(cursor)?),
        "grid_dim" => GpuIntrinsic::GridDim(dimension(cursor)?),
        "global_idx" => GpuIntrinsic::GlobalIdx(dimension(cursor)?),
        "sync_threads" => GpuIntrinsic::SyncThreads,
        "warp_size" => GpuIntrinsic::WarpSize,
        "lane_id" => GpuIntrinsic::LaneId,
        "shuffle_down" => {
            cursor.require("(")?;
            let operand = read_operand(cursor)?;
            cursor.require(",")?;
            let delta = read_count(cursor, "a shuffle delta")?;
            let delta =
                u32::try_from(delta).map_err(|_| cursor.error_back("expected a 32-bit delta"))?;
            cursor.require(")")?;
            GpuIntrinsic::ShuffleDown(Box::new(operand), delta)
        }
        _ => return Err(cursor.error_back("expected a gpu intrinsic")),
    })
}

/// A runtime class comparison past its `same_class` word: `(left, right)`.
fn read_same_class(cursor: &mut Cursor) -> Result<Rvalue, ParseError> {
    cursor.require("(")?;
    let left = read_place(cursor)?;
    cursor.require(",")?;
    let right = read_place(cursor)?;
    cursor.require(")")?;
    Ok(Rvalue::SameClass(left, right))
}

fn read_atomic(cursor: &mut Cursor) -> Result<Rvalue, ParseError> {
    let op = read_named(cursor, &ATOMIC, "an atomic operation")?;
    cursor.require("(")?;
    let element = read_place(cursor)?;
    cursor.require(",")?;
    let value = Box::new(read_operand(cursor)?);
    let compare_expected = if cursor.eat(",") {
        Some(Box::new(read_operand(cursor)?))
    } else {
        None
    };
    cursor.require(")")?;
    Ok(Rvalue::AtomicOp {
        op,
        element,
        value,
        compare_expected,
    })
}

fn read_aggregate_kind(cursor: &mut Cursor) -> Result<AggregateKind, ParseError> {
    let word = match cursor.next()? {
        Token::Word(word) => word,
        _ => return Err(cursor.error_back("expected an aggregate kind")),
    };
    let typed = |cursor: &mut Cursor| -> Result<crate::ast::types::Type, ParseError> {
        cursor.require("<")?;
        let ty = read_type(cursor)?;
        cursor.require(">")?;
        Ok(ty)
    };
    Ok(match word.as_str() {
        "tuple" => AggregateKind::Tuple(typed(cursor)?),
        "struct" => AggregateKind::Struct(typed(cursor)?),
        "class" => {
            let ty = typed(cursor)?;
            AggregateKind::Class(ty, read_filled_fields(cursor)?)
        }
        "option" => AggregateKind::Option(typed(cursor)?),
        "array" => AggregateKind::Array,
        "list" => AggregateKind::List,
        "set" => AggregateKind::Set,
        "map" => AggregateKind::Map,
        "fstring" => AggregateKind::FormattedString,
        "enum" => {
            let name = read_quoted(cursor)?;
            let variant = read_quoted(cursor)?;
            AggregateKind::Enum(name.into(), variant.into())
        }
        "closure" => {
            cursor.require("(")?;
            let symbol = crate::mir::symbol::text::read_symbol(cursor)?;
            cursor.require(")")?;
            cursor.require(":")?;
            AggregateKind::Closure(symbol, read_type(cursor)?)
        }
        _ => return Err(cursor.error_back("expected an aggregate kind")),
    })
}

/// Which fields a class aggregate fills: all of them, or the ones
/// `only [position, …]` lists.
fn read_filled_fields(cursor: &mut Cursor) -> Result<FilledFields, ParseError> {
    if !cursor.eat_word("only") {
        return Ok(FilledFields::All);
    }
    cursor.require("[")?;
    let mut fields = Vec::new();
    while !cursor.eat("]") {
        let token = cursor.next()?;
        let position = if let Token::Integer(position) = token {
            usize::try_from(position).ok()
        } else {
            None
        };
        fields.push(position.ok_or_else(|| cursor.error_back("expected a field position"))?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(FilledFields::Only(fields.into()))
}

/// `statement` with every span in it empty, as a parsed statement holds
/// them.
pub fn statement_without_spans(statement: &Statement) -> Statement {
    let kind = match &statement.kind {
        StatementKind::Assign(place, rvalue) => {
            StatementKind::Assign(place.clone(), rvalue_without_spans(rvalue))
        }
        StatementKind::Reassign(place, rvalue) => {
            StatementKind::Reassign(place.clone(), rvalue_without_spans(rvalue))
        }
        StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::ReadHeader(_)
        | StatementKind::Nop => statement.kind.clone(),
    };
    Statement {
        kind,
        span: Span::default(),
    }
}

fn rvalue_without_spans(rvalue: &Rvalue) -> Rvalue {
    let operand = |o: &Operand| super::places::operand_without_spans(o);
    let boxed = |o: &Operand| Box::new(operand(o));
    match rvalue {
        Rvalue::Use(o) => Rvalue::Use(operand(o)),
        Rvalue::Cast(o, ty) => Rvalue::Cast(boxed(o), super::types::without_spans(ty)),
        Rvalue::BinaryOp(op, a, b) => Rvalue::BinaryOp(*op, boxed(a), boxed(b)),
        Rvalue::UnaryOp(op, a) => Rvalue::UnaryOp(*op, boxed(a)),
        Rvalue::MathIntrinsic(i, ops) => {
            Rvalue::MathIntrinsic(*i, ops.iter().map(operand).collect())
        }
        Rvalue::GpuIntrinsic(GpuIntrinsic::ShuffleDown(o, delta)) => {
            Rvalue::GpuIntrinsic(GpuIntrinsic::ShuffleDown(boxed(o), *delta))
        }
        Rvalue::AtomicOp {
            op,
            element,
            value,
            compare_expected,
        } => Rvalue::AtomicOp {
            op: *op,
            element: element.clone(),
            value: boxed(value),
            compare_expected: compare_expected.as_deref().map(boxed),
        },
        Rvalue::Aggregate(kind, ops) => Rvalue::Aggregate(
            aggregate_kind_without_spans(kind),
            ops.iter().map(operand).collect(),
        ),
        Rvalue::ConstantTable(table) => Rvalue::ConstantTable(Rc::new(table_without_spans(table))),
        Rvalue::Ref(_) | Rvalue::Len(_) | Rvalue::SameClass(..) | Rvalue::GpuIntrinsic(_) => {
            rvalue.clone()
        }
    }
}

/// `table` with every span in its types empty, its nested tables' included.
fn table_without_spans(table: &ConstantTable) -> ConstantTable {
    ConstantTable {
        ty: super::types::without_spans(&table.ty),
        elements: table.elements.iter().map(leaf_without_spans).collect(),
    }
}

fn leaf_without_spans(leaf: &ConstantLeaf) -> ConstantLeaf {
    match leaf {
        ConstantLeaf::Table(table) => ConstantLeaf::Table(Rc::new(table_without_spans(table))),
        ConstantLeaf::Tuple(members) => {
            ConstantLeaf::Tuple(members.iter().map(leaf_without_spans).collect())
        }
        ConstantLeaf::Scalar(_) | ConstantLeaf::String(_) => leaf.clone(),
    }
}

fn aggregate_kind_without_spans(kind: &AggregateKind) -> AggregateKind {
    let clear = super::types::without_spans;
    match kind {
        AggregateKind::Tuple(ty) => AggregateKind::Tuple(clear(ty)),
        AggregateKind::Struct(ty) => AggregateKind::Struct(clear(ty)),
        AggregateKind::Class(ty, filled) => AggregateKind::Class(clear(ty), filled.clone()),
        AggregateKind::Option(ty) => AggregateKind::Option(clear(ty)),
        AggregateKind::Closure(symbol, ty) => AggregateKind::Closure(symbol.clone(), clear(ty)),
        AggregateKind::Array
        | AggregateKind::List
        | AggregateKind::Set
        | AggregateKind::Map
        | AggregateKind::FormattedString
        | AggregateKind::Enum(..) => kind.clone(),
    }
}
