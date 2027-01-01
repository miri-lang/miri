// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The constant table a read of a `const` array is.
//!
//! An array the program counts — one too large, or holding too much, to be held
//! as its bytes — would be allocated and filled again at every read, which a
//! lookup table read in a loop pays on every iteration. When every element is
//! a constant a table can hold, a read is instead
//! `Assign(local, Rvalue::ConstantTable(..))`: one immortal table, laid out
//! once and shared by every read of it in the program. A write goes to a
//! copy of it, as a write to any shared array does.
//!
//! A table holds numbers and booleans, strings, nested arrays the program
//! counts (each a table of its own), and tuples held as their bytes whose
//! every member is a number, a boolean or such a tuple. Any other array is
//! built where it is read, as the literal would be.
//!
//! Whether a `const` is a table, and the table it is, is decided once per
//! compilation from the program's types alone, never from the body reading
//! it, so every body shares one decision. A body then admits the table or
//! builds the array itself: a GPU body holds no value as its bytes
//! ([`Body::value_layout`](crate::mir::Body::value_layout)), so it reads no
//! table holding a tuple.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::type_arguments::argument_type;
use crate::ast::types::{is_same_type, scalar_bits, BuiltinCollectionKind, Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::lowering::dispatch::{collection_slot_type, ELEMENT_SLOT};
use crate::mir::{ConstantLeaf, ConstantTable, Operand, Place, Rvalue, Statement, StatementKind};
use crate::type_checker::value_class::bitwise_value_layout;
use std::collections::HashSet;
use std::rc::Rc;

/// The constant table the array literal `aggregate`, the value of a `const`
/// declared `declared`, is read as in the body `ctx` lowers; `None` when it
/// is built where it is read. Every read of one declaration in the program
/// shares one table.
pub(crate) fn constant_table(
    ctx: &LoweringContext,
    aggregate: &Expression,
    declared: &Type,
) -> Option<Rc<ConstantTable>> {
    decided_table(ctx, aggregate, declared).filter(|table| is_admitted(ctx, table))
}

/// The table `aggregate`, read at `declared`, is in the program, decided on
/// its first read and kept for every later one, a refusal included.
fn decided_table(
    ctx: &LoweringContext,
    aggregate: &Expression,
    declared: &Type,
) -> Option<Rc<ConstantTable>> {
    let decided = (ctx.compilation_ids.borrow()).constant_table(aggregate.id, &declared.kind);
    if let Some(decided) = decided {
        return decided;
    }
    let table = table_of(ctx, aggregate, declared);
    (ctx.compilation_ids.borrow_mut()).keep_constant_table(aggregate.id, &declared.kind, table)
}

/// Whether the body `ctx` lowers reads `table` as a table: a GPU body holds
/// no tuple as its bytes, so it builds an array of tuples where it reads it.
fn is_admitted(ctx: &LoweringContext, table: &ConstantTable) -> bool {
    !ctx.body.is_gpu() || !holds_tuple(&table.elements)
}

fn holds_tuple(leaves: &[ConstantLeaf]) -> bool {
    leaves.iter().any(|leaf| match leaf {
        ConstantLeaf::Tuple(_) => true,
        ConstantLeaf::Table(table) => holds_tuple(&table.elements),
        ConstantLeaf::Scalar(_) | ConstantLeaf::String(_) => false,
    })
}

/// Reads `table` into `dest`, or into a temp of the table's type when `dest`
/// is not a whole local of that type, which then hands it to `dest`.
pub(crate) fn read_constant_table(
    ctx: &mut LoweringContext,
    table: Rc<ConstantTable>,
    dest: Option<Place>,
    span: Span,
) -> Operand {
    let target = match dest.as_ref().filter(|d| is_table_local(ctx, d, &table)) {
        Some(d) => d.clone(),
        None => Place::new(ctx.push_temp(table.ty.clone(), span)),
    };
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(target.clone(), Rvalue::ConstantTable(table)),
        span,
    });
    match dest {
        Some(d) if d != target => {
            ctx.push_statement(Statement {
                kind: StatementKind::Assign(d.clone(), Rvalue::Use(Operand::Move(target))),
                span,
            });
            Operand::Copy(d)
        }
        Some(_) | None => Operand::Copy(target),
    }
}

