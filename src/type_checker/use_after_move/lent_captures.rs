// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The resources a closure lent to a call only borrows.
//!
//! A closure written as an argument and passed to a call that does not keep
//! it lives only while the call runs, and only reads what it captures: the
//! binding it was built from keeps each resource it captures for the
//! closure's whole life, so the closure's environment holds no count of its
//! own for them (a capture is a keep unless the closure is non-escaping).
//! A closure the call keeps takes its resources over instead
//! ([`super::ConsumedArguments::captured_by`]).
//!
//! The borrow needs the binding to stay put while the call runs. A write the
//! call makes of a captured resource is refused
//! ([`crate::type_checker::body_writes`]), and lending the resource beside
//! the closure changes nothing, so only handing it to a keeper in the same
//! call could release what the closure reads. Such a closure keeps a count of
//! its own for its captures.

use std::collections::{HashMap, HashSet};

use crate::ast::expression::Expression;

use super::{argument_value, ConsumedInfo, UseAfterMoveChecker};

impl UseAfterMoveChecker<'_> {
    /// Records each closure among the `args` of a call that captures a
    /// resource as borrowing what it captures. A closure the call keeps, or
    /// one capturing a resource the call keeps
    /// ([`Self::forget_lent_closures`]), is struck off again where the call
    /// consumes it.
    pub(super) fn record_lent_closures(&mut self, args: &[Expression]) {
        for closure in args.iter().map(argument_value) {
            if (self.lent_closures.get(&closure.id)).is_some_and(|captured| !captured.is_empty()) {
                (self.consumed_arguments.lent_closures).insert(closure.id);
            }
        }
    }

    /// Strikes off each closure among the `args` of a call that captures a
    /// binding the call consumed: one in `consumed` and not in
    /// `consumed_before`.
    pub(super) fn forget_lent_closures(
        &mut self,
        args: &[Expression],
        consumed_before: &HashSet<String>,
        consumed: &HashMap<String, ConsumedInfo>,
    ) {
        for closure in args.iter().map(argument_value) {
            let captured = self.lent_closures.get(&closure.id);
            let is_taken = (captured.into_iter().flatten()).any(|capture| {
                consumed.contains_key(&capture.name) && !consumed_before.contains(&capture.name)
            });
            if is_taken {
                (self.consumed_arguments.lent_closures).remove(&closure.id);
            }
        }
    }
}
