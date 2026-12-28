// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The reads a function a kernel calls makes of a buffer the call hands it.
//!
//! A kernel may pass one of its buffers whole to a function it calls, which
//! reads it in place. The function's body is walked as the kernel's is,
//! with each of its parameters bound to the form the call's argument has
//! in the kernel, so an index the function computes from its parameters is
//! read over the kernel's thread coordinates: `field[at - 1]` in `left`,
//! called as `left(seen, i)`, is a read of `seen[i - 1]`. A function that
//! hands the buffer on is walked the same way at that call, its own
//! parameters substituted. Each read found is the kernel's, at the call,
//! under the guards around the call and the function's own, and is compared
//! by the one index proof with every other access.
//!
//! A call the walk cannot see through reads the buffer at no index, which
//! is compared with nothing and refused beside a write: a callee with no
//! body the checker recorded, a call through anything but a function's
//! name, and a function already being walked, which calls itself.

use std::collections::HashSet;

use super::accesses::{Access, AccessKind, AccessOrigin};
use super::idle_threads::Effects;
use super::thread_indexes::Derivations;
use super::{KernelNames, KernelWalk};
use crate::ast::captures::collect_free_identifiers_excluding;
use crate::ast::expression::{bind_arguments_to_parameters, Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::types::TypeKind;
use crate::type_checker::{DeclaredFunction, TypeChecker};

impl TypeChecker {
    /// Records the reads the call `call` makes of `buffer`, the checked
    /// buffer it is handed whole as its `written`th argument `argument`:
    /// each read the callee's body makes of it, at the index the walk reads
    /// with the call's arguments in place of its parameters; else, where the
    /// walk cannot see through the call, one read at no index.
    pub(super) fn record_handed_buffer(
        &mut self,
        (call, written): (&Expression, usize),
        (buffer, argument): (&str, &Expression),
        walk: &mut KernelWalk,
    ) {
        if !walk.is_checked(buffer) {
            return;
        }
        let Some(reads) = self.reads_through_call(call, written, walk) else {
            walk.record(
                (AccessKind::Read, buffer),
                None,
                Some(argument),
                argument.span,
            );
            return;
        };
        let place = expression_text(call);
        for read in reads {
            let access = Access {
                buffer: buffer.to_string(),
                is_alias: walk.aliases.contains(buffer),
                scope: walk.scope_of(buffer),
                place: place.clone(),
                span: call.span,
                origin: AccessOrigin::Place,
                ..read
            };
            walk.accesses.push(access);
        }
    }

    /// Every access the body of the function `call` names makes to the
    /// parameter its `written`th argument binds, walked from the guards
    /// around the call with each parameter bound to its argument's form;
    /// `None` when the walk cannot see through the call.
    fn reads_through_call(
        &mut self,
        call: &Expression,
        written: usize,
        walk: &KernelWalk,
    ) -> Option<Vec<Access>> {
        let ExpressionKind::Call(callee, args) = &call.node else {
            return None;
        };
        let declared = self.declaration_called_by(callee)?.clone();
        if walk.calls.contains(&declared) {
            return None;
        }
        // TODO: a function declared after the one holding the kernel has no
        // body recorded yet, since the race check runs as the kernel's body
        // is checked, so a call to it reads the buffer at no index and a
        // race-free program is refused. Running the check once every
        // function body is checked would see it.
        let body = self.fn_analysis.function_bodies.get(&declared)?.clone();
        let parameters = self.parameter_names(callee)?;
        let names: Vec<&str> = parameters.iter().map(String::as_str).collect();
        let bound = bind_arguments_to_parameters(args, &names);
        let lent = *names.get(bound.get(written)?.0)?;
        let arguments = (bound.iter()).filter_map(|&(position, argument)| {
            let name = *names.get(position)?;
            (name != lent).then_some((name, argument))
        });
        let declared_parameters: HashSet<String> = parameters.iter().cloned().collect();
        let mut outside = collect_free_identifiers_excluding(&body, &declared_parameters);
        outside.extend(declared_parameters);
        let derived = walk.derived.for_callee(arguments, outside);
        let mut inner = walk.entering(declared, lent, derived);
        self.walk_statement(&body, &mut inner);
        Some(inner.accesses)
    }

    /// The names of the parameters of the function `callee` names, in order,
    /// at the signature the call was checked at.
    fn parameter_names(&self, callee: &Expression) -> Option<Vec<String>> {
        let TypeKind::Function(signature) = &self.get_type(callee.id)?.kind else {
            return None;
        };
        Some(
            (signature.params.iter())
                .map(|param| param.name.clone())
                .collect(),
        )
    }
}

impl KernelWalk {
    /// The walk of the body of `function`, called here and handed the
    /// buffer `lent` names there, its locals known as `derived` says: the
    /// accesses to `lent` are checked, under the guards around the call.
    fn entering(&self, function: DeclaredFunction, lent: &str, derived: Derivations) -> KernelWalk {
        let mut calls = self.calls.clone();
        calls.push(function);
        KernelWalk {
            names: KernelNames {
                buffers: HashSet::from([lent.to_string()]),
                atomics: HashSet::new(),
                outer: HashSet::new(),
                workgroup: HashSet::new(),
            },
            derived,
            aliases: HashSet::new(),
            guard: self.guard.clone(),
            accesses: Vec::new(),
            effects: Effects::default(),
            calls,
        }
    }
}
