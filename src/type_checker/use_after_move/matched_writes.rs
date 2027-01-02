// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A write to the value a `match` reads ends the bindings its arm's patterns
//! read out of it.
//!
//! A payload binding reads the matched value's payload in place: it is a
//! borrow, kept alive by the matched place. Assigning that place, or a place
//! containing it, handing either to an `out` parameter, or calling on either
//! a method that writes its receiver replaces the value and releases the
//! payload the binding reads. A later use would read a released resource, or
//! need the binding to hold a reference of its own, a second holder whose
//! hook runs out of program order. So the write ends every payload binding
//! read out of the place it writes, and a later use of one whose type reaches
//! a drop hook is refused, with the repair: use the binding before the
//! write, or write after the match. A binding of a plain value shares the
//! old payload and is left alone.
//!
//! Places are compared as the containment check of a call compares them: two
//! paths from one root meet when every step they share names the same field
//! or indexes a collection at two indexes that may be equal. A write beside
//! the matched place, to a sibling field, leaves its bindings standing.
//!
//! A `for` loop's element binding over a place and that place's element
//! are one place spelled two ways: a write through either reaches a match on
//! the other ([`UseAfterMoveChecker::enter_loop_element`]).
//!
//! A method writes the fields of its receiver its writes land in
//! ([`ReceiverWrites::written_below`]): those it assigns through `self` or
//! through a payload slot reached from it, and those its calls, on a field
//! of `self`, on such a slot, or on `self` to another method, reach. So a
//! call ends the bindings read out of those fields and leaves the others
//! standing. A call counted as writing every field, a method never analysed
//! among them, is said to write its receiver whole, not the one field the
//! arm matched, which it may never touch.
//!
//! A binding written `Some(var cur)` names the payload in place rather than
//! reading it: the write replaces the payload `cur` names, whatever its
//! type, so a later use of `cur` is refused for every type, and so is
//! handing it to the call that makes the write, unless it is a number or a
//! `bool` the call is handed as a copy.
//!
//! A closure written as an argument of a call runs while the call does, so
//! what it writes the call writes: the arm's bindings end there, and one the
//! call is handed, or another of its closures captures, is refused like one
//! handed to a writing method ([`ClosureWrite`]).
//!
//! The consumption state carries the ending, so it flows through branches
//! and around loops the way a consumption does: a binding read again on the
//! next pass of a loop that writes the matched value is refused as well.

use std::collections::HashSet;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::place_path::path_root;
use crate::ast::types::TypeKind;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::error::type_error::{TypeError, TypeErrorKind};
use crate::type_checker::body_writes::ReceiverWrites;
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::place_key::{KeyStep, PlaceKey};
use crate::type_checker::place_reads::value_spelling;

use super::{argument_value, Consumed, ConsumedInfo, UseAfterMoveChecker};

/// A `match` arm whose body is being checked: the place its subject reads,
/// spelled and as a key, and the names its patterns bind.
pub(super) struct MatchedArm {
    pub(super) place: PlaceKey,
    pub(super) spelled: String,
    pub(super) bindings: HashSet<String>,
    /// The names among `bindings` written `var`, which name the payload
    /// in place (`Some(var cur)`).
    places: HashSet<String>,
}

/// The element binding of a `for` loop over a place, and the element slot
/// it names: the walked place with one element step, itself resolved
/// through the loops enclosing it.
pub(super) struct LoopElement {
    binding: String,
    slot: PlaceKey,
}

/// How a payload binding was ended: by a write to the value its arm
/// matched, or by a move of that value to another owner.
#[derive(Clone, Debug)]
pub(super) struct Ending {
    /// The matched value, as its arm spells it.
    scrutinee: String,
    /// The value holding the matched value the write is said to write,
    /// when a refusal names it instead: the receiver of a call counted as
    /// writing every field of it.
    holder: Option<String>,
    by_move: bool,
}

