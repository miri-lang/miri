// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which method calls write a constant.
//!
//! A constant is built anew wherever it is read, so a method that writes its
//! receiver, called on a constant or on a path into one (`T.sort()`,
//! `G[0].sort()`), writes a copy nobody reads: the write is never seen, and
//! it is refused (`MER_TYP_042`) with a repair that copies the constant into
//! a `var` and writes that.
//!
//! The type checker knows the scopes, so it records which mentions are of a
//! constant as it resolves them ([`ConstantMentions`]). Which methods write
//! their receiver is only known once every body is checked, so this pass
//! then reads the one walk of mentions ([`super::BodyWrites`]) and the one
//! rule of what writes ([`super::parameters::is_written`]) and refuses a
//! receiver mention that is both. An assignment into a constant is refused
//! where the assignment is checked, and an `out` argument where the call is,
//! so neither is reported a second time here.

use std::collections::HashMap;
use std::rc::Rc;

use super::parameters::is_written;
use super::{BodyWrites, Mention, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::place_reads::{index_spelling, steps_below};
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
    /// What the call spells after the constant's name, `[0].sort()`.
    rest: String,
    span: Span,
    source: Option<Rc<SourceOverride>>,
}

/// The method calls of every body of a program that write a constant.
#[derive(Debug, Default)]
pub struct ConstantWrites {
    writes: Vec<ConstantWrite>,
}

impl ConstantWrites {
    /// Records the calls among the mentions of `writes` that write a
    /// constant.
    pub(super) fn record(&mut self, writes: &BodyWrites, checker: &TypeChecker) {
        for mention in &writes.mentions {
            let Some(source) = checker
                .constant_mentions
                .mentions
                .get(&mention.expression.id)
            else {
                continue;
            };
            if let Some(call) = writing_call(mention, checker) {
                self.writes.push(ConstantWrite {
                    name: mention.name().to_string(),
                    rest: call_below_root(call),
                    span: call.span,
                    source: source.clone(),
                });
            }
        }
    }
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
    let arguments: Vec<String> = arguments.iter().map(index_spelling).collect();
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
                        "'{name}{rest}' writes the constant '{name}', which is built anew wherever it is read, so the write would never be seen",
                        name = write.name,
                        rest = write.rest,
                    ),
                    write.span,
                    constant_copy_help(&write.name, &write.rest),
                );
            });
        }
    }
}
