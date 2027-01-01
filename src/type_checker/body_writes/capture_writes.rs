// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which writes in a closure or nested function would be lost.
//!
//! A closure holds a copy of each value it captures, made when the closure is
//! created, and every call starts over from it. A write to that copy is
//! therefore gone when the call ends, so it is refused where it is written
//! (`MER_TYP_090`).
//!
//! The type checker knows the scopes, so it records which mentions are of a
//! captured binding as it resolves them ([`CapturedMentions`]). This pass
//! then reads the one walk of mentions ([`super::BodyWrites`]) and the one
//! rule of what writes ([`super::parameters::is_written`]) and refuses a
//! mention that is both. A loop's binding is the element it iterates
//! ([`super::loop_writes::BoundMentions`]), so a write through the binding
//! of a loop over a captured value, the loop running in the closure, writes
//! that value and is refused the same way. A write through a class instance
//! or a trait-typed value somewhere along the written path, the loops'
//! iterables included, is allowed: the capture is a reference, and the
//! write persists.

use std::collections::HashMap;
use std::rc::Rc;

use super::loop_writes::BoundMentions;
use super::parameters::is_written;
use super::{argument_value, BodyWrites, Mention, Role};
use crate::ast::expression::Expression;
use crate::ast::place_path::path_links;
use crate::error::syntax::Span;
use crate::type_checker::context::{CapturedBinding, Context};
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::TypeChecker;

/// One mention of a binding a closure or nested function captures.
#[derive(Debug, Clone)]
struct CapturedMention {
    binding: CapturedBinding,
    source: Option<Rc<SourceOverride>>,
}

/// Every mention of a captured binding, by the id of the mentioning
/// expression.
#[derive(Debug, Default)]
pub struct CapturedMentions {
    mentions: HashMap<usize, CapturedMention>,
    /// The source each mention was recorded under, shared by the mentions of
    /// one module.
    sources: HeldSources,
}

impl CapturedMentions {
    /// Records the expression `id` as a mention of the captured `binding`,
    /// checked while the source override `source` was in effect.
    pub(crate) fn record(
        &mut self,
        id: usize,
        binding: CapturedBinding,
        source: Option<&SourceOverride>,
    ) {
        let source = self.sources.share(source);
        self.mentions
            .insert(id, CapturedMention { binding, source });
    }

    /// Whether the expression `id` mentions a captured binding.
    pub(super) fn contains(&self, id: usize) -> bool {
        self.mentions.contains_key(&id)
    }
}

/// A write to a captured value that would be lost when the call ends.
#[derive(Debug)]
pub struct LostCaptureWrite {
    name: String,
    span: Span,
    source: Option<Rc<SourceOverride>>,
}

/// The writes of every body of a program that would be lost.
#[derive(Debug, Default)]
pub struct LostCaptureWrites {
    writes: Vec<LostCaptureWrite>,
}

impl LostCaptureWrites {
    /// Records the writes of captured values among the mentions of `writes`.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
        context: &Context,
    ) {
        for mention in &writes.mentions {
            let Some((captured, through)) = captured_write(mention, (writes, bound), checker)
            else {
                continue;
            };
            if is_lost_write(mention, (captured.binding, &through), checker, context) {
                self.writes.push(LostCaptureWrite {
                    name: mention.name().to_string(),
                    span: mention.expression.span,
                    source: captured.source.clone(),
                });
            }
        }
    }
}

/// The captured binding a write `mention` makes would write, with the
/// iterable of each loop the write goes through to reach it: the binding
/// `mention` names, when it is captured, else the captured binding the
/// place of the loop binding it names starts at, the loop running in the
/// closure.
fn captured_write<'c, 'b>(
    mention: &Mention,
    (writes, bound): (&BodyWrites<'b>, &BoundMentions),
    checker: &'c TypeChecker,
) -> Option<(&'c CapturedMention, Vec<&'b Expression>)> {
    let captured = &checker.captured_mentions.mentions;
    if let Some(mention) = captured.get(&mention.expression.id) {
        return Some((mention, Vec::new()));
    }
    let place = bound.place(mention)?;
    let root = captured.get(&place.root.expression)?;
    let iterables = (place.loops.iter())
        .filter_map(|variable| writes.loops.get(&variable.statement))
        .map(|walked| walked.iterable)
        .collect();
    Some((root, iterables))
}

/// Whether `mention` of a captured binding writes the closure's own copy.
///
/// An assignment to a `let` binding already reports that it cannot be
/// assigned at all, so it is not reported a second time here; one to a
/// loop binding whose element an assignment lands in is reported here. A constant is
/// built anew wherever it is read, not held by the closure, and a write to
/// one is refused as a write to a constant ([`super::ConstantWrites`]).
fn is_lost_write(
    mention: &Mention,
    (binding, through): (CapturedBinding, &[&Expression]),
    checker: &TypeChecker,
    context: &Context,
) -> bool {
    let Some(role) = mention.role else {
        return false;
    };
    if checker.constant_mentions.contains(mention.expression.id) {
        return false;
    }
    let is_refused_assignment = matches!(role, Role::Assigned { .. })
        && !binding.mutable
        && !assigns_loop_element(mention, checker);
    let holds_reference = |place: &Expression| {
        let (_, links) = path_links(place);
        (links.iter()).any(|link| checker.holds_by_reference(link.holder(), context))
    };
    !is_refused_assignment
        && is_written(checker, mention)
        && !written_place(role).is_some_and(holds_reference)
        && !through.iter().any(|iterable| holds_reference(iterable))
}

/// Whether `mention` is of a `for` loop's binding an assignment through
/// which lands in the element it names: inside the loop such an assignment
/// is accepted, so inside a closure capturing the binding it is refused
/// here, as a write to the closure's copy.
fn assigns_loop_element(mention: &Mention, checker: &TypeChecker) -> bool {
    (checker.loops.mentions)
        .variable(mention.expression.id)
        .is_some_and(|variable| checker.loops.places.is_assignable(variable))
}

/// The place `role` writes. A write through a step of it that holds a
/// reference reaches the object that reference names rather than the
/// closure's copy.
fn written_place(role: Role<'_>) -> Option<&Expression> {
    match role {
        Role::Assigned { target, .. } => Some(target),
        Role::Receiver { object, .. } => Some(object),
        Role::Argument {
            arguments, index, ..
        } => arguments.get(index).map(|arg| argument_value(arg).0),
    }
}

impl TypeChecker {
    /// Reports `MER_TYP_090` for each write of a captured value, each in the
    /// source of the module it was checked in.
    pub(crate) fn report_lost_capture_writes(&mut self, lost: LostCaptureWrites) {
        for write in lost.writes {
            self.report_in_source(write.source.as_deref(), |this| {
                this.report_error_with_help(
                    crate::diagnostics::DiagnosticCode::TypCapturedValueWritten,
                    format!(
                        "a write to '{}' would be lost when the call ends: the closure holds its own copy, made when it was created",
                        write.name
                    ),
                    write.span,
                    "pass the state as an `out` parameter of the closure, or hold the state in a class: a closure that captures an instance shares it, so a write through it persists".to_string(),
                );
            });
        }
    }
}
