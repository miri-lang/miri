// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that no retain names a value held as its bytes that holds a
//! resource.
//!
//! A resource has one owner. While a struct or a tuple holding one was a
//! counted block, a retain of it counted the block, and the resource inside
//! kept its one holder. Held as its bytes it has no count of its own: a retain
//! of it counts each member, the resource included, and gives the resource a
//! second holder whose release may run its `drop` hook at the wrong moment. A
//! copy of such bytes reads the value where it is and holds no reference
//! ([`super::verify_local_borrows`] holds it to what may happen meanwhile),
//! and only a move hands the members over.

use super::{local_display_name, VerificationViolation};
use crate::mir::place_type::PlaceTypes;
use crate::mir::{Body, Place, Statement, StatementKind};
use crate::type_checker::value_class::Holding;

/// Every retain in `body` of a value held as its bytes that holds a resource
/// whichever instance it is.
pub fn verify_resource_retains(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let places = PlaceTypes::of(body);
    (body.basic_blocks.iter().enumerate())
        .flat_map(|(block, data)| (data.statements.iter()).map(move |found| (block, found)))
        .filter_map(|(block, statement)| Some((block, retained(statement)?)))
        .filter(|(_, place)| holds_a_resource_among_its_bytes(body, &places, place))
        .map(|(block, place)| VerificationViolation {
            local: place.local,
            local_name: local_display_name(body, place.local),
            message: format!(
                "bb{block} retains `{place}`, whose bytes hold a resource, so the resource \
                 gains a second holder"
            ),
        })
        .collect()
}

/// The place `statement` retains.
fn retained(statement: &Statement) -> Option<&Place> {
    match &statement.kind {
        StatementKind::IncRef(place) => Some(place),
        StatementKind::DecRef(_)
        | StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::Dealloc(_)
        | StatementKind::ReadHeader(_)
        | StatementKind::Nop => None,
    }
}

fn holds_a_resource_among_its_bytes(body: &Body, places: &PlaceTypes<'_>, place: &Place) -> bool {
    places.declared(place).is_some_and(|ty| {
        let holding = (body.rc_classifier).holding(&ty.kind, &body.generics.type_params);
        match holding {
            Holding::Inline(_) => body.resource_types.holds_at_every_instance(&ty.kind),
            Holding::Nothing | Holding::Open | Holding::Block | Holding::Bitwise(_) => false,
        }
    })
}
