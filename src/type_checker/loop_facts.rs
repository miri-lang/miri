// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What the type checker knows of a program's `for` loops: the place each
//! one walks ([`LoopPlaces`]), every mention of a loop's binding
//! ([`LoopBindingMentions`]), which loops bind their element slot
//! ([`LoopWrites`]), and which writes through a loop's place were refused
//! where they are checked. Every reader takes this one object, so a pass
//! that needs only the loops is handed only the loops.

use std::collections::HashSet;

use crate::type_checker::body_writes::{LoopBindingMentions, LoopWrites};
use crate::type_checker::context::ForVariable;
use crate::type_checker::loop_places::LoopPlaces;

/// Every fact the type checker records about a program's `for` loops.
#[derive(Debug, Default)]
pub(crate) struct LoopFacts {
    /// The place each `for` statement's bindings name, decided as the
    /// statement is checked.
    pub places: LoopPlaces,
    /// Every mention of a `for` loop's immutable binding, recorded as names
    /// are resolved.
    pub mentions: LoopBindingMentions,
    /// The `for` statements whose binding is the element slot itself,
    /// settled once every body is checked.
    pub writes: LoopWrites,
    /// The id of the root of each written place whose write was refused
    /// where the assignment or the `out` argument is checked, so a refusal
    /// made once every body is checked does not refuse it again.
    site_refusals: HashSet<usize>,
}

impl LoopFacts {
    /// Whether the binding of the `for` statement `statement` is the element
    /// slot the loop is at ([`LoopWrites::binds_slot`]).
    pub fn binds_slot(&self, statement: usize) -> bool {
        self.writes.binds_slot(statement)
    }

    /// The loop variable the expression `id` mentions, when it mentions a
    /// loop's immutable binding.
    pub fn variable(&self, id: usize) -> Option<ForVariable> {
        self.mentions.variable(id)
    }

    /// Records that the write whose place starts at the expression `root`
    /// was refused where it is checked.
    pub fn record_site_refusal(&mut self, root: usize) {
        self.site_refusals.insert(root);
    }

    /// Whether the write whose place starts at the expression `root` was
    /// refused where it is checked.
    pub fn is_refused_at_site(&self, root: usize) -> bool {
        self.site_refusals.contains(&root)
    }
}
