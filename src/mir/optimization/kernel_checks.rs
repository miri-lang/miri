// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Finds the run-time checks of a device body the values its integers may
//! hold prove can never fail, and writes each proof on the MIR, so code
//! generation emits the access or the operator without its check.
//!
//! Both read one authority, the body's value ranges
//! ([`crate::mir::analysis::value_ranges`]):
//!
//! - an index whose range lies inside `0 ..< n` into a fixed-size array of
//!   `n` elements, the length the device's check compares it with, has its
//!   index marked [`Bounds::Proven`], at the first projection of its place
//!   as on the host;
//! - the program's `+`, `-` or `*` whose exact result's range lies inside
//!   the values the device computes its type in is spelled as the wrapping
//!   operator, which is the same operator without the overflow check: on
//!   those operands it cannot wrap.
//!
//! `--verify-mir` re-derives every index mark (`verify/kernel_in_bounds.rs`).
//!
//! [`Bounds::Proven`]: crate::mir::Bounds::Proven

use crate::ast::math_intrinsic::MathIntrinsic;
use crate::mir::analysis::value_ranges::{Range, ValueRanges, Values};
use crate::mir::backend::gpu::{fixed_array_length, integer_lanes};
use crate::mir::optimization::in_bounds::IndexRoots;
use crate::mir::proven_indexes::mark_in_bounds;
use crate::mir::visitor::Visitor;
use crate::mir::{
    BasicBlock, BasicBlockData, BinOp, Body, InBounds, Local, Rvalue, Statement, StatementKind,
};

/// Marks proven every index of the device body `body` its value ranges keep
/// inside the fixed-size array it indexes. Returns true if any was marked.
pub fn record_kernel_in_bounds(body: &mut Body) -> bool {
    let sites = proven_kernel_accesses(body);
    let mut marked = false;
    for site in sites {
        marked |= mark_in_bounds(body, site);
    }
    marked
}

/// Spells as the wrapping operator every `+`, `-` and `*` of the device body
/// `body` whose result its value ranges prove fits. Returns true if any was.
pub fn elide_kernel_overflow_checks(body: &mut Body) -> bool {
    if !body.is_gpu() {
        return false;
    }
    let sites = fitting_operations(body);
    let rewrote = !sites.is_empty();
    for (block, position) in sites {
        let statement =
            (body.basic_blocks.get_mut(block)).and_then(|data| data.statements.get_mut(position));
        if let Some(statement) = statement {
            spell_wrapping(statement);
        }
    }
    rewrote
}

/// Every access of `body` whose index its value ranges prove in bounds.
fn proven_kernel_accesses(body: &Body) -> Vec<InBounds> {
    let ranges = ValueRanges::of(body);
    let mut found = Vec::new();
    walk_reached(body, &ranges, |block, position, data, values| {
        let mut roots = IndexRoots::default();
        match data.statements.get(position) {
            Some(statement) => roots.visit_statement(BasicBlock(block), statement),
            None => {
                if let Some(terminator) = &data.terminator {
                    roots.visit_terminator(BasicBlock(block), terminator);
                }
            }
        }
        for (collection, index) in roots.roots {
            let site = InBounds {
                block: BasicBlock(block),
                position,
                collection,
                index,
            };
            if is_inside(body, collection, values.of(index)) && !found.contains(&site) {
                found.push(site);
            }
        }
    });
    found
}

/// Every statement of `body` computing the program's `+`, `-` or `*` whose
/// result its value ranges prove fits, by block and position.
fn fitting_operations(body: &Body) -> Vec<(usize, usize)> {
    let ranges = ValueRanges::of(body);
    let mut found = Vec::new();
    walk_reached(body, &ranges, |block, position, data, values| {
        let Some(StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue)) =
            data.statements
                .get(position)
                .map(|statement| &statement.kind)
        else {
            return;
        };
        let Rvalue::BinaryOp(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), lhs, rhs) = rvalue else {
            return;
        };
        let lanes =
            (body.local_decls.get(place.local.0)).and_then(|decl| integer_lanes(&decl.ty.kind));
        let fits =
            lanes.is_some_and(|lanes| ranges.fitting(*op, lhs, rhs, lanes, values).is_some());
        if place.projection.is_empty() && fits {
            found.push((block, position));
        }
    });
    found
}

/// Calls `visit` at every statement and terminator of every block of `body`
/// some path reaches, with what holds just before it; the terminator is the
/// position after the last statement.
fn walk_reached(
    body: &Body,
    ranges: &ValueRanges<'_>,
    mut visit: impl FnMut(usize, usize, &BasicBlockData, &Values),
) {
    for (block, entry) in ranges.entries().into_iter().enumerate() {
        let (Some(mut values), Some(data)) = (entry, body.basic_blocks.get(block)) else {
            continue;
        };
        for (position, statement) in data.statements.iter().enumerate() {
            visit(block, position, data, &values);
            ranges.step(statement, &mut values);
        }
        visit(block, data.statements.len(), data, &values);
    }
}

/// Whether every index in `index` lies inside the fixed-size array
/// `collection`.
fn is_inside(body: &Body, collection: Local, index: Option<Range>) -> bool {
    let length =
        (body.local_decls.get(collection.0)).and_then(|decl| fixed_array_length(&decl.ty.kind));
    let elements = length.and_then(|length| Range::new(0, length - 1));
    matches!((elements, index), (Some(elements), Some(index)) if elements.contains(index))
}

/// `statement`, computing `a op b`, rewritten to compute it by the wrapping
/// operator.
fn spell_wrapping(statement: &mut Statement) {
    let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
        &mut statement.kind
    else {
        return;
    };
    let Rvalue::BinaryOp(op, lhs, rhs) = rvalue else {
        return;
    };
    let intrinsic = match op {
        BinOp::Add => MathIntrinsic::WrappingAdd,
        BinOp::Sub => MathIntrinsic::WrappingSub,
        BinOp::Mul => MathIntrinsic::WrappingMul,
        BinOp::Div
        | BinOp::Rem
        | BinOp::BitXor
        | BinOp::BitAnd
        | BinOp::BitOr
        | BinOp::Shl
        | BinOp::Shr
        | BinOp::Eq
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Ne
        | BinOp::Ge
        | BinOp::Gt
        | BinOp::Offset => return,
    };
    let operands = vec![(**lhs).clone(), (**rhs).clone()];
    *rvalue = Rvalue::MathIntrinsic(intrinsic, operands);
}
