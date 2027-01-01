// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which calls write a parameter the function was lent.
//!
//! A call lends its arguments, and only an `out` parameter is written for the
//! caller. A method that writes its receiver, called on a parameter declared
//! without `out` or on a path into one (`xs.push(1)`, `w.cells[0].clear()`),
//! would write a value the caller still holds or a copy it never sees, so the
//! call is refused (`MER_TYP_042`), as an assignment through the parameter is
//! where it is checked. So is a runtime entry point handed the parameter that
//! writes it in place. A loop's binding is the element it iterates
//! ([`super::loop_writes::BoundMentions`]), so a writing call on the binding
//! of a loop over a lent parameter is refused the same way.
//!
//! Which methods write is [`super::ReceiverWrites::stated_fields`], the answer
//! the calls lending what they write read too: a refusal rests on a write
//! some body states, never on one an analysis could not rule out. A method
//! called through a trait or a base class states what the body of any type
//! implementing or extending it states.
//!
//! NOTE: a method called on a value of a type parameter is not judged yet. It
//! is to be judged once per type the body is compiled for, as an instantiation
//! requirement: with `fn go<T extends Agent>(a T) int: a.step()`, `go(stone)`
//! is accepted when `Stone.step` only reads, and `go(robot)` refused at that
//! call when `Robot.step` writes. The union over implementors is for a trait-
//! typed parameter, whose body is chosen at run time; here it would refuse a
//! body for a type the function is never used at.
//!
//! NOTE: a runtime entry point held in a variable (`let r = miri_rt_reverse`,
//! then `r(l)`) is not judged either, and the write lands in a copy. The
//! value's type is to declare `out` what the entry point writes, so the call
//! through it spells `out` and writes through; a function type cannot declare
//! `out` yet.
//!
//! A resource the function keeps, which the call hands over, is no longer its
//! caller's ([`crate::type_checker::escape_analysis::EscapeSummary`]), so the
//! function writes it as its own.
//!
//! An atomic operation writes through a lent parameter: it is an intrinsic,
//! so no entry point's declaration makes it a write here. An `out` argument
//! is refused where the call's arguments are checked, and a captured
//! parameter as a write to the closure's copy
//! ([`super::LostCaptureWrites`]).
//!
//! The type checker knows the scopes, so it records which mentions are of a
//! lent parameter as it resolves them ([`LentMentions`]).

use std::collections::HashMap;
use std::rc::Rc;

use super::lent_holders::spelled as spelled_place;
use super::loop_writes::BoundMentions;
use super::parameters::{called_receiver, runtime_writes_argument};
use super::receiver::CalledReceiver;
use super::{argument_value, BodyWrites, Mention, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, OutInsertion, ParameterSlot, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::TypeChecker;

/// A mention of a parameter its function was lent.
#[derive(Debug)]
struct LentMention {
    /// Where the parameter is declared `out`, when the declaration can take
    /// the word alone.
    out_insertion: Option<OutInsertion>,
    /// Which parameter of a function it is; `None` for a lambda's.
    slot: Option<ParameterSlot>,
    /// The source the mention was checked in.
    source: Option<Rc<SourceOverride>>,
}

/// Every mention of a parameter declared without `out`, by the id of the
/// mentioning expression.
#[derive(Debug, Default)]
pub struct LentMentions {
    mentions: HashMap<usize, LentMention>,
    /// The source each mention was recorded under, shared by the mentions of
    /// one module.
    sources: HeldSources,
}

impl LentMentions {
    /// Records the expression `id` as a mention of the binding `info`
    /// describes, when that is a lent parameter, checked while the source
    /// override `source` was in effect.
    pub(crate) fn record(&mut self, id: usize, info: &SymbolInfo, source: Option<&SourceOverride>) {
        if info.is_lent_parameter() {
            let source = self.sources.share(source);
            let mention = LentMention {
                out_insertion: info.out_insertion.clone(),
                slot: info.parameter_slot.clone(),
                source,
            };
            self.mentions.insert(id, mention);
        }
    }
}

/// A call that writes a lent parameter.
#[derive(Debug)]
struct LentWrite {
    message: String,
    help: String,
    span: Span,
    repair: Option<RepairRequest>,
    source: Option<Rc<SourceOverride>>,
}

/// The calls of every body of a program that write a parameter the body's
/// function was lent.
#[derive(Debug, Default)]
pub struct LentWrites {
    writes: Vec<LentWrite>,
}

/// The call a mention makes a write through, when it makes one.
struct WritingCall<'b> {
    /// What writes: the method, or the runtime entry point.
    callee: &'b str,
    /// The place it writes, a path from the mention.
    place: &'b Expression,
    span: Span,
    /// The type whose subtypes' bodies state the write, when its own does
    /// not: a trait or a base class.
    through: Option<String>,
}

