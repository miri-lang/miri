// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `as` between an enum without payloads and the position of its variant.
//!
//! A variant's position is the index its declaration writes it at, from `0`.
//! A value carries its variant's discriminant instead, the variant's index
//! among the variant names in sorted order. Where the two agree for every
//! variant, `kind as int` reads the discriminant and converts it; elsewhere
//! tests that halve the discriminants left at each step pick the position. The way back, `n as Kind?`,
//! switches on the number at its own width: each position builds `Some` of
//! its variant, and every other number, a negative one included, is `None`.

use std::rc::Rc;

use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::error::syntax::Span;
use crate::mir::lowering::context::LoweringContext;
use crate::mir::{
    AggregateKind, BasicBlock, BinOp, Constant, Discriminant, Local, Operand, Place, PlaceElem,
    Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};

use super::enumvalue_expr::enum_discriminant_operand;
use super::sequence_to_string::int_constant;

/// What a cast between an enum without payloads and a number converts.
pub(super) enum PositionCast {
    /// A value of the enum to the position of its variant.
    ToPosition(EnumPositions),
    /// A number to the optional of the enum: the variant at that position.
    FromPosition(EnumPositions),
}

/// An enum without payloads, as its positions convert: its type and
/// identity, and for each position the name and discriminant of the variant
/// declared there.
pub(super) struct EnumPositions {
    ty: Type,
    identity: Rc<str>,
    variants: Vec<(Rc<str>, usize)>,
}

impl EnumPositions {
    /// The positions of `ty` when it is an enum without payloads.
    fn of(ctx: &LoweringContext, ty: &Type) -> Option<Self> {
        let TypeKind::Custom(identity, _) = &ty.kind else {
            return None;
        };
        let Some(crate::type_checker::context::TypeDefinition::Enum(definition)) = ctx
            .type_checker
            .type_table
            .global_type_definitions
            .get(identity)
        else {
            return None;
        };
        if !definition.is_fieldless() {
            return None;
        }
        let variants = (definition.declared_order.iter())
            .map(|name| Rc::from(name.as_str()))
            .zip(definition.discriminants_by_position())
            .collect();
        Some(Self {
            ty: ty.clone(),
            identity: Rc::from(identity.as_str()),
            variants,
        })
    }

    /// Whether every variant's discriminant is its position.
    fn is_positional(&self) -> bool {
        (self.variants.iter().enumerate())
            .all(|(position, (_, discriminant))| position == *discriminant)
    }
}

/// How `as` from `source` to `target` converts, when it converts an enum
/// without payloads to or from a position; `None` for a numeric cast.
pub(super) fn position_cast(
    ctx: &LoweringContext,
    source: &Type,
    target: &Type,
) -> Option<PositionCast> {
    if let Some(positions) = EnumPositions::of(ctx, source) {
        return Some(PositionCast::ToPosition(positions));
    }
    let TypeKind::Option(read_back) = &target.kind else {
        return None;
    };
    EnumPositions::of(ctx, read_back).map(PositionCast::FromPosition)
}

/// The place `value`, a value of type `ty`, is read from: its own place, or a
/// temp holding a constant.
fn value_place(ctx: &mut LoweringContext, value: Operand, ty: &Type, span: Span) -> Place {
    match value {
        Operand::Copy(place) | Operand::Move(place) => place,
        Operand::Constant(_) | Operand::Function(_) => {
            let temp = Place::new(ctx.push_temp(ty.clone(), span));
            assign(ctx, temp.clone(), Rvalue::Use(value), span);
            temp
        }
    }
}

/// Store into `target` the position, as `target_ty`, of the variant of the
/// enum value `value` of type `source`.
pub(super) fn lower_to_position(
    ctx: &mut LoweringContext,
    (value, source): (Operand, &Type),
    positions: &EnumPositions,
    (target, target_ty): (Place, &Type),
    span: Span,
) {
    let int_ty = Type::new(TypeKind::Int, span);
    let mut tag = value_place(ctx, value, source, span);
    tag.projection.push(PlaceElem::Field(0));
    let discriminant = ctx.push_temp(int_ty.clone(), span);
    assign(
        ctx,
        Place::new(discriminant),
        Rvalue::Use(Operand::Copy(tag)),
        span,
    );
    let position = if positions.is_positional() {
        discriminant
    } else {
        let position = ctx.push_temp(int_ty, span);
        switch_to_position(ctx, discriminant, positions, position, span);
        position
    };
    let read = Operand::Copy(Place::new(position));
    assign(
        ctx,
        target,
        Rvalue::Cast(Box::new(read), target_ty.clone()),
        span,
    );
}

