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
//! Which methods write is [`TypeChecker::stated_write_at`]: a refusal rests on
//! a write some body states, never on one an analysis could not rule out. A method
//! called through a trait or a base class states what the body of any type
//! implementing or extending it states.
//!
//! A method called on a value of a type parameter writes at some of the types
//! the body is compiled for and not at others. Each such call is stated as an
//! obligation of the parameter, and each site binding it is judged for the type
//! it binds ([`crate::type_checker::lent_methods`]).
//!
//! A call through a function value is judged by the value's type: what it
//! writes is declared `out` there, a runtime entry point's stated writes
//! included, so the argument is refused as any other `out` argument is, where
//! the call's arguments are checked.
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
use super::parameters::runtime_writes_argument;
use super::{argument_value, BodyWrites, InstanceWrite, Mention, ParameterCall, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::{DiagnosticCode, RepairRequest};
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, OutInsertion, ParameterSlot, SymbolInfo};
use crate::type_checker::diagnostics::{shown_type_name, spelled};
use crate::type_checker::held_sources::{HeldSources, SourceOverride};
use crate::type_checker::instantiation_requirements::GenericBodyId;
use crate::type_checker::lent_methods::{LentCall, LentMethod};
use crate::type_checker::writable_places::PlaceStep;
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
    /// The body a requirement of its own type parameters is stated against,
    /// for a parameter whose type spells one.
    body: Option<GenericBodyId>,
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
    /// override `source` was in effect, in the body `body` names when the
    /// parameter's type spells a type parameter.
    pub(crate) fn record(
        &mut self,
        (id, info): (usize, &SymbolInfo),
        source: Option<&SourceOverride>,
        body: Option<GenericBodyId>,
    ) {
        if info.is_lent_parameter() {
            let source = self.sources.share(source);
            let mention = LentMention {
                out_insertion: info.out_insertion.clone(),
                slot: info.parameter_slot.clone(),
                source,
                body,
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
    /// The calls on a value of a type parameter, each against the body whose
    /// parameter it is.
    by_parameter: Vec<(GenericBodyId, LentMethod)>,
}

/// What a mention of a lent parameter does to it through a call.
enum Written<'b> {
    /// The call writes it.
    Always(WritingCall<'b>),
    /// The call, of a method on a value of a type parameter or of an instance
    /// holding one, writes it where any of the calls it reaches on those
    /// parameters does.
    OnParameters(WritingCall<'b>, Vec<ParameterCall>),
}

/// The call a mention makes a write through, when it makes one.
struct WritingCall<'b> {
    /// What writes: the method, or the runtime entry point.
    callee: &'b str,
    /// The place it writes, a path from the mention.
    place: &'b Expression,
    span: Span,
    /// The id of the call.
    call: usize,
    /// Whose body states the write, when not the one the call names: that of
    /// a type below a trait or a base class, or of a value the receiver holds.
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
            let (name, root, walked) = match bound.place(mention) {
                Some(place) => {
                    let root = &place.root;
                    (root.name.as_str(), root.expression, &*place.steps)
                }
                None => (mention.name(), mention.expression.id, &[][..]),
            };
            let lent = &checker.lent_mentions.mentions;
            let Some(parameter) = lent.get(&root) else {
                continue;
            };
            if checker.captured_mentions.contains(root) {
                continue;
            }
            let Some(written) = Written::of(mention, checker) else {
                continue;
            };
            let is_kept = is_kept(parameter, context);
            let is_resource =
                (checker.get_type(root)).is_some_and(|ty| checker.resource_types().holds(&ty.kind));
            if is_kept && is_resource {
                continue;
            }
            match written {
                Written::Always(call) => {
                    let refusal = call.refusal((name, root, walked), parameter, checker);
                    self.writes.push(refusal);
                }
                Written::OnParameters(call, reached) => {
                    let Some(body) = &parameter.body else {
                        continue;
                    };
                    let stated =
                        call.obligations((name, root), (parameter, is_kept), reached, checker);
                    (self.by_parameter).extend(stated.into_iter().map(|lent| (body.clone(), lent)));
                }
            }
        }
    }
}