impl Ending {
    /// The consumption record of a binding this ended, at `span`, by what
    /// `spelled` names.
    fn info(&self, spelled: &str, span: crate::error::syntax::Span) -> ConsumedInfo {
        ConsumedInfo {
            by_fn: spelled.to_string(),
            at_span: span,
            chain: Vec::new(),
            open: None,
            ended: Some(self.clone()),
        }
    }

    /// What the write is said to write: `` `t` and so `t.root` `` for a
    /// write to the holder, else the matched value.
    fn written(&self) -> String {
        match &self.holder {
            Some(holder) => format!("`{holder}` and so `{}`", self.scrutinee),
            None => format!("`{}`", self.scrutinee),
        }
    }

    /// The place the write or move is said to reach, as a note at it
    /// spells it.
    fn written_place(&self) -> &str {
        self.holder.as_deref().unwrap_or(&self.scrutinee)
    }

    /// The refusal of a use, at `span`, of the binding `name` this ended,
    /// recorded in `info`; `is_place` when it names the payload in place.
    fn refusal(
        &self,
        (name, is_place): (&str, bool),
        info: &ConsumedInfo,
        span: crate::error::syntax::Span,
    ) -> TypeError {
        let verb = if self.by_move { "moves" } else { "writes" };
        let note = RelatedNote::at(
            format!("{} {verb} `{}` here", info.by_fn, self.written_place()),
            info.at_span,
        );
        if self.by_move {
            let scrutinee = self.scrutinee.as_str();
            return moved_scrutinee_error((name, scrutinee), &info.by_fn, span, note);
        }
        ended_binding_error((name, self, is_place), &info.by_fn, span, Some(note))
    }
}

/// A write the body of a closure makes of a value reached from outside it,
/// made again by the call the closure is an argument of.
pub(super) struct ClosureWrite<'a> {
    /// How many closures the write lies in.
    depth: usize,
    place: PlaceKey,
    fields: Option<&'a HashSet<String>>,
    written: Option<String>,
}

/// A write that ends payload bindings: what it writes, and how a refusal
/// names it.
struct Write<'e> {
    place: PlaceKey,
    /// The fields below `place` the write lands in, when it writes only
    /// those; `None` when it writes the whole place.
    fields: Option<&'e HashSet<String>>,
    /// How a refusal names `place`, when it names the place written rather
    /// than the matched value it holds: a call counted as writing every
    /// field of its receiver.
    written: Option<String>,
    spelled: String,
    span: crate::error::syntax::Span,
    /// The arguments of the call making the write, which the call reads
    /// while it writes.
    arguments: &'e [Expression],
}

impl Write<'_> {
    /// Whether the write, landing in `written`, its place resolved through
    /// the loops enclosing it, may reach `place`: the two meet, and a write
    /// landing only in some fields below the written place lands in the
    /// one `place` takes there, or `place` holds the written place.
    fn reaches(&self, written: &PlaceKey, place: &PlaceKey) -> bool {
        if !written.meets(place) {
            return false;
        }
        let Some(fields) = self.fields else {
            return true;
        };
        match place.steps.get(written.steps.len()) {
            Some(KeyStep::Field(field)) => fields.contains(field),
            Some(KeyStep::Element(_)) | None => true,
        }
    }
}

impl<'a> UseAfterMoveChecker<'a> {
    /// The key of the place `expression` names. Its root's scope is left
    /// unread: this pass follows each binding by name through the scopes it
    /// walks.
    fn key_of(&self, expression: &Expression) -> Option<PlaceKey> {
        PlaceKey::of(expression, |_| None, self.constant_indexes)
    }

    /// Enters a `for` loop over `iterable` binding `decls`: when the walked
    /// value is a place, its element binding names that place's element
    /// slot from here to the loop's end. Answers how many loops enclosed
    /// the loop, for leaving it.
    pub(super) fn enter_loop_element(
        &mut self,
        decls: &[crate::ast::statement::VariableDeclaration],
        iterable: &Expression,
    ) -> usize {
        let enclosing = self.loop_elements.len();
        let walked = self.key_of(super::walked_value(iterable));
        if let (Some(element), Some(walked)) = (decls.first(), walked) {
            let mut slot = self.resolved_place(walked);
            slot.steps.push(KeyStep::Element(None));
            self.loop_elements.push(LoopElement {
                binding: element.name.clone(),
                slot,
            });
        }
        enclosing
    }

