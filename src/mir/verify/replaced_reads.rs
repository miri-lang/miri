// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a store never reads its value out of the value it has just
//! released.
//!
//! Rebinding a counted place releases what it held right before the store:
//! `decref x; reassign x = v`. A `v` that goes on from `x` itself
//! (`x.1[_4]`) is then read out of a block the release may have freed, however
//! well the counts balance: the retain before the release keeps the value
//! alive, not the block holding its address. Lowering reads such a value into
//! a temporary before the store; this rule finds any body where it, or a pass
//! forwarding the temporary, did not.

use super::{local_display_name, VerificationViolation};
use crate::mir::place::PlaceContext;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Place, PlaceElem, Statement, StatementKind};

/// Report every store whose value is read through the place it releases.
pub fn verify_replaced_reads(body: &Body) -> Vec<VerificationViolation> {
    body.basic_blocks
        .iter()
        .flat_map(|block| block.statements.windows(2))
        .filter_map(released_then_read)
        .map(|replaced| VerificationViolation {
            local: replaced.local,
            local_name: local_display_name(body, replaced.local),
            message: format!("{replaced} is released and then read to find the value it is given"),
        })
        .collect()
}

/// The place the first of `statements` releases and the second both binds
/// again and reads its value through.
fn released_then_read(statements: &[Statement]) -> Option<&Place> {
    let [release, store] = statements else {
        return None;
    };
    let (StatementKind::DecRef(released), StatementKind::Reassign(target, rvalue)) =
        (&release.kind, &store.kind)
    else {
        return None;
    };
    let mut reads = ReadsThrough {
        place: released,
        found: false,
    };
    reads.visit_rvalue(rvalue, BasicBlock(0));
    (released == target && reads.found).then_some(released)
}

/// Finds a place going on from `place`.
struct ReadsThrough<'b> {
    place: &'b Place,
    found: bool,
}

impl Visitor for ReadsThrough<'_> {
    fn visit_place(&mut self, read: &Place, _: PlaceContext, _: BasicBlock) {
        let (steps, through) = (&self.place.projection, &read.projection);
        self.found |= read.local == self.place.local
            && steps.len() < through.len()
            && steps.iter().zip(through).all(|(a, b)| may_be_same(a, b));
    }
}

/// Whether two steps from one value may reach the same place: the same step,
/// or any two elements.
fn may_be_same(a: &PlaceElem, b: &PlaceElem) -> bool {
    a == b || matches!((a, b), (PlaceElem::Index(..), PlaceElem::Index(..)))
}
