// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The writes a `for` loop's place refuses, decided once every body is
//! checked.
//!
//! A loop's binding is the element it iterates
//! ([`crate::type_checker::loop_places`]). Two writes follow from that and
//! are refused here, where which methods write their receiver is known:
//!
//! - A method, an assignment or an `out` argument that writes the binding
//!   of a loop over a value that is no place — a call's result, a tuple slot, an `Indexed` class read through
//!   `element_at`, an iterator — writes a copy nobody reads (`MER_TYP_099`),
//!   and so does one through a nested loop whose outer loop walks such a
//!   value. A map's key and a set's element are found by their hash, so a
//!   method writing one is refused as an assignment to one is
//!   (`MER_TYP_042`).
//! - While a body writes through its binding, a write in that body whose
//!   place overlaps the place the loop walks changes the collection whose
//!   elements the loop is writing, and is refused (`MER_TYP_100`). Places
//!   are compared step by step: two different fields are different places,
//!   two indexes may be equal. A write to the walked place, to a value it is
//!   part of, or to a place reaching its level through indexes that may be
//!   equal overlaps it; one below an element of it writes that element only.
//!
//! Both read the one walk ([`super::BodyWrites`]) and the one rule of what
//! writes ([`super::parameters::writes_through`]), with a method call
//! counted only when its method is shown to write its receiver
//! ([`super::Receivers::Proven`]): a refusal never rests on a write nothing
//! shows. A write refused where it is checked — an assignment or an `out`
//! argument into a binding nothing may write through, a write to a
//! constant — is not refused a second time here. An assignment or an `out`
//! argument through the binding of a loop over a value that is no place is
//! refused here as lost, like a method writing it.

use std::collections::HashSet;
use std::rc::Rc;

use super::loop_writes::LoopWrites;
use super::parameters::{writes_through, Receivers};
use super::{argument_value, BodyWrites, Loop, Mention, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::place_path::{path_links, PathLink};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::ForVariable;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::loop_places::{
    hashed_write_refusal, LoopPlace, NotAddressable, RootKind, Unplaced,
};
use crate::type_checker::place_reads::place_spelling;
use crate::type_checker::use_after_move::walked_value;
use crate::type_checker::TypeChecker;

/// One write a loop's place refuses.
#[derive(Debug)]
struct LoopRefusal {
    code: DiagnosticCode,
    message: String,
    help: String,
    span: Span,
    source: Option<Rc<SourceOverride>>,
}

/// The writes every body of a program makes that a loop's place refuses.
#[derive(Debug, Default)]
pub struct LoopRefusals {
    refusals: Vec<LoopRefusal>,
}

impl LoopRefusals {
    /// Records the writes among the mentions of `writes` that a loop's place
    /// refuses, `loops` holding the verdict of which loops are written.
    pub(super) fn record(
        &mut self,
        writes: &BodyWrites,
        checker: &TypeChecker,
        loops: &LoopWrites,
    ) {
        for mention in &writes.mentions {
            self.refusals.extend(lost_write(mention, writes, checker));
        }
        let mut written: Vec<(usize, &Loop)> = (writes.loops.iter())
            .filter(|(statement, _)| loops.proves(**statement))
            .map(|(statement, walked)| (*statement, walked))
            .collect();
        written.sort_by_key(|(_, walked)| walked.body.start);
        let mut refused = HashSet::new();
        for (statement, walked) in written {
            for change in changes(statement, walked, writes, checker) {
                if refused.insert(change.mention) {
                    self.refusals.push(change.refusal);
                }
            }
        }
    }
}

/// The refusal of `mention` when it writes a loop binding whose loop, or
/// an enclosing one, walks no place: as the receiver of a method writing
/// it, as the target of an assignment, or as an `out` argument.
fn lost_write(
    mention: &Mention,
    writes: &BodyWrites,
    checker: &TypeChecker,
) -> Option<LoopRefusal> {
    let write = LoopWrite::of(mention)?;
    let variable = checker
        .loop_binding_mentions
        .variable(mention.expression.id)?;
    let Err(unplaced) = checker.loop_places.resolve(variable) else {
        return None;
    };
    let walked = writes.loops.get(&unplaced.variable.statement)?;
    if walked.owner != mention.owner || !writes_through(checker, mention, Receivers::Proven) {
        return None;
    }
    let source = checker.loop_places.source(walked.iterable.id);
    let (code, message, help) = lost_write_words(unplaced, walked, (mention, &write))?;
    Some(LoopRefusal {
        code,
        message,
        help,
        span: write.site.span,
        source,
    })
}

/// A write through a loop binding as the program spells it: the place it
/// writes and the expression making the write — the method call, the
/// assignment, the callee taking the binding `out`.
struct LoopWrite<'b> {
    written: &'b Expression,
    site: &'b Expression,
    is_out_argument: bool,
}

impl<'b> LoopWrite<'b> {
    /// The opening of a refusal of this write through the binding
    /// `mention` names, up to the reason it is lost.
    fn head(&self, mention: &Mention) -> String {
        let through = if self.is_out_argument {
            " through its 'out' parameter"
        } else {
            ""
        };
        format!(
            "'{}' writes the loop binding '{}'{through}, but",
            expression_text(self.site),
            mention.name()
        )
    }