    /// `place` with a root that is an enclosing loop's element binding
    /// replaced by the element slot it names, so the two spellings of one
    /// place meet.
    fn resolved_place(&self, place: PlaceKey) -> PlaceKey {
        let element =
            (self.loop_elements.iter().rev()).find(|element| element.binding == place.root.name);
        let Some(LoopElement { slot, .. }) = element else {
            return place;
        };
        let mut resolved = slot.clone();
        resolved.steps.extend(place.steps);
        resolved
    }

    /// Enters the arm `branch`, binding `bindings` out of the place
    /// `subject` reads, when the subject is a place; returns whether an arm
    /// was entered.
    pub(super) fn enter_matched_arm(
        &mut self,
        (subject, branch): (&Expression, &MatchBranch),
        bindings: &HashSet<String>,
    ) -> bool {
        let Some(place) = self.key_of(subject) else {
            return false;
        };
        let place = self.resolved_place(place);
        let mut places = HashSet::new();
        for pattern in &branch.patterns {
            collect_place_bindings(pattern, &mut places);
        }
        self.matched_arms.push(MatchedArm {
            place,
            spelled: value_spelling(subject),
            bindings: bindings.clone(),
            places,
        });
        true
    }

    /// Whether `name` is a binding an enclosing arm wrote `var`, naming
    /// its matched value's payload in place.
    fn names_payload_place(&self, name: &str) -> bool {
        (self.matched_arms.iter().rev())
            .find(|arm| arm.bindings.contains(name))
            .is_some_and(|arm| arm.places.contains(name))
    }

    /// Whether `value`, handed to a call writing the value the payload
    /// binding `name` was read out of, reads the released payload while the
    /// call runs: a resource, or anything but a number or a `bool` read
    /// through a binding that names the payload in place.
    fn reads_released_payload(&self, name: &str, value: &Expression) -> bool {
        if self.is_resource_expr(value) {
            return true;
        }
        let is_copied = (self.types.get(&value.id)).is_some_and(|ty| ty.kind.is_copy());
        self.names_payload_place(name) && !is_copied
    }

    /// `name` is bound afresh: it no longer names a payload binding, and a
    /// write through it no longer reaches a matched value rooted at the
    /// binding it shadows.
    pub(super) fn forget_matched_binding(&mut self, name: &str) {
        for arm in &mut self.matched_arms {
            arm.bindings.remove(name);
            arm.places.remove(name);
            if arm.place.root.name == name {
                arm.bindings.clear();
                arm.places.clear();
            }
        }
    }

    /// Refuses the assignment to `target`, a binding written `var` in a
    /// pattern, when an earlier write to its matched value ended it: the
    /// assignment stores into the slot the binding names, not into a
    /// variable of its own, and that slot was replaced. Called before the
    /// assignment rebinds the name, which forgets how it ended.
    pub(super) fn refuse_assignment_through_ended_place(
        &mut self,
        target: &Expression,
        consumed: &Consumed,
    ) {
        let Some(place) = self.written_place(target) else {
            return;
        };
        let write = Write {
            place,
            fields: None,
            written: None,
            spelled: format!("the assignment to `{}`", value_spelling(target)),
            span: target.span,
            arguments: &[],
        };
        self.refuse_write_through_ended_place(&write, consumed);
    }

    /// Ends the payload bindings the assignment to `target` writes.
    pub(super) fn end_bindings_assigned(&mut self, target: &Expression, consumed: &mut Consumed) {
        let Some(place) = self.written_place(target) else {
            return;
        };
        let write = Write {
            place,
            fields: None,
            written: None,
            spelled: format!("the assignment to `{}`", value_spelling(target)),
            span: target.span,
            arguments: &[],
        };
        self.record_closure_write((&write.place, Some(path_root(target).id)), None, None);
        self.end_written_bindings(&write, consumed);
    }

