// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which `for` loops a body writes through the binding of.
//!
//! A loop's binding is the element it iterates
//! ([`crate::type_checker::loop_places`]), so a write through the binding is
//! a write to the iterated place. [`LoopWrites::binds_slot`] is the one
//! answer to whether a loop's binding is the element slot itself: its body
//! is shown to write through the binding, and the binding names an element
//! a write lands in. Lowering binds such a loop to the slot, and every
//! refusal of a change to the walked place
//! ([`super::structural_writes`]) holds for it, since both read the same
//! verdict. Any other loop binds a copy of each element, whose reads agree
//! with the slot's.
//!
//! The type checker knows the scopes, so it records which mentions are of a
//! loop's immutable binding as it resolves them ([`LoopBindingMentions`]).
//! Which methods write their receiver is only known once every body is
//! checked, so this pass then reads the one walk of mentions
//! ([`super::BodyWrites`]) and the one rule of what writes
//! ([`super::parameters::writes_through`]), with a method call counted only
//! when its method is shown to write the receiver
//! ([`Receivers::Proven`]): a method nothing shows writes leaves the loop
//! binding a copy, so the refusals never rest on a write nothing shows.
//! A parameter's copy on entry counts any method that may write
//! ([`written_parameter_roots`], [`Receivers::Every`]): an unneeded copy
//! costs time, a missing one loses a write.
//!
//! A write through an inner loop's binding writes every enclosing loop's
//! binding its place nests in, so in `for row in grid: for cell in row:
//! cell.sort()` both loops are written. A loop binding a closure or a nested
//! function mentions is a value it captured, so a write there writes no
//! loop ([`mention_place`]).

use std::collections::{HashMap, HashSet};

use super::parameters::{writes_through, Receivers};
use super::{BodyWrites, Mention};
use crate::type_checker::context::ForVariable;
use crate::type_checker::loop_places::{LoopPlace, ResolvedPlace, RootKind};
use crate::type_checker::writable_places::PlaceStep;
use crate::type_checker::TypeChecker;

/// Every mention of a `for` loop's immutable binding, by the id of the
/// mentioning expression, with the loop variable it names.
#[derive(Debug, Default)]
pub struct LoopBindingMentions {
    mentions: HashMap<usize, ForVariable>,
}

impl LoopBindingMentions {
    /// The loop variable the expression `id` mentions, when it mentions an
    /// immutable one.
    pub(super) fn variable(&self, id: usize) -> Option<ForVariable> {
        self.mentions.get(&id).copied()
    }

    /// Records the expression `id` as a mention of the loop variable
    /// `variable`.
    pub(crate) fn record(&mut self, id: usize, variable: ForVariable) {
        self.mentions.insert(id, variable);
    }
}

/// The `for` statements every body of a program writes through the binding
/// of.
#[derive(Debug, Default)]
pub struct LoopWrites {
    /// The id of each `for` statement a write nothing over-approximates
    /// writes through the binding of ([`Receivers::Proven`]).
    proven: HashSet<usize>,
    /// The id of each statement among `proven` whose element binding names
    /// an element slot a write lands in.
    slots: HashSet<usize>,
}

impl LoopWrites {
    /// Whether the binding of the `for` statement `statement` is the element
    /// slot the loop is at: a body is shown to write through it, and it
    /// names an element of a list or an array reached from a binding by
    /// fields and elements, no constant and no map's entry on the way. The
    /// one answer lowering reads to bind it to the slot; every such loop is
    /// one [`Self::proves`] names, so the refusals of a change to its place
    /// hold for it.
    pub fn binds_slot(&self, statement: usize) -> bool {
        self.slots.contains(&statement)
    }

    /// Records the loops whose binding a mention among `writes` writes
    /// through, with every enclosing loop the binding's place nests in.
    pub(super) fn record(&mut self, writes: &BodyWrites, checker: &TypeChecker) {
        for (_, place) in written_places(writes, checker, Receivers::Proven) {
            for variable in place.loops {
                if self.proven.insert(variable.statement) && names_a_slot(checker, variable) {
                    self.slots.insert(variable.statement);
                }
            }
        }
    }

    /// Whether a write shown to write it, a method call counted only when
    /// its method is shown to write the receiver, writes through the binding
    /// of the `for` statement `statement`: what a refusal of a change to the
    /// iterated place reads.
    pub(super) fn proves(&self, statement: usize) -> bool {
        self.proven.contains(&statement)
    }
}

/// Whether the loop variable `variable` is the element of a list or an
/// array its loop walks, reached from a binding a write lands in: no
/// constant, which is built anew wherever it is read, and no map's entry.
fn names_a_slot(checker: &TypeChecker, variable: ForVariable) -> bool {
    let is_element = matches!(
        checker.loop_places.place(variable.statement),
        Some(LoopPlace::Addressable(_))
    ) && variable.position == 0;
    is_element
        && (checker.loop_places.resolve(variable)).is_ok_and(|place| {
            place.root.kind != RootKind::Constant && !place.steps.contains(&PlaceStep::Entry)
        })
}

/// The parameters the body `writes` walked writes through a loop binding
/// whose place starts at one, by the id of the body the write runs in and
/// the parameter's name.
pub(super) fn written_parameter_roots(
    writes: &BodyWrites,
    checker: &TypeChecker,
) -> Vec<(usize, String)> {
    let is_parameter = |kind| matches!(kind, RootKind::LentParameter | RootKind::OutParameter);
    (written_places(writes, checker, Receivers::Every))
        .filter(|(_, place)| is_parameter(place.root.kind))
        .map(|(mention, place)| (mention.owner, place.root.name))
        .collect()
}

/// Each mention among `writes` that writes through a loop binding, with the
/// place it writes.
fn written_places<'w, 'b>(
    writes: &'w BodyWrites<'b>,
    checker: &'w TypeChecker,
    receivers: Receivers,
) -> impl Iterator<Item = (&'w Mention<'b>, ResolvedPlace)> + 'w {
    (writes.mentions.iter()).filter_map(move |mention| {
        let place = mention_place(checker, writes, mention)?;
        writes_through(checker, mention, receivers).then_some((mention, place))
    })
}

/// The place `mention` names when it is of a `for` loop's immutable binding
/// whose place is known, followed through every enclosing loop to the
/// binding the outermost one walks; `None` for any other mention, and for
/// one in a closure or a nested function the loop's body declares, which
/// holds a copy it captured.
pub(crate) fn mention_place(
    checker: &TypeChecker,
    writes: &BodyWrites,
    mention: &Mention,
) -> Option<ResolvedPlace> {
    let id = mention.expression.id;
    let &variable = checker.loop_binding_mentions.mentions.get(&id)?;
    let place = checker.loop_places.resolve(variable).ok()?;
    let runs_in_loop_body = |variable: &ForVariable| {
        (writes.loops.get(&variable.statement)).is_some_and(|walked| walked.owner == mention.owner)
    };
    place.loops.iter().all(runs_in_loop_body).then_some(place)
}
