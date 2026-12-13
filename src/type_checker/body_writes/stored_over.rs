// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether the store an assignment makes changes the place its value reads.
//!
//! The store replaces what the target holds and releases the old value, so a
//! value read through the target (`n = n.kids[0]`, `o.f = o.f.g`) is gone once
//! the store runs, and one read at an index the target is (`x = next[x]`) is
//! another element. A value beside the target, such as another element of the
//! same list or another field of the same object, is untouched: the store
//! leaves the place it reads as it was, or leaves in it the value just stored.

use super::binding_name;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, PathLink};

/// Whether writing the place `target` changes what reading the place `value`
/// gives. `may_be_reference` tells whether an expression's value may be a
/// reference other names share, so a target and a value reached through two
/// names of one object are compared from that object on.
pub(super) fn store_reaches(
    target: &Expression,
    value: &Expression,
    may_be_reference: impl Fn(&Expression) -> bool,
) -> bool {
    let (target_root, target_steps) = path_links(target);
    let (value_root, value_steps) = path_links(value);
    let target_name = binding_name(target_root);
    if target_steps.is_empty() && value_steps.iter().any(|step| is_at(step, target_name)) {
        return true;
    }
    let starts_at_target = target_name.is_some() && target_name == binding_name(value_root);
    let shared_holder = target_steps
        .iter()
        .rposition(|step| may_be_reference(step.holder()));
    let Some(holder) = shared_holder else {
        return starts_at_target && leads_through(&target_steps, &value_steps);
    };
    (value_steps.iter().enumerate())
        .filter(|(_, step)| may_be_reference(step.holder()))
        .any(|(start, _)| leads_through(&target_steps[holder..], &value_steps[start..]))
}

/// Whether `step` takes the element at the index held by the binding `name`.
fn is_at(step: &PathLink, name: Option<&str>) -> bool {
    let PathLink::Index(_, index, _) = step else {
        return false;
    };
    name.is_some() && binding_name(index) == name
}

/// Whether the steps `value`, taken from the same value as the steps
/// `target`, may go through the place `target` ends at and on into it.
fn leads_through(target: &[PathLink], value: &[PathLink]) -> bool {
    target.len() < value.len()
        && target
            .iter()
            .zip(value)
            .all(|(t, v)| may_be_same_step(t, v))
}

/// Whether two steps taken from one value may reach the same place: the same
/// field, or any two elements.
fn may_be_same_step(a: &PathLink, b: &PathLink) -> bool {
    match (a, b) {
        (PathLink::Member(_, a, _), PathLink::Member(_, b, _)) => same_field(a, b),
        (PathLink::Index(..), PathLink::Index(..)) => true,
        (PathLink::Member(..), PathLink::Index(..))
        | (PathLink::Index(..), PathLink::Member(..)) => false,
    }
}

/// Whether `a` and `b` name the same field, by its name or its position.
fn same_field(a: &Expression, b: &Expression) -> bool {
    if let (ExpressionKind::Literal(a), ExpressionKind::Literal(b)) = (&a.node, &b.node) {
        return a == b;
    }
    binding_name(a).is_some() && binding_name(a) == binding_name(b)
}