    /// Ends the payload bindings the call `call` of `callee` with `args`
    /// writes: through its receiver, when the method writes it, and through
    /// each argument bound to an `out` parameter, and through each closure
    /// written as an argument, whose writes are those recorded past the first
    /// `written_before` ([`Self::closure_writes`]).
    pub(super) fn end_bindings_written_by_call(
        &mut self,
        call: &Expression,
        (callee, args, written_before): (&Expression, &[Expression], usize),
        consumed: &mut Consumed,
    ) {
        if self.matched_arms.is_empty() {
            return;
        }
        let mut writes = Vec::new();
        if let Some((receiver, method, fields)) = self.written_receiver(callee) {
            if let Some(place) = self.key_of(receiver) {
                let root = path_root(receiver).id;
                let receiver = value_spelling(receiver);
                let spelled = format!("`{receiver}.{method}()`");
                let written = fields.is_none().then_some(receiver);
                writes.push((place, Some(root), fields, written, spelled));
            }
        }
        for argument in args {
            let value = argument_value(argument);
            let binds_out = (self.out_arguments)
                .and_then(|outs| outs.recorded_binding(call.id, value.id))
                .unwrap_or(false);
            if let Some(place) = self.key_of(value).filter(|_| binds_out) {
                let name = if let ExpressionKind::NamedArgument(name, _) = &argument.node {
                    format!("{name}: ")
                } else {
                    String::new()
                };
                let spelled = format!(
                    "`{}({name}out {})`",
                    callee_spelling(callee),
                    value_spelling(value)
                );
                let root = path_root(value).id;
                writes.push((place, Some(root), None, None, spelled));
            }
        }
        for closure in self.writes_of_closures(written_before) {
            let spelled = format!("`{}(..)`", callee_spelling(callee));
            writes.push((
                closure.place,
                None,
                closure.fields,
                closure.written,
                spelled,
            ));
        }
        for (place, root, fields, written, spelled) in writes {
            let write = Write {
                place,
                fields,
                written,
                spelled,
                span: call.span,
                arguments: args,
            };
            self.record_closure_write((&write.place, root), fields, write.written.as_ref());
            self.end_written_bindings(&write, consumed);
        }
    }

