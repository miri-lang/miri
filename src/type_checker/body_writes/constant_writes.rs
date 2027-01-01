// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which method calls write a constant.
//!
//! A constant is built anew wherever it is read, so a method that writes its
//! receiver, called on a constant or on a path into one (`T.sort()`,
//! `G[0].sort()`), writes a copy nobody reads: the write is never seen, and
//! it is refused (`MER_TYP_042`) with a repair that copies the constant into
//! a `var` and writes that. A loop's binding is the element it iterates, so
//! the same call on a binding whose place lies in a constant
//! (`for row in G: row.sort()`) is refused the same way, with a repair that
//! loops over the copy instead ([`super::loop_writes::BoundMentions`]).
//!
//! The type checker knows the scopes, so it records which mentions are of a
//! constant as it resolves them ([`ConstantMentions`]). Which methods write
//! their receiver is only known once every body is checked, so this pass
//! then reads the one walk of mentions ([`super::BodyWrites`]) and the one
//! rule of what writes ([`super::parameters::is_written`]) and refuses a
//! receiver mention that is both. An assignment into a constant is refused
//! where the assignment is checked, and an `out` argument where the call is,
//! so neither is reported a second time here.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::loop_writes::BoundMentions;
use super::parameters::is_written;
use super::{BodyWrites, Mention, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::loop_places::{ResolvedPlace, RootKind};
use crate::type_checker::place_reads::{index_spelling, steps_below};
use crate::type_checker::use_after_move::walked_value;
use crate::type_checker::TypeChecker;

/// Every mention of a constant, by the id of the mentioning expression, with
/// the source it was checked in.
#[derive(Debug, Default)]
pub struct ConstantMentions {
    mentions: HashMap<usize, Option<Rc<SourceOverride>>>,
    /// The source each mention was recorded under, shared by the mentions of
    /// one module.
    sources: HeldSources,
}

impl ConstantMentions {
    /// Records the expression `id` as a mention of a constant, checked while
    /// the source override `source` was in effect.
    pub(crate) fn record(&mut self, id: usize, source: Option<&SourceOverride>) {
        let source = self.sources.share(source);
        self.mentions.insert(id, source);
    }

    /// Whether the expression `id` mentions a constant.
    pub(crate) fn contains(&self, id: usize) -> bool {
        self.mentions.contains_key(&id)
    }
}

/// A method call that writes a constant.
#[derive(Debug)]
struct ConstantWrite {
    /// The constant's name.
    name: String,
    /// The call as the program spells it, `G[0].sort()`.
    spelled: String,
    /// The repair the refusal offers.
    help: String,
    span: Span,
    source: Option<Rc<SourceOverride>>,
}

/// The method calls of every body of a program that write a constant.
#[derive(Debug, Default)]
pub struct ConstantWrites {
    writes: Vec<ConstantWrite>,
    /// The id of the mention each refused write starts at.
    refused: HashSet<usize>,
}

impl ConstantWrites {
    /// Records the calls among the mentions of `writes` that write a
    /// constant.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
    ) {
        for mention in &writes.mentions {
            let mentions = &checker.constant_mentions.mentions;
            let write = match mentions.get(&mention.expression.id) {
                Some(source) => direct_write(mention, source, checker),
                None => (bound.place(mention))
                    .and_then(|place| loop_write(mention, (writes, place), checker)),
            };
            if let Some(write) = write {
                self.refused.insert(mention.expression.id);
                self.writes.push(write);
            }
        }
    }

    /// Whether the write `mention` makes is refused as a write to a
    /// constant.
    pub(super) fn refuses(&self, mention: &Mention) -> bool {
        self.refused.contains(&mention.expression.id)
    }
}

/// The write `mention` of a constant, checked in `source`, makes as the
/// root of a writing method call's receiver.
fn direct_write(
    mention: &Mention,
    source: &Option<Rc<SourceOverride>>,
    checker: &TypeChecker,
) -> Option<ConstantWrite> {
    let call = writing_call(mention, checker)?;
    let name = mention.name();
    let rest = call_below_root(call);
    Some(ConstantWrite {
        name: name.to_string(),
        spelled: format!("{name}{rest}"),
        help: constant_copy_help(name, &rest),
        span: call.span,
        source: source.clone(),
    })
}

/// The write `mention` of a loop binding whose place lies in a constant
/// makes as the root of a writing method call's receiver, refused in the
/// source the constant's mention in the outermost loop was checked in.
fn loop_write(
    mention: &Mention,
    (writes, place): (&BodyWrites, &ResolvedPlace),
    checker: &TypeChecker,
) -> Option<ConstantWrite> {
    if place.root.kind != RootKind::Constant {
        return None;
    }
    let call = writing_call(mention, checker)?;
    let mentions = &checker.constant_mentions.mentions;
    let source = mentions.get(&place.root.expression)?;
    let outermost = writes.loops.get(&place.loops.first()?.statement)?;
    let bindings: Vec<&str> = (outermost.decls.iter())
        .map(|decl| decl.name.as_str())
        .collect();
    let name = place.root.name.clone();
    let help = format!(
        "copy the constant into a 'var' and loop over that: 'var value = {name}', then 'for {} in value{}'",
        bindings.join(", "),
        steps_below(walked_value(outermost.iterable), None),
    );
    Some(ConstantWrite {
        spelled: format!("{}{}", mention.name(), call_below_root(call)),
        name,
        help,
        span: call.span,
        source: source.clone(),
    })
}

/// The method call `mention` is the receiver's root of, when the call writes
/// its receiver.
fn writing_call<'b>(mention: &Mention<'b>, checker: &TypeChecker) -> Option<&'b Expression> {
    let Some(Role::Receiver { call, .. }) = mention.role else {
        return None;
    };
    is_written(checker, mention).then_some(call)
}

/// The repair for a write to the constant `name`, `rest` being what the
/// write spells after the name (`[0] = …`, `.sort()`): copy the constant
/// into a `var` and write that instead.
pub(crate) fn constant_copy_help(name: &str, rest: &str) -> String {
    format!(
        "copy the constant into a 'var' and write that: 'var value = {name}', then 'value{rest}'"
    )
}

/// What the method call `call` spells after the root of its receiver, as
/// the program writes it: `[0].sort()` for `G[0].sort()`, `.set(0, 9)` for
/// `T.set(0, 9)`.
fn call_below_root(call: &Expression) -> String {
    let ExpressionKind::Call(callee, arguments) = &call.node else {
        return String::new();
    };
    let ExpressionKind::Member(object, method) = &callee.node else {
        return String::new();
    };
    let arguments: Vec<String> = (arguments.iter().enumerate())
        .map(|(position, argument)| arguments.spelled(position, index_spelling(argument)))
        .collect();
    format!(
        "{}.{}({})",
        steps_below(object, None),
        method.node,
        arguments.join(", ")
    )
}

impl TypeChecker {
    /// Reports `MER_TYP_042` for each method call writing a constant, each in
    /// the source of the module it was checked in.
    pub(crate) fn report_constant_writes(&mut self, writes: ConstantWrites) {
        for write in writes.writes {
            self.report_in_source(write.source.as_deref(), |this| {
                this.report_error_with_help(
                    DiagnosticCode::TypImmutabilityViolation,
                    format!(
                        "'{spelled}' writes the constant '{name}', which is built anew wherever it is read, so the write would never be seen",
                        spelled = write.spelled,
                        name = write.name,
                    ),
                    write.span,
                    write.help,
                );
            });
        }
    }
}