/// Store into `position` the position of the variant whose discriminant
/// `discriminant` holds.
fn switch_to_position(
    ctx: &mut LoweringContext,
    discriminant: Local,
    positions: &EnumPositions,
    position: Local,
    span: Span,
) {
    // Entry `d` is the position of the variant whose discriminant is `d`.
    let mut by_discriminant = vec![0; positions.variants.len()];
    for (at, (_, discriminant)) in positions.variants.iter().enumerate() {
        if let Some(slot) = by_discriminant.get_mut(*discriminant) {
            *slot = at;
        }
    }
    let join = ctx.new_basic_block();
    let picking = Picking {
        discriminant,
        position,
        join,
        span,
    };
    pick_position(ctx, &picking, 0, &by_discriminant);
    ctx.set_current_block(join);
}

/// Where [`pick_position`] reads the discriminant, stores the position, and
/// goes on after.
struct Picking {
    discriminant: Local,
    position: Local,
    join: BasicBlock,
    span: Span,
}

/// Store the position of the discriminants `first..` that `positions`
/// lists, halving the range at each test, so the tests nest as deep as the
/// logarithm of the variant count: a device compiler bounds how deep
/// branches may nest, and a chain of one test per variant passes that bound
/// for an enum of a few hundred variants.
fn pick_position(ctx: &mut LoweringContext, picking: &Picking, first: usize, positions: &[usize]) {
    let span = picking.span;
    if positions.len() <= 1 {
        let at = positions.first().copied().unwrap_or(0);
        let constant = int_constant(at as i64, span);
        assign(
            ctx,
            Place::new(picking.position),
            Rvalue::Use(constant),
            span,
        );
        ctx.set_terminator(goto(picking.join, span));
        return;
    }
    let half = positions.len() / 2;
    let below = ctx.push_temp(Type::new(TypeKind::Boolean, span), span);
    let bound = int_constant((first + half) as i64, span);
    let read = Operand::Copy(Place::new(picking.discriminant));
    let test = Rvalue::BinaryOp(BinOp::Lt, Box::new(read), Box::new(bound));
    assign(ctx, Place::new(below), test, span);
    let (low, high) = (ctx.new_basic_block(), ctx.new_basic_block());
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::new(below)),
            targets: vec![(Discriminant::bool_true(), low)],
            otherwise: high,
        },
        span,
    ));
    let (lower, upper) = positions.split_at(half);
    ctx.set_current_block(low);
    pick_position(ctx, picking, first, lower);
    ctx.set_current_block(high);
    pick_position(ctx, picking, first + half, upper);
}

/// Store into `target`, an optional of type `target_ty`, the variant at the
/// position the number `value` holds, or `None` when no variant is there.
pub(super) fn lower_from_position(
    ctx: &mut LoweringContext,
    value: Operand,
    positions: &EnumPositions,
    (target, target_ty): (Place, &Type),
    span: Span,
) {
    let join = ctx.new_basic_block();
    let absent = ctx.new_basic_block();
    let targets: Vec<(Discriminant, BasicBlock)> = (0..positions.variants.len())
        .map(|position| (Discriminant::new(position as u128), ctx.new_basic_block()))
        .collect();
    let blocks: Vec<BasicBlock> = targets.iter().map(|(_, block)| *block).collect();
    ctx.set_terminator(Terminator::new(
        TerminatorKind::SwitchInt {
            discr: value,
            targets,
            otherwise: absent,
        },
        span,
    ));
    for (block, (variant, discriminant)) in blocks.into_iter().zip(&positions.variants) {
        ctx.set_current_block(block);
        let held = Place::new(ctx.push_temp(positions.ty.clone(), span));
        let kind = AggregateKind::Enum(positions.identity.clone(), variant.clone());
        let tag = enum_discriminant_operand(*discriminant, span);
        assign(ctx, held.clone(), Rvalue::Aggregate(kind, vec![tag]), span);
        let some = AggregateKind::Option(target_ty.clone());
        let built = Rvalue::Aggregate(some, vec![Operand::Copy(held)]);
        assign(ctx, target.clone(), built, span);
        ctx.set_terminator(goto(join, span));
    }
    ctx.set_current_block(absent);
    let none = Operand::Constant(Box::new(Constant {
        span,
        ty: target_ty.clone(),
        literal: Literal::None,
    }));
    assign(ctx, target, Rvalue::Use(none), span);
    ctx.set_terminator(goto(join, span));
    ctx.set_current_block(join);
}

fn assign(ctx: &mut LoweringContext, place: Place, value: Rvalue, span: Span) {
    ctx.push_statement(Statement {
        kind: StatementKind::Assign(place, value),
        span,
    });
}

fn goto(target: BasicBlock, span: Span) -> Terminator {
    Terminator::new(TerminatorKind::Goto { target }, span)
}