    /// The receiver and method name of the method call `callee`, when the
    /// method may write its receiver, with the fields below the receiver it
    /// writes when it writes only those. An enum changes only by replacing
    /// its whole value, so an enum's method, an optional's included, writes
    /// exactly when it replaces its receiver; a class's method writes what
    /// [`ReceiverWrites::written_below`] answers.
    fn written_receiver<'e>(&self, callee: &'e Expression) -> Option<WrittenReceiver<'e, 'a>> {
        let ExpressionKind::Member(receiver, method) = &callee.node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        let restored: &'a ReceiverWrites = self.vtable_calls.restored;
        let kind = &self.types.get(&receiver.id)?.kind;
        let fields = if let TypeKind::Option(_) = kind {
            let optional = self.repairs?.optional.as_ref()?;
            restored
                .replaces_receiver(&optional.name, method)
                .then_some(None)
        } else if let TypeKind::Custom(name, _) = kind {
            match self.type_definitions.get(name) {
                Some(TypeDefinition::Enum(_)) => {
                    restored.replaces_receiver(name, method).then_some(None)
                }
                Some(
                    TypeDefinition::Struct(_)
                    | TypeDefinition::Generic(_)
                    | TypeDefinition::Alias(_)
                    | TypeDefinition::Class(_)
                    | TypeDefinition::Trait(_),
                )
                | None => (restored.written_below(name, method)).map(|fields| fields.named()),
            }
        } else {
            None
        };
        Some((receiver, method.as_str(), fields?))
    }

    /// Records a write to `place`, which starts at the expression `root`, when
    /// it lies in a closure and the value written is reached from outside it.
    fn record_closure_write(
        &mut self,
        (place, root): (&PlaceKey, Option<usize>),
        fields: Option<&'a HashSet<String>>,
        written: Option<&String>,
    ) {
        let Some(closure) = self.closures.last() else {
            return;
        };
        let resolved = self.resolved_place(place.clone());
        let is_outside = resolved.root.name != place.root.name
            || root.is_none_or(|root| {
                closure.reads_from_outside(&place.root.name, root, self.capture_scopes)
            });
        if is_outside {
            self.closure_writes.push(ClosureWrite {
                depth: self.closures.len(),
                place: resolved,
                fields,
                written: written.cloned(),
            });
        }
    }

    /// Takes the writes recorded past the first `written_before` that lie in a
    /// closure the body analysed creates.
    fn writes_of_closures(&mut self, written_before: usize) -> Vec<ClosureWrite<'a>> {
        let depth = self.closures.len();
        let recorded = self.closure_writes.split_off(written_before);
        let (inner, own): (Vec<_>, Vec<_>) =
            recorded.into_iter().partition(|write| write.depth > depth);
        self.closure_writes.extend(own);
        inner
    }

    /// The place an assignment to `target` writes, when a payload binding
    /// is live to be ended by it.
    fn written_place(&self, target: &Expression) -> Option<PlaceKey> {
        if self.matched_arms.is_empty() {
            return None;
        }
        self.key_of(target)
    }

    /// Ends every payload binding `write` reaches: those of an arm whose
    /// subject place it meets, and of an arm whose subject is itself a
    /// binding ended here, each only while it is the binding its name
    /// stands for. Refuses a write through a payload slot whose matched
    /// value was moved or written since, and a resource binding the writing
    /// call reads.
    fn end_written_bindings(&mut self, write: &Write<'_>, consumed: &mut Consumed) {
        self.refuse_write_through_ended_place(write, consumed);
        let ended = self.bindings_ended_by(write);
        for (name, ending) in &ended {
            consumed
                .entry(name.clone())
                .or_insert_with(|| ending.info(&write.spelled, write.span));
        }
        for value in write.arguments.iter().map(argument_value) {
            self.refuse_captures_ended(value, (&ended, &write.spelled));
            let read = (self.key_of(value))
                .and_then(|key| ended.iter().find(|(n, _)| *n == key.root.name));
            let Some((name, ending)) = read else {
                continue;
            };
            if self.reads_released_payload(name, value) {
                let is_place = self.names_payload_place(name);
                let binding = (name.as_str(), ending, is_place);
                let error = lent_binding_error(binding, &write.spelled, value.span);
                self.errors.push(error);
            }
        }
    }

    /// Refuses each resource the closure `closure` captures that the call
    /// `spelled` it is an argument of ended: the closure reads it while the
    /// call runs.
    fn refuse_captures_ended(
        &mut self,
        closure: &Expression,
        (ended, spelled): (&[(String, Ending)], &str),
    ) {
        let captured = self.lent_closures.get(&closure.id);
        let read: Vec<(String, Span)> = (captured.into_iter().flatten())
            .map(|capture| (capture.name.clone(), capture.span))
            .collect();
        for (name, span) in read {
            if let Some((_, ending)) = ended.iter().find(|(written, _)| *written == name) {
                let is_place = self.names_payload_place(&name);
                let error = lent_binding_error((&name, ending, is_place), spelled, span);
                self.errors.push(error);
            }
        }
    }

    /// Refuses `write` when it writes through a binding naming a payload in
    /// place that an earlier write to its matched value ended: the payload
    /// it names was replaced, so the write would land in released memory.
    fn refuse_write_through_ended_place(&mut self, write: &Write<'_>, consumed: &Consumed) {
        let name = write.place.root.name.as_str();
        let Some(info) = consumed.get(name) else {
            return;
        };
        let Some(ending) = &info.ended else {
            return;
        };
        if !self.names_payload_place(name) {
            return;
        }
        let error = ending.refusal((name, true), info, write.span);
        self.push_refusal_once(error);
    }

    /// Ends every `var` payload slot a move of `value`, spelled
    /// `consumption`, reaches: a slot of an arm whose matched place the
    /// moved place meets, and of an arm matching a binding ended so, the
    /// way a write reaches them ([`Self::bindings_ended_by`]). The slot
    /// names a payload another owner now holds, so a later read or write
    /// through it is refused.
    pub(super) fn end_slots_moved(
        &mut self,
        value: &Expression,
        consumption: &str,
        consumed: &mut Consumed,
    ) {
        if self.matched_arms.is_empty() {
            return;
        }
        let Some(place) = self.key_of(value) else {
            return;
        };
        let moved = Write {
            place,
            fields: None,
            written: None,
            spelled: consumption.to_string(),
            span: value.span,
            arguments: &[],
        };
        for (name, ended) in self.bindings_ended_by(&moved) {
            if !self.names_payload_place(&name) {
                continue;
            }
            let ending = Ending {
                by_move: true,
                ..ended
            };
            consumed
                .entry(name)
                .or_insert_with(|| ending.info(consumption, value.span));
        }
    }

    /// Reports `error` unless the same refusal starts at the same place
    /// already: a call writing through a payload slot (`t.bump()`) reads the
    /// slot as its receiver too, and both refuse the one use.
    fn push_refusal_once(&mut self, error: TypeError) {
        let is_reported = (self.errors.iter())
            .any(|reported| reported.kind == error.kind && reported.span.start == error.span.start);
        if !is_reported {
            self.errors.push(error);
        }
    }

    /// The names `write` ends, outermost arm first, each ended as a write
    /// through the matched value the write reaches it through: its own
    /// arm's, or, for an arm matching a binding ended here, the one that
    /// binding was read out of; with the written value holding it, when a
    /// refusal names that instead ([`Write::written`]).
    fn bindings_ended_by(&self, write: &Write<'_>) -> Vec<(String, Ending)> {
        let mut ended: Vec<(String, Ending)> = Vec::new();
        let written = self.resolved_place(write.place.clone());
        for (depth, arm) in self.matched_arms.iter().enumerate() {
            let through = (ended.iter())
                .find(|(name, _)| *name == arm.place.root.name)
                .map(|(_, matched)| matched.clone());
            let holder =
                (write.written.as_ref()).filter(|_| written.steps.len() < arm.place.steps.len());
            let matched = match through {
                _ if write.reaches(&written, &arm.place) => Ending {
                    scrutinee: arm.spelled.clone(),
                    holder: holder.cloned(),
                    by_move: false,
                },
                Some(matched) => matched,
                None => continue,
            };
            let shadowed = |name: &String| {
                (self.matched_arms[depth + 1..].iter()).any(|inner| inner.bindings.contains(name))
            };
            for name in arm.bindings.iter().filter(|name| !shadowed(name)) {
                ended.push((name.clone(), matched.clone()));
            }
        }
        ended
    }

    /// Refuses the use `expression` of `name`, a payload binding a write
    /// recorded in `info` ended, when its type reaches a drop hook.
    pub(super) fn refuse_use_after_matched_write(
        &mut self,
        (name, expression): (&str, &Expression),
        info: &ConsumedInfo,
    ) {
        let Some(ending) = &info.ended else {
            return;
        };
        let is_place = self.names_payload_place(name);
        if !is_place && !self.is_resource_expr(expression) {
            return;
        }
        let error = ending.refusal((name, is_place), info, expression.span);
        self.push_refusal_once(error);
    }
}