    /// The write `mention` makes, when it makes one.
    fn of(mention: &Mention<'b>) -> Option<Self> {
        let write = |written, site, is_out_argument| LoopWrite {
            written,
            site,
            is_out_argument,
        };
        match mention.role? {
            Role::Receiver { object, call, .. } => Some(write(object, call, false)),
            Role::Assigned { target, assignment } => Some(write(target, assignment, false)),
            Role::Argument {
                callee,
                arguments,
                index,
                ..
            } => {
                let argument = argument_value(arguments.get(index)?).0;
                Some(write(argument, callee, true))
            }
        }
    }
}

/// The code, message and help refusing `write`, a write through the loop
/// binding `mention` names, whose place stops at `unplaced`, a variable of
/// the loop `walked`.
fn lost_write_words(
    unplaced: Unplaced,
    walked: &Loop,
    (mention, write): (&Mention, &LoopWrite),
) -> Option<(DiagnosticCode, String, String)> {
    let iterable = expression_text(walked_value(walked.iterable));
    let head = write.head(mention);
    let tail = "so the write would be lost when the pass ends";
    let by_index = "iterate by index and write through the collection's own setter".to_string();
    let (message, help) = match unplaced.reason {
        NotAddressable::Expression | NotAddressable::TupleSlot => (
            format!("{head} '{iterable}' is no place a write can reach, {tail}"),
            format!(
                "bind it to a 'var' first: 'var items = {iterable}', then 'for {} in items'",
                binding_names(walked)
            ),
        ),
        NotAddressable::IndexedClass => (
            format!(
                "{head} the loop reads each element of '{iterable}' through 'element_at', {tail}"
            ),
            by_index,
        ),
        NotAddressable::Iterator => (
            format!("{head} the loop takes each element of '{iterable}' from its iterator, {tail}"),
            by_index,
        ),
        NotAddressable::MapKey | NotAddressable::SetElement => {
            let binding = walked.decls.get(unplaced.variable.position)?.name.as_str();
            let written = place_spelling(write.written).unwrap_or_else(|| binding.to_string());
            let refusal = hashed_write_refusal(unplaced.reason, binding, &written)?;
            let code = DiagnosticCode::TypImmutabilityViolation;
            return Some((code, refusal.message, refusal.help));
        }
        NotAddressable::Computed | NotAddressable::Position | NotAddressable::Device => {
            return None
        }
    };
    Some((DiagnosticCode::TypLoopWriteLost, message, help))
}

/// The variables `walked` declares, as the loop spells them.
fn binding_names(walked: &Loop) -> String {
    let names: Vec<&str> = (walked.decls.iter())
        .map(|decl| decl.name.as_str())
        .collect();
    names.join(", ")
}

/// A write that changes the place a written loop walks, with the mention
/// that writes it.
struct Change {
    mention: usize,
    refusal: LoopRefusal,
}

/// The writes in the body of the written loop `walked`, the `for`
/// statement `statement`, whose place overlaps the place it walks.
fn changes(
    statement: usize,
    walked: &Loop,
    writes: &BodyWrites,
    checker: &TypeChecker,
) -> Vec<Change> {
    let Some((position, root)) = element_variable(statement, checker) else {
        return Vec::new();
    };
    let iterable = walked_value(walked.iterable);
    let Some(iterated) = named_place(iterable, writes, checker) else {
        return Vec::new();
    };
    let source = checker.loop_places.source(walked.iterable.id);
    let Some(binding) = walked.decls.get(position.position) else {
        return Vec::new();
    };
    let words = (expression_text(iterable), binding.name.as_str());
    let mentions = writes.mentions.get(walked.body.clone()).unwrap_or_default();
    (mentions.iter())
        .filter(|mention| mention.owner == walked.owner)
        .filter(|mention| !is_refused_where_checked(mention, root, checker))
        .filter(|mention| writes_through(checker, mention, Receivers::Proven))
        .filter_map(|mention| {
            let written = written_place(mention)?;
            let place = named_place(written, writes, checker)?;
            overlaps(&iterated, &place).then(|| Change {
                mention: mention.expression.id,
                refusal: change_refusal(written, mention, &words, source.clone()),
            })
        })
        .collect()
}

/// The refusal of the write `mention` makes to `written`, a place the loop
/// over `iterated` with the binding `binding` walks, or one it is part of.
fn change_refusal(
    written: &Expression,
    mention: &Mention,
    (iterated, binding): &(String, &str),
    source: Option<Rc<SourceOverride>>,
) -> LoopRefusal {
    let place = place_spelling(written).unwrap_or_else(|| expression_text(written));
    let span = match mention.role {
        Some(Role::Receiver { call, .. }) => call.span,
        Some(Role::Assigned { .. } | Role::Argument { .. }) | None => written.span,
    };
    LoopRefusal {
        code: DiagnosticCode::TypIteratedPlaceChanged,
        message: format!(
            "Cannot change '{place}' while the loop over '{iterated}' writes its elements through '{binding}'"
        ),
        help: "collect the changes in a list, then apply them after the loop".to_string(),
        span,
        source,
    }
}

