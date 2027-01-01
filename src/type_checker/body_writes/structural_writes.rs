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
//! counted only when its method is shown to write its receiver: a refusal never
//! rests on a write nothing shows. A lost write is one a body the call runs
//! states ([`super::ReceiverWrites::states_write`]), so a method that hands
//! its receiver to a call reading it is none. A change to the walked place is
//! one shown the way the loop's own verdict is
//! ([`super::ReceiverWrites::shows_value_change`]), since the loop then reads
//! its elements in place. A write refused where it is checked — an assignment or an `out`
//! argument into a binding nothing may write through, a write to a
//! constant — is not refused a second time here. An assignment or an `out`
//! argument through the binding of a loop over a value that is no place is
//! refused here as lost, like a method writing it.

use std::collections::HashSet;
use std::rc::Rc;

use super::constant_writes::ConstantWrites;
use super::loop_writes::{BoundMentions, LoopWrites};
use super::parameters::writes_through;
use super::ReceiverWrites;
use super::{argument_value, BodyWrites, Loop, Mention, Role};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::operator::AssignmentOp;
use crate::ast::place_path::path_links;
use crate::ast::statement::RECEIVER_PARAM_NAME;
use crate::ast::types::BuiltinCollectionKind;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::ForVariable;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::loop_places::{
    hashed_write_refusal, NotAddressable, ResolvedPlace, Unplaced,
};
use crate::type_checker::place_key::{BindingKey, KeyStep, PlaceKey};
use crate::type_checker::place_reads::place_spelling;
use crate::type_checker::use_after_move::walked_value;
use crate::type_checker::writable_places::PlaceStep;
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
    /// refuses, the place each loop binding's mention names read off
    /// `bound`, `loops` holding the verdict of which loops are written and
    /// `constants` the writes refused as writes to a constant.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
        (loops, constants): (&LoopWrites, &ConstantWrites),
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
            let found = changes((statement, walked), (writes, bound), checker, constants);
            for change in found {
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
    let variable = checker.loops.variable(mention.expression.id)?;
    let Err(unplaced) = checker.loops.places.resolve(variable) else {
        return None;
    };
    let walked = writes.loops.get(&unplaced.variable.statement)?;
    if walked.owner != mention.owner
        || !writes_through(checker, mention, ReceiverWrites::states_write)
    {
        return None;
    }
    let source = checker.loops.places.source(walked.iterable.id);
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
    let iterable = || expression_text(walked_value(walked.iterable));
    let tail = "so the write would be lost when the pass ends";
    let by_index = || "iterate by index and write through the collection's own setter".to_string();
    let (message, help) = match unplaced.reason {
        NotAddressable::Expression | NotAddressable::TupleSlot => {
            let iterable = iterable();
            (
                format!(
                    "{} '{iterable}' is no place a write can reach, {tail}",
                    write.head(mention)
                ),
                format!(
                    "bind it to a 'var' first: 'var items = {iterable}', then 'for {} in items'",
                    binding_names(walked)
                ),
            )
        }
        NotAddressable::IndexedClass => (
            format!(
                "{} the loop reads each element of '{}' through 'element_at', {tail}",
                write.head(mention),
                iterable()
            ),
            by_index(),
        ),
        NotAddressable::Iterator => (
            format!(
                "{} the loop takes each element of '{}' from its iterator, {tail}",
                write.head(mention),
                iterable()
            ),
            by_index(),
        ),
        NotAddressable::MapKey | NotAddressable::SetElement => {
            let binding = mention.name();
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
/// statement `statement`, whose place overlaps the place it walks. A write
/// refused where it is checked — an assignment or an `out` argument into a
/// binding nothing may write through — or as a write to a constant is not
/// refused again.
fn changes(
    (statement, walked): (usize, &Loop),
    (writes, bound): (&BodyWrites, &BoundMentions),
    checker: &TypeChecker,
    constants: &ConstantWrites,
) -> Vec<Change> {
    let Some(variable) = checker.loops.places.element_variable(statement) else {
        return Vec::new();
    };
    let Some(binding) = walked.decls.get(variable.position) else {
        return Vec::new();
    };
    let Some(iterated) = walked_key(variable, checker) else {
        return Vec::new();
    };
    let iterable = walked_value(walked.iterable);
    let source = checker.loops.places.source(walked.iterable.id);
    let words = (expression_text(iterable), binding.name.as_str());
    let mentions = writes.mentions.get(walked.body.clone()).unwrap_or_default();
    (mentions.iter())
        .filter(|mention| mention.owner == walked.owner)
        .filter(|mention| !checker.loops.is_refused_at_site(mention.expression.id))
        .filter(|mention| !constants.refuses(mention))
        .filter_map(|mention| {
            let written = written_place(mention)?;
            let written = map_given_a_key(written, mention, checker).unwrap_or(written);
            let place = place_key(written, bound, checker)?;
            let changes = place.changes_walked(&iterated)
                && writes_through(checker, mention, ReceiverWrites::shows_value_change);
            changes.then(|| Change {
                mention: mention.expression.id,
                refusal: change_refusal(written, mention, &words, source.clone()),
            })
        })
        .collect()
}

/// The key of the collection the loop variable `variable` is the element
/// of: the place it names, read off the loop's place, without its own step.
fn walked_key(variable: ForVariable, checker: &TypeChecker) -> Option<PlaceKey> {
    let mut place = checker.loops.places.resolve(variable).ok()?;
    place.steps.pop();
    Some(resolved_key(&place, checker))
}

/// The key of `place`, a loop binding's place, an entry compared as an
/// element.
fn resolved_key(place: &ResolvedPlace, checker: &TypeChecker) -> PlaceKey {
    let mut key = binding_key(&place.root.name, place.root.expression, checker);
    key.steps.extend(place.steps.iter().map(key_step));
    key
}

/// The key of the binding `name`, as the expression `mention` names it: a
/// payload slot over a place reached from a `var`, an `out` parameter or
/// the receiver by the place it names, from that binding
/// ([`crate::type_checker::loop_places::LoopPlaces::mentioned_slot_place`]),
/// so a write through the slot and one through the matched place compare
/// alike; any other binding by the scope declaring it.
fn binding_key(name: &str, mention: usize, checker: &TypeChecker) -> PlaceKey {
    let scope = |expression: usize| checker.binding_scopes.get(&expression).copied();
    let Some(slot) = checker.loops.places.mentioned_slot_place(mention) else {
        let root = BindingKey {
            scope: scope(mention),
            name: name.to_string(),
        };
        return PlaceKey {
            root,
            steps: Vec::new(),
        };
    };
    let root = BindingKey {
        scope: scope(slot.root.expression),
        name: slot.root.name.clone(),
    };
    PlaceKey {
        root,
        steps: slot.steps.iter().map(key_step).collect(),
    }
}

/// The step of a key `step` takes, an entry compared as an element.
fn key_step(step: &PlaceStep) -> KeyStep {
    match step {
        PlaceStep::Field(field) => KeyStep::Field(field.to_string()),
        PlaceStep::Element(index) => KeyStep::Element(*index),
        PlaceStep::Entry => KeyStep::Element(None),
    }
}

/// The key of the place `place` names: a loop binding at its root followed
/// into the place it names, the element its loop walks or a part of it
/// ([`BoundMentions`]), any other binding as [`binding_key`] keys it. `None`
/// for an expression starting at no binding, and for a loop binding naming
/// no place.
pub(super) fn place_key(
    place: &Expression,
    bound: &BoundMentions,
    checker: &TypeChecker,
) -> Option<PlaceKey> {
    let (root, links) = path_links(place);
    let mut key = if checker.loops.variable(root.id).is_none() {
        let ExpressionKind::Identifier(name, _) = &root.node else {
            return None;
        };
        binding_key(name, root.id, checker)
    } else {
        resolved_key(bound.named_by(root.id)?, checker)
    };
    key.extend(&links, &checker.fn_analysis.constant_indexes)?;
    Some(key)
}

/// The key [`place_key`] gives the place `place` names, `super` and every
/// mention of `self` keyed alike: both name the one receiver a body has.
pub(super) fn receiver_place_key(
    place: &Expression,
    bound: &BoundMentions,
    checker: &TypeChecker,
) -> Option<PlaceKey> {
    rooted_key(place, checker, |root| {
        let key = resolved_key(bound.named_by(root.id)?, checker);
        Some(key)
    })
}

/// The key of the place `place` names, a loop binding followed into the
/// element its loop walks wherever it is mentioned: a closure borrowing a
/// resource reads the element itself, where it holds a copy of any other
/// value.
pub(super) fn captured_place_key(place: &Expression, checker: &TypeChecker) -> Option<PlaceKey> {
    rooted_key(place, checker, |root| {
        let variable = checker.loops.variable(root.id)?;
        let resolved = checker.loops.places.resolve(variable).ok()?;
        Some(resolved_key(&resolved, checker))
    })
}

/// The key of the place `place` names, a loop binding at its root keyed by
/// `loop_key`, the receiver alike however it is named.
fn rooted_key(
    place: &Expression,
    checker: &TypeChecker,
    loop_key: impl Fn(&Expression) -> Option<PlaceKey>,
) -> Option<PlaceKey> {
    let (root, links) = path_links(place);
    let mut key = if checker.loops.variable(root.id).is_some() {
        loop_key(root)?
    } else {
        let name = if matches!(root.node, ExpressionKind::Super) {
            RECEIVER_PARAM_NAME
        } else if let ExpressionKind::Identifier(name, _) = &root.node {
            name
        } else {
            return None;
        };
        binding_key(name, root.id, checker)
    };
    if key.root.name == RECEIVER_PARAM_NAME {
        key.root.scope = None;
    }
    key.extend(&links, &checker.fn_analysis.constant_indexes)?;
    Some(key)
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

/// The map a plain store into `written`, `m[key] = value` as `mention`
/// makes it, may add a key to: such a store changes the entries of `m`,
/// not only a value under one of them, as `m.set(key, value)` does.
fn map_given_a_key<'b>(
    written: &'b Expression,
    mention: &Mention<'b>,
    checker: &TypeChecker,
) -> Option<&'b Expression> {
    let Some(Role::Assigned { assignment, .. }) = mention.role else {
        return None;
    };
    let ExpressionKind::Assignment(_, AssignmentOp::Assign, _) = &assignment.node else {
        return None;
    };
    let ExpressionKind::Index(map, _) = &written.node else {
        return None;
    };
    let is_map = (checker.get_type(map.id))
        .is_some_and(|ty| ty.kind.as_builtin_collection() == Some(BuiltinCollectionKind::Map));
    is_map.then_some(map.as_ref())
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
