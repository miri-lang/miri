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
//! The borrow needs the binding to stay put while the call runs: another
//! operand of the same call that names a resource the closure captures —
//! handing it to a keeper, writing it through `out`, lending it beside the
//! closure — could change or release what the closure reads. Such a closure
//! keeps a count of its own for its captures, as before.

use std::collections::HashSet;

use crate::ast::captures::collect_free_identifiers_expr;
use crate::ast::expression::{Expression, ExpressionKind};

use super::{argument_value, UseAfterMoveChecker};

impl UseAfterMoveChecker<'_> {
    /// Records each closure among the `args` of a call through `callee`
    /// that captures a resource no other operand of the call — its receiver
    /// or another argument — names, as borrowing what it captures. A closure
    /// the call keeps is struck off again where the call consumes it.
    pub(super) fn record_lent_closures(&mut self, callee: &Expression, args: &[Expression]) {
        let receiver = match &callee.node {
            ExpressionKind::Member(object, _) => Some(object.as_ref()),
            _ => None,
        };
        for (position, arg) in args.iter().enumerate() {
            let closure = argument_value(arg);
            let Some(captured) = self.lent_closures.get(&closure.id) else {
                continue;
            };
            if captured.is_empty() {
                continue;
            }
            let names: HashSet<&str> = captured
                .iter()
                .map(|capture| capture.name.as_str())
                .collect();
            let others = (args.iter().enumerate())
                .filter(|(other, _)| *other != position)
                .map(|(_, other)| argument_value(other))
                .chain(receiver);
            // TODO: a resource lent to the same call beside the closure
            // (`apply2(fn() int: g.id, g)`, the callee only reading `g`)
            // could be borrowed too; telling it from one the call keeps or
            // writes needs the call's consumption verdicts, which come
            // after this point, so the closure keeps a count of its own.
            let shares_a_capture = others
                .flat_map(collect_free_identifiers_expr)
                .any(|name| names.contains(name.as_str()));
            if !shares_a_capture {
                (self.consumed_arguments.lent_closures).insert(closure.id);
            }
        }
    }
}