/// A method call's receiver and method name, with the fields below the
/// receiver it writes when it writes only those.
type WrittenReceiver<'e, 'a> = (&'e Expression, &'e str, Option<&'a HashSet<String>>);

/// How a refusal names the function or method `callee` calls.
fn callee_spelling(callee: &Expression) -> String {
    if let ExpressionKind::Identifier(name, _) = &callee.node {
        return name.clone();
    }
    if let ExpressionKind::Member(receiver, method) = &callee.node {
        return format!("{}.{}", value_spelling(receiver), value_spelling(method));
    }
    "the call".to_string()
}

/// Every name `pattern` binds written `var`, at any depth.
fn collect_place_bindings(pattern: &Pattern, out: &mut HashSet<String>) {
    match pattern {
        Pattern::PlaceBinding(name) => {
            out.insert(name.clone());
        }
        Pattern::Tuple(parts) | Pattern::EnumVariant(_, parts) => {
            for part in parts {
                collect_place_bindings(part, out);
            }
        }
        Pattern::Member(inner, _) => collect_place_bindings(inner, out),
        Pattern::Identifier(_) | Pattern::Literal(_) | Pattern::Regex(_) | Pattern::Default => {}
    }
}

/// What a write to its matched value does to the payload binding `name`, as
/// a refusal says it: releases the resource it reads, or, for a binding
/// naming the payload in place (`is_place`), replaces the payload it names.
fn released_payload(name: &str, is_place: bool) -> String {
    if is_place {
        format!("`{name}` names that value's payload, which the write replaces")
    } else {
        format!("the write releases the resource `{name}` reads")
    }
}

/// The refusal of a use, at `span`, of the payload binding `name` read out
/// of `scrutinee` after `write` wrote it; `is_place` when the binding names
/// the payload in place.
fn ended_binding_error(
    (name, scrutinee, is_place): (&str, &Ending, bool),
    write: &str,
    span: crate::error::syntax::Span,
    note: Option<RelatedNote>,
) -> TypeError {
    let released = released_payload(name, is_place);
    let message = format!(
        "`{name}` is used after {write} writes {}, the value its arm matched: {released}",
        scrutinee.written()
    );
    let help = format!(
        "use `{name}` before {write}, or write `{}` after the match",
        scrutinee.scrutinee
    );
    refusal(message, help, span, note)
}

/// The refusal of a use, at `span`, of the payload slot `name` of
/// `scrutinee` after `consumption` moved the value it is reached from.
fn moved_scrutinee_error(
    (name, scrutinee): (&str, &str),
    consumption: &str,
    span: crate::error::syntax::Span,
    note: RelatedNote,
) -> TypeError {
    let message = format!(
        "`{name}` is used after {consumption} moves `{scrutinee}`, the value its arm matched: `{name}` names that value's payload, which now belongs to another owner"
    );
    let help = format!("use `{name}` before {consumption}, or move `{scrutinee}` after the match");
    refusal(message, help, span, Some(note))
}

/// The refusal of handing the payload binding `name`, read out of
/// `scrutinee`, at `span`, to `call`, which writes `scrutinee`; `is_place`
/// when the binding names the payload in place.
fn lent_binding_error(
    (name, scrutinee, is_place): (&str, &Ending, bool),
    call: &str,
    span: crate::error::syntax::Span,
) -> TypeError {
    let released = released_payload(name, is_place);
    let message = format!(
        "`{name}` is handed to {call}, which writes {}, the value its arm matched: {released} while the call holds it",
        scrutinee.written()
    );
    let help = format!(
        "read what the call needs from `{name}` before it, or write `{}` after the match",
        scrutinee.scrutinee
    );
    refusal(message, help, span, None)
}

/// A refusal of a payload binding a write to its matched value ended.
fn refusal(
    message: String,
    help: String,
    span: crate::error::syntax::Span,
    note: Option<RelatedNote>,
) -> TypeError {
    TypeError {
        kind: TypeErrorKind::Coded {
            code: DiagnosticCode::OwnPayloadUsedAfterMatchedWrite,
            message,
            help: Some(help),
            expected: None,
            actual: None,
        },
        span,
        source_override: None,
        repair: None,
        related: note.into_iter().collect(),
    }
}
