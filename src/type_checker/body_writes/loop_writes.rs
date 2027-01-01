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
//! ([`ReceiverWrites::shows_value_change`]): a method nothing shows writes leaves the loop
//! binding a copy, so the refusals never rest on a write nothing shows.
//! A parameter's copy on entry counts any method that may write
//! ([`written_parameter_roots`], [`ReceiverWrites::may_change_value`]): an unneeded copy
//! costs time, a missing one loses a write.
//!
//! A write through an inner loop's binding writes every enclosing loop's
//! binding its place nests in, so in `for row in grid: for cell in row:
//! cell.sort()` both loops are written. A loop binding a closure or a nested
//! function mentions is a value it captured, so a write there writes no
//! loop ([`mention_place`]).

use std::collections::{HashMap, HashSet};

use super::parameters::writes_through;
use super::receiver::ReceiverQuestion;
use super::ReceiverWrites;
use super::{BodyWrites, Mention};
use crate::type_checker::context::ForVariable;
use crate::type_checker::loop_facts::LoopFacts;
use crate::type_checker::loop_places::{ResolvedPlace, RootKind};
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
    pub(crate) fn variable(&self, id: usize) -> Option<ForVariable> {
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
    /// The id of each `for` statement whose binding a body writes through,
    /// a method call counted only when its method is shown to change the
    /// value of its receiver ([`ReceiverWrites::shows_value_change`]).
    proven: HashSet<usize>,
    /// The id of each statement among `proven` whose element binding names
    /// an element slot a write lands in.
    slots: HashSet<usize>,
}

impl LoopWrites {
    /// Whether the binding of the `for` statement `statement` is the element
    /// slot the loop is at: a body is shown to write through it, and it
    /// names an element of a list or an array, or the entry under a map's
    /// key, reached from a binding by fields, elements and entries, no
    /// constant on the way. The
    /// one answer lowering reads to bind it to the slot; every such loop is
    /// one [`Self::proves`] names, so the refusals of a change to its place
    /// hold for it.
    pub fn binds_slot(&self, statement: usize) -> bool {
        self.slots.contains(&statement)
    }

    /// Records the loops whose binding a mention among `writes` writes
    /// through, with every enclosing loop the binding's place nests in, the
    /// place each mention names read off `bound`.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
    ) {
        let question = ReceiverWrites::shows_value_change;
        for (_, place) in written_places((writes, bound), checker, question) {
            for &variable in &place.loops {
                let is_new = self.proven.insert(variable.statement);
                if is_new && checker.loops.places.names_a_slot(variable) {
                    self.slots.insert(variable.statement);
                }
            }
        }
    }

    /// Whether a body writes through the binding of the `for` statement
    /// `statement`, a method call counted only when its method is shown to
    /// change the value of its receiver: what a refusal of a change to the
    /// walked place reads.
    pub(super) fn proves(&self, statement: usize) -> bool {
        self.proven.contains(&statement)
    }
}

/// The place each mention of a loop binding in one body names, for the
/// mentions that may write it — an assignment's target, a method call's
/// receiver, an argument — by the id of the mentioning expression, each
/// resolved once ([`mention_place`]).
#[derive(Debug, Default)]
pub(crate) struct BoundMentions {
    places: HashMap<usize, ResolvedPlace>,
}

impl BoundMentions {
    /// The places the mentions of loop bindings among `writes` name, read
    /// off `loops`.
    pub(crate) fn of(writes: &BodyWrites, loops: &LoopFacts) -> Self {
        let places = (writes.mentions.iter())
            .filter(|mention| mention.role.is_some())
            .filter_map(|mention| {
                let place = mention_place(loops, writes, mention)?;
                Some((mention.expression.id, place))
            })
            .collect();
        Self { places }
    }

    /// The place `mention` names, when it is of a loop binding whose place
    /// is known and may write it.
    pub(crate) fn place(&self, mention: &Mention) -> Option<&ResolvedPlace> {
        self.named_by(mention.expression.id)
    }

    /// The place the mention written as the expression `id` names, as
    /// [`Self::place`] answers it.
    pub(super) fn named_by(&self, id: usize) -> Option<&ResolvedPlace> {
        self.places.get(&id)
    }
}

/// The parameters the body `writes` walked writes through a loop binding
/// whose place starts at one, by the id of the body the write runs in and
/// the parameter's name, the place each mention names read off `bound`.
pub(super) fn written_parameter_roots<'w>(
    (writes, bound): (&'w BodyWrites, &'w BoundMentions),
    checker: &'w TypeChecker,
) -> Vec<(usize, &'w str)> {
    let is_parameter = |kind| matches!(kind, RootKind::LentParameter | RootKind::OutParameter);
    (written_places((writes, bound), checker, ReceiverWrites::may_change_value))
        .filter(|(_, place)| is_parameter(place.root.kind))
        .map(|(mention, place)| (mention.owner, place.root.name.as_str()))
        .collect()
}

/// Each mention among `writes` that writes through a loop binding, as
/// `question` answers of a method call's receiver, with the place it
/// writes.
fn written_places<'w, 'b>(
    (writes, bound): (&'w BodyWrites<'b>, &'w BoundMentions),
    checker: &'w TypeChecker,
    question: ReceiverQuestion,
) -> impl Iterator<Item = (&'w Mention<'b>, &'w ResolvedPlace)> + 'w {
    (writes.mentions.iter()).filter_map(move |mention| {
        let place = bound.place(mention)?;
        writes_through(checker, mention, question).then_some((mention, place))
    })
}

/// The place `mention` names when it is of a `for` loop's immutable binding
/// whose place is known, followed through every enclosing loop to the
/// binding the outermost one walks; `None` for any other mention, and for
/// one in a closure or a nested function the loop's body declares, which
/// holds a copy it captured.
pub(crate) fn mention_place(
    loops: &LoopFacts,
    writes: &BodyWrites,
    mention: &Mention,
) -> Option<ResolvedPlace> {
    let variable = loops.variable(mention.expression.id)?;
    let place = loops.places.resolve(variable).ok()?;
    let runs_in_loop_body = |variable: &ForVariable| {
        (writes.loops.get(&variable.statement)).is_some_and(|walked| walked.owner == mention.owner)
    };
    place.loops.iter().all(runs_in_loop_body).then_some(place)
}