impl<'b> Written<'b> {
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
                let receiver = checker.get_type(object.id)?;
                let write = checker.stated_write_at(receiver, method);
                let through = |writer: &Type, writing: &str| {
                    let owner = checker.method_owner(writer).unwrap_or_default();
                    let is_own = checker.receiver_writes.states_itself(&owner, writing);
                    let is_called = writer.kind == receiver.kind && writing == method;
                    match (is_own, is_called) {
                        (true, true) => None,
                        (true, false) => Some(format!(" through '{}.{writing}'", spelled(writer))),
                        (false, _) => Some(format!(
                            " in a type implementing or extending '{}'",
                            shown_type_name(&owner)
                        )),
                    }
                };
                let writing = |through| WritingCall {
                    callee: method,
                    place: object,
                    span: call.span,
                    call: call.id,
                    through,
                };
                match write {
                    InstanceWrite::Never => None,
                    InstanceWrite::Stated { receiver, method } => {
                        Some(Self::Always(writing(through(&receiver, &method))))
                    }
                    InstanceWrite::OnParameters(calls) => {
                        // A call the checker refused is not one of any type.
                        let result = checker.get_type(call.id)?;
                        let is_refused = matches!(result.kind, TypeKind::Error);
                        (!is_refused).then(|| Self::OnParameters(writing(None), calls))
                    }
                }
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
                Some(Self::Always(WritingCall {
                    callee: name,
                    place: argument_value(argument).0,
                    span: argument.span,
                    call: callee.id,
                    through: None,
                }))
            }
            Role::Assigned { .. } => None,
        }
    }
}

impl WritingCall<'_> {
    /// The obligations the call, on the lent parameter `name` or a place in
    /// it, states of each type parameter in `reached`, whose type's method
    /// writes that place when it writes itself.
    fn obligations(
        &self,
        (name, root): (&str, usize),
        (parameter, is_kept): (&LentMention, bool),
        reached: Vec<ParameterCall>,
        checker: &TypeChecker,
    ) -> Vec<LentMethod> {
        let function = parameter
            .body
            .as_ref()
            .map(|(_, function)| function.clone());
        let is_own = (parameter.slot.as_ref())
            .is_some_and(|slot| function.as_deref() == Some(slot.function.name()));
        let call = Rc::new(LentCall {
            id: self.call,
            function: function.unwrap_or_default(),
            callee: self.callee.to_string(),
            place: spelled_place(self.place),
            name: name.to_string(),
            declared: checker.get_type(root).map(spelled).unwrap_or_default(),
            is_own,
            is_kept,
            span: self.span,
            source: parameter.source.clone(),
            out_insertion: parameter.out_insertion.clone(),
        });
        let is_called_itself = (checker.get_type(self.place.id))
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Generic(..)));
        (reached.into_iter())
            .map(|reached| LentMethod {
                parameter: reached.parameter,
                method: reached.method,
                is_called_itself,
                call: Rc::clone(&call),
            })
            .collect()
    }

    /// The refusal of the call, which writes the lent parameter `name`, the
    /// mention `root` names, `walked` the steps a loop takes from it to the
    /// binding the place starts at.
    fn refusal(
        &self,
        (name, root, walked): (&str, usize, &[PlaceStep]),
        parameter: &LentMention,
        checker: &TypeChecker,
    ) -> LentWrite {
        let callee = self.callee;
        let place = spelled_place(self.place);
        let through = self.through.as_deref().unwrap_or_default();
        let ty = checker.get_type(root);
        let declared = ty.map(|ty| format!(" {}", spelled(ty))).unwrap_or_default();
        let is_resource = ty.is_some_and(|ty| checker.resource_types().holds(&ty.kind));
        let is_copied =
            !is_resource && ty.is_some_and(|ty| checker.var_copies_place(ty, walked, self.place));
        let copied = if is_copied {
            format!(", or copy it into a 'var' ('var copy = {name}') and write the copy")
        } else {
            String::new()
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

/// Whether the function of `parameter` keeps it, so a resource passed for it
/// is handed over by the call, and no caller holds it.
fn is_kept(parameter: &LentMention, context: &Context) -> bool {
    (parameter.slot.as_ref())
        .and_then(|slot| Some((slot, context.escape_summaries.get(&*slot.function)?)))
        .is_some_and(|(slot, summary)| summary.direct_escapes.contains(&slot.index))
}

impl TypeChecker {
    /// Reports `MER_TYP_042` for each call writing a lent parameter, each in
    /// the source of the module it was checked in, and for each site binding a
    /// type parameter to a type such a call writes at.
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
        self.answer_lent_methods(writes.by_parameter);
    }
}