/// Whether `place` is a whole local declared at the table's own type, which
/// a table is read into directly.
fn is_table_local(ctx: &LoweringContext, place: &Place, table: &ConstantTable) -> bool {
    place.projection.is_empty() && is_same_type(&ctx.body.local_decls[place.local.0].ty, &table.ty)
}

/// The table `aggregate` lays out at the array type `declared`, when the
/// program counts that type and every element is a leaf a table holds.
///
/// A `const` is declared at a type of the program, which names no type
/// parameter of the body reading it, so its type is classified with none
/// open: the answer is the same in every body.
fn table_of(
    ctx: &LoweringContext,
    aggregate: &Expression,
    declared: &Type,
) -> Option<ConstantTable> {
    let is_counted = (ctx.body.rc_classifier).is_block(&declared.kind, &HashSet::new());
    if declared.kind.as_builtin_collection() != Some(BuiltinCollectionKind::Array) || !is_counted {
        return None;
    }
    let (ExpressionKind::List(items) | ExpressionKind::Array(items, _)) = &aggregate.node else {
        return None;
    };
    let element = collection_slot_type(ctx, declared, ELEMENT_SLOT)?;
    let elements = (items.iter())
        .map(|item| element_leaf(ctx, item, &element))
        .collect::<Option<Vec<_>>>()?;
    Some(ConstantTable {
        ty: declared.clone(),
        elements,
    })
}

/// The leaf the element `item` of type `ty` is in a table. The type checker
/// writes each element of a constant aggregate as a literal, an array or a
/// tuple; any other form is no leaf.
fn element_leaf(ctx: &LoweringContext, item: &Expression, ty: &Type) -> Option<ConstantLeaf> {
    if let ExpressionKind::Literal(Literal::String(text)) = &item.node {
        return matches!(ty.kind, TypeKind::String).then(|| ConstantLeaf::String(text.clone()));
    }
    if let ExpressionKind::List(_) | ExpressionKind::Array(..) = &item.node {
        return decided_table(ctx, item, ty).map(ConstantLeaf::Table);
    }
    byte_leaf(ctx, item, &ty.kind)
}

/// The leaf `item` of type `kind` is when it is held as its bytes: a number
/// or a boolean, or a tuple whose bytes hold no reference and whose every
/// member is one.
///
/// TODO: a tuple holding a string is a counted object of its own, so a table
/// of such tuples is built where it is read. Holding one in a table needs an
/// immortal tuple object laid out once, and so the tuple's object layout in
/// the ABI layout authority beside the array's and the string's. A tuple
/// type spelled as the named `Tuple` type is not read here either: its
/// members are not walked as a `TypeKind::Tuple`'s are, so an array of them
/// is built where it is read too.
fn byte_leaf(ctx: &LoweringContext, item: &Expression, kind: &TypeKind) -> Option<ConstantLeaf> {
    if let ExpressionKind::Literal(literal) = &item.node {
        return scalar_leaf(literal, kind);
    }
    let (ExpressionKind::Tuple(members), TypeKind::Tuple(member_types)) = (&item.node, kind) else {
        return None;
    };
    let is_held_as_bytes =
        bitwise_value_layout(kind, ctx.body.rc_classifier.definitions()).is_some();
    if members.len() != member_types.len() || !is_held_as_bytes {
        return None;
    }
    (members.iter().zip(member_types))
        .map(|(member, ty)| byte_leaf(ctx, member, &argument_type(ty)?.kind))
        .collect::<Option<Vec<_>>>()
        .map(ConstantLeaf::Tuple)
}

/// The leaf a number or boolean `literal` is in a slot of type `kind`, when
/// the slot holds it exactly ([`scalar_bits`]); an `f16` slot holds none, so
/// an array of them is built where it is read.
fn scalar_leaf(literal: &Literal, kind: &TypeKind) -> Option<ConstantLeaf> {
    scalar_bits(kind, literal).map(|_| ConstantLeaf::Scalar(literal.clone()))
}