impl LentWrites {
    /// Records the calls among the mentions of `writes` that write a lent
    /// parameter, each loop binding's place read off `bound`. `context` holds
    /// what each function keeps.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
        context: &Context,
    ) {
        for mention in &writes.mentions {
            let (name, root) = match bound.place(mention) {
                Some(place) => (place.root.name.as_str(), place.root.expression),
                None => (mention.name(), mention.expression.id),
            };
            let lent = &checker.lent_mentions.mentions;
            let Some(parameter) = lent.get(&root) else {
                continue;
            };
            if checker.captured_mentions.contains(root) {
                continue;
            }
            let Some(call) = WritingCall::of(mention, checker) else {
                continue;
            };
            if is_kept(parameter, root, checker, context) {
                continue;
            }
            self.writes
                .push(call.refusal((name, root), parameter, checker));
        }
    }
}

impl<'b> WritingCall<'b> {
    /// The call `mention` is the receiver's root of, or an argument's, when
    /// some body states that it writes that receiver or argument.
    fn of(mention: &Mention<'b>, checker: &TypeChecker) -> Option<Self> {
        match mention.role? {
            Role::Receiver {
                object,
                method,
                call,
            } => {
                let ExpressionKind::Identifier(method, _) = &method.node else {
                    return None;
                };
                let receiver = called_receiver(checker, checker.get_type(object.id)?);
                let CalledReceiver::Owned { owner, .. } = &receiver else {
                    return None;
                };
                let writes = &checker.receiver_writes;
                writes.stated_fields(&receiver, method)?;
                let is_own = writes.states_itself(owner, method);
                Some(Self {
                    callee: method,
                    place: object,
                    span: call.span,
                    through: (!is_own).then(|| owner.clone()),
                })
            }
            Role::Argument {
                callee,
                arguments,
                index,
                through_cast,
                ..
            } => {
                let writes =
                    !through_cast && runtime_writes_argument(checker, callee, arguments, index);
                let ExpressionKind::Identifier(name, _) = &callee.node else {
                    return None;
                };
                let argument = arguments.get(index).filter(|_| writes)?;
                Some(Self {
                    callee: name,
                    place: argument_value(argument).0,
                    span: argument.span,
                    through: None,
                })
            }
            Role::Assigned { .. } => None,
        }
    }

    /// The refusal of the call, which writes the lent parameter `name`, the
    /// mention `root` names.
    fn refusal(
        &self,
        (name, root): (&str, usize),
        parameter: &LentMention,
        checker: &TypeChecker,
    ) -> LentWrite {
        let callee = self.callee;
        let place = spelled_place(self.place);
        let through = (self.through.as_ref())
            .map(|owner| format!(" in a type implementing or extending '{owner}'"))
            .unwrap_or_default();
        let ty = checker.get_type(root);
        let declared = ty.map(|ty| format!(" {}", spelled(ty))).unwrap_or_default();
        let is_resource = ty.is_some_and(|ty| checker.resource_types().holds(&ty.kind));
        let copied = if is_resource {
            String::new()
        } else {
            format!(", or copy it into a 'var' ('var copy = {name}') and write the copy")
        };
        let what = if place == name {
            "a parameter its caller lends".to_string()
        } else {
            format!("a place in '{name}', a parameter its caller lends")
        };
        LentWrite {
            message: format!(
                "'{callee}' writes '{place}'{through}, {what}: only a parameter declared 'out' is written for the caller"
            ),
            help: format!(
                "declare the parameter '{name}' 'out' ('{name} out{declared}') to write the caller's value{copied}"
            ),
            span: self.span,
            repair: (parameter.out_insertion.as_ref())
                .and_then(|insertion| checker.out_repair(insertion)),
            source: parameter.source.clone(),
        }
    }
}

/// Whether `parameter`, which the expression `root` names, is a resource its
/// function keeps: the call handed it over, so no caller holds it.
fn is_kept(parameter: &LentMention, root: usize, checker: &TypeChecker, context: &Context) -> bool {
    let is_resource =
        (checker.get_type(root)).is_some_and(|ty| checker.resource_types().holds(&ty.kind));
    is_resource
        && (parameter.slot.as_ref())
            .and_then(|slot| Some((slot, context.escape_summaries.get(&*slot.function)?)))
            .is_some_and(|(slot, summary)| summary.direct_escapes.contains(&slot.index))
}

impl TypeChecker {
    /// Reports `MER_TYP_042` for each call writing a lent parameter, each in
    /// the source of the module it was checked in.
    pub(crate) fn report_lent_writes(&mut self, writes: LentWrites) {
        for write in writes.writes {
            self.report_in_source(write.source.as_deref(), |this| {
                this.report_error_with_help_and_optional_repair(
                    DiagnosticCode::TypImmutabilityViolation,
                    write.message,
                    write.span,
                    write.help,
                    write.repair,
                );
            });
        }
    }
}