/// The loop variable of the `for` statement `statement` that names its
/// element, with the kind of binding the place it names starts at.
fn element_variable(statement: usize, checker: &TypeChecker) -> Option<(ForVariable, RootKind)> {
    let position = match checker.loop_places.place(statement)? {
        LoopPlace::Addressable(_) => 0,
        LoopPlace::MapValue(_) => 1,
        LoopPlace::NotAddressable(_) => return None,
    };
    let variable = ForVariable {
        statement,
        position,
    };
    let place = checker.loop_places.resolve(variable).ok()?;
    Some((variable, place.root.kind))
}

/// Whether the write `mention` makes is refused where it is checked: an
/// assignment or an `out` argument when the walked place starts at a
/// binding nothing may write through, and any write into a constant. Over
/// any other root every write takes part in the overlap rule; one through
/// the loop's binding lands below the walked level, so it never overlaps.
fn is_refused_where_checked(mention: &Mention, root: RootKind, checker: &TypeChecker) -> bool {
    let is_store = || match mention.role {
        Some(Role::Assigned { .. }) => true,
        Some(Role::Argument {
            callee,
            arguments,
            index,
            ..
        }) => super::binds_out_parameter(checker, callee, arguments, index),
        Some(Role::Receiver { .. }) | None => false,
    };
    match root {
        RootKind::Constant => true,
        RootKind::Let | RootKind::LentParameter => is_store(),
        RootKind::Var | RootKind::OutParameter | RootKind::Receiver | RootKind::LoopVariable(_) => {
            false
        }
    }
}

/// The place the write `mention` makes lands in: an assignment's target, a
/// method call's receiver, an argument.
fn written_place<'b>(mention: &Mention<'b>) -> Option<&'b Expression> {
    match mention.role? {
        Role::Assigned { target, .. } => Some(target),
        Role::Receiver { object, .. } => Some(object),
        Role::Argument {
            arguments, index, ..
        } => arguments
            .get(index)
            .map(|argument| argument_value(argument).0),
    }
}

/// One step of a place as the program names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamedStep<'b> {
    /// A field, by name.
    Field(&'b str),
    /// An element or an entry, whose index or key may equal any other.
    Index,
}

/// A place as the program names it: the binding it starts at, by its name
/// and the scope declaring it, and its steps, a loop binding followed into
/// the place its loop walks.
struct NamedPlace<'b> {
    root: (&'b str, Option<usize>),
    steps: Vec<NamedStep<'b>>,
}

/// The place `expr` names, a loop binding at its root followed into an
/// element of the place its loop walks; `None` for what is no place.
fn named_place<'b>(
    expr: &'b Expression,
    writes: &BodyWrites<'b>,
    checker: &TypeChecker,
) -> Option<NamedPlace<'b>> {
    let (root, links) = path_links(expr);
    let ExpressionKind::Identifier(name, _) = &root.node else {
        return None;
    };
    let mut place = match checker.loop_binding_mentions.variable(root.id) {
        Some(variable) => {
            checker.loop_places.binding(variable).ok()?;
            let outer = writes.loops.get(&variable.statement)?;
            let mut place = named_place(walked_value(outer.iterable), writes, checker)?;
            place.steps.push(NamedStep::Index);
            place
        }
        None => NamedPlace {
            root: (name, checker.binding_scopes.get(&root.id).copied()),
            steps: Vec::new(),
        },
    };
    place.steps.extend(links.iter().map(named_step));
    Some(place)
}

/// The step `link` takes: a field by its name, any other step as one whose
/// index may equal any other.
fn named_step<'b>(link: &PathLink<'b>) -> NamedStep<'b> {
    if let PathLink::Member(_, field, _) = link {
        if let ExpressionKind::Identifier(field, _) = &field.node {
            return NamedStep::Field(field);
        }
    }
    NamedStep::Index
}

/// Whether a write to `written` changes `iterated`: both start at one
/// binding — one name declared in one scope, so a binding shadowing the
/// walked one is another — `written` is no longer than `iterated`, and no
/// step they share names two different fields.
fn overlaps(iterated: &NamedPlace, written: &NamedPlace) -> bool {
    iterated.root == written.root
        && written.steps.len() <= iterated.steps.len()
        && (iterated.steps.iter().zip(&written.steps)).all(|pair| match pair {
            (NamedStep::Field(one), NamedStep::Field(other)) => one == other,
            (NamedStep::Field(_) | NamedStep::Index, NamedStep::Index)
            | (NamedStep::Index, NamedStep::Field(_)) => true,
        })
}

impl TypeChecker {
    /// Reports each write a loop's place refuses, each in the source of the
    /// module it was checked in.
    pub(crate) fn report_loop_refusals(&mut self, refusals: LoopRefusals) {
        for refusal in refusals.refusals {
            self.report_in_source(refusal.source.as_deref(), |this| {
                this.report_error_with_help(
                    refusal.code,
                    refusal.message,
                    refusal.span,
                    refusal.help,
                );
            });
        }
    }
}
