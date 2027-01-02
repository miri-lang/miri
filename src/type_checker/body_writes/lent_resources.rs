// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The calls that lend a resource beside a write of their own that may
//! release it, decided once every body is checked.
//!
//! A value an argument lends is the value from before the call. A resource
//! has no such value, since it has one owner and no copy: when the call
//! writes the place holding it, the callee reads a resource whose hook has
//! run. So the call is refused (`MER_TYP_066`) unless the two places are
//! proven apart.
//!
//! **What a call writes** ([`Write`]): the fields of its receiver the method
//! states a write of ([`super::ReceiverWrites::stated_fields`]), the place
//! each `out` argument names, and every place a closure written as an
//! argument writes. No other closure reaches a resource lent after it was
//! built: one bound to a name, stored or returned took over what it captured,
//! so a later mention is a use of a moved value (`MER_OWN_003`), and one that
//! came in as a parameter was written at a call held to this same rule. One
//! built into a later argument of the same call (`f(p.held, Keep(fn(): ..))`)
//! takes the owner over past the lend, which counts the resource.
//!
//! **What a call lends** ([`Lent`]): its receiver, every other argument, and
//! each resource a closure written as an argument captures, which the closure
//! only borrows. A closure reads what it captures while it runs, so two
//! closures of one call are not compared with each other.
//!
//! **Apart** is two places that part at two different fields or at two
//! different constant indexes ([`PlaceKey::meets`]). Any other two indexes
//! may be equal. A loop's binding and a payload slot are compared by the place
//! they name.
//!
//! A body declaring type parameters, or a default reading `self`, is compiled
//! once per copy, and a value of an open type is a resource only at some. So
//! the call is judged at every copy the program reaches, and refused when a
//! value it lends is a resource at one of them.
//!
//! A value holding the place written is refused for every type, by
//! [`super::lent_holders`] for a receiver and where the arguments are checked
//! for an `out` argument; what either refuses is left to it here.

use std::collections::HashSet;

use super::lent_holders::{
    is_resource_place, lent_places, names_one_place, spelled, written_field_spelling, LentHolder,
};
use super::parameters::{binds_out_parameter, called_receiver, writes_argument};
use super::structural_writes::captured_place_key;
use super::{argument_value, BodyWrites, Mention, Role, WrittenFields};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, StatementKind};
use crate::type_checker::expressions::calls::lends_holder_of_taken;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::instantiation_requirements::{free_function_owner, GenericBodyId};
use crate::type_checker::open_consumption::{copy_note, reached_resource_copy};
use crate::type_checker::place_key::{KeyStep, PlaceKey};
use crate::type_checker::TypeChecker;

/// What makes a write a call makes.
#[derive(Clone, Copy)]
enum Writer<'b> {
    /// The method, writing its receiver.
    Method(&'b str),
    /// The callee, through an `out` parameter.
    Out,
    /// A closure written as an argument.
    Closure,
}

/// A place a call writes.
struct Write<'b> {
    writer: Writer<'b>,
    place: &'b Expression,
    key: PlaceKey,
    /// The fields below `place` the write lands in, when it writes only
    /// those.
    fields: Option<WrittenFields>,
}

/// How a call lends a resource.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LentAs {
    Receiver,
    Argument,
    /// Captured by a closure written as an argument.
    Capture,
}

/// A resource a call lends.
struct Lent<'b> {
    lent_as: LentAs,
    place: &'b Expression,
    key: PlaceKey,
    /// The types of the copy of the body the value is a resource at, when it
    /// is one only at some copies.
    only_at: Option<String>,
}

/// How a lent resource stands to the place a call writes.
#[derive(Clone, Copy)]
enum Relation {
    /// At or below what the write replaces.
    Released,
    /// The place written itself, for certain.
    Same,
    /// The place written, when two indexes are equal.
    MaybeSame,
    /// A value holding the place written.
    Holds,
}

/// One call, with what it writes and lends.
struct Call<'b, 'c> {
    call: &'b Expression,
    callee: &'b Expression,
    arguments: &'b [Expression],
    writes: &'c BodyWrites<'b>,
    /// The body the call is written in, when a declaration names it.
    body: Option<&'c GenericBodyId>,
    checker: &'c TypeChecker,
}

/// The function or method `member` declares, `member` being the top-level
/// statement `statement` or one of the members it declares.
pub(super) fn declared_body(
    (statement, member): (&Statement, &Statement),
    checker: &TypeChecker,
) -> Option<GenericBodyId> {
    let StatementKind::FunctionDeclaration(function) = &member.node else {
        return None;
    };
    let declared = if let StatementKind::Class(class) = &statement.node {
        Some(class.name.as_ref())
    } else if let StatementKind::Struct(name, ..)
    | StatementKind::Enum(name, ..)
    | StatementKind::Trait(name, ..) = &statement.node
    {
        Some(name.as_ref())
    } else {
        None
    };
    let owner = match declared {
        Some(declared) => checker.type_identity_named_by(declared)?.to_string(),
        None => free_function_owner(&checker.statement_module(statement)),
    };
    Some((owner, function.name.clone()))
}

/// The refusal of each call among `writes` lending a resource a write of its
/// own may release, the calls `refused` names left out, each in the source
/// `source` names. `body` is the body `writes` is of.
pub(super) fn refusals(
    (writes, body): (&BodyWrites, Option<&GenericBodyId>),
    checker: &TypeChecker,
    refused: &HashSet<usize>,
    source: &impl Fn() -> Option<SourceOverride>,
) -> Vec<LentHolder> {
    (writes.effects.iter())
        .filter(|recorded| !refused.contains(&recorded.expression.id))
        .filter_map(|recorded| {
            let ExpressionKind::Call(callee, arguments) = &recorded.expression.node else {
                return None;
            };
            let call = Call {
                call: recorded.expression,
                callee,
                arguments,
                writes,
                body,
                checker,
            };
            call.refusal(source)
        })
        .collect()
}

impl<'b> Call<'b, '_> {
    /// The refusal of this call, when it lends a resource beside a write
    /// that may release it.
    fn refusal(&self, source: &impl Fn() -> Option<SourceOverride>) -> Option<LentHolder> {
        let written = self.written();
        if written.is_empty() {
            return None;
        }
        let lent = self.lent();
        written.iter().find_map(|write| {
            lent.iter().find_map(|lent| {
                let relation = self.relation(write, lent)?;
                let (message, help) = self.words(write, lent, relation);
                Some(LentHolder {
                    message,
                    help,
                    span: self.call.span,
                    source: source(),
                })
            })
        })
    }

    fn key(&self, place: &Expression) -> Option<PlaceKey> {
        captured_place_key(place, self.checker)
    }

    /// Every place the call writes.
    fn written(&self) -> Vec<Write<'b>> {
        let mut written = Vec::new();
        if let ExpressionKind::Member(object, method) = &self.callee.node {
            written.extend(self.method_write(object, method, Writer::Method));
        }
        for (index, argument) in self.arguments.iter().enumerate() {
            let (value, _) = argument_value(argument);
            if let ExpressionKind::Lambda(_) = &value.node {
                let mentions = self.mentions_in(value).iter();
                written.extend(mentions.filter_map(|mention| self.closure_write(mention)));
            } else if binds_out_parameter(self.checker, self.callee, self.arguments, index) {
                written.extend(self.key(value).map(|key| Write {
                    writer: Writer::Out,
                    place: value,
                    key,
                    fields: None,
                }));
            }
        }
        written
    }

    /// The write a call of `method` on `object` makes of it, when its body
    /// states one.
    fn method_write(
        &self,
        object: &'b Expression,
        method: &'b Expression,
        writer: impl Fn(&'b str) -> Writer<'b>,
    ) -> Option<Write<'b>> {
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        let owner = called_receiver(self.checker, self.checker.get_type(object.id)?);
        let fields = (self.checker.receiver_writes).stated_fields(&owner, method)?;
        Some(Write {
            writer: writer(method),
            place: object,
            key: self.key(object)?,
            fields: Some(fields),
        })
    }

    /// The write the mention `mention` makes in the body of a closure.
    fn closure_write(&self, mention: &Mention<'b>) -> Option<Write<'b>> {
        let whole = |place: &'b Expression| {
            Some(Write {
                writer: Writer::Closure,
                place,
                key: self.key(place)?,
                fields: None,
            })
        };
        match mention.role? {
            Role::Assigned { target, .. } => whole(target),
            Role::Receiver { object, method, .. } => {
                self.method_write(object, method, |_| Writer::Closure)
            }
            Role::Argument {
                callee,
                arguments,
                index,
                through_cast,
                ..
            } => {
                let writes = writes_argument(self.checker, callee, arguments, index, through_cast);
                writes.then(|| whole(argument_value(&arguments[index]).0))?
            }
        }
    }

    /// Every mention in the body of the closure `closure`.
    fn mentions_in(&self, closure: &Expression) -> &[Mention<'b>] {
        (self.writes.extents.get(&(closure as *const Expression)))
            .and_then(|extent| self.writes.mentions.get(extent.mentions.clone()))
            .unwrap_or_default()
    }

    /// The types of a copy of the body at which the value at `place`, no
    /// resource as the body reads it, is one.
    fn resource_copy(&self, place: &Expression) -> Option<String> {
        if is_resource_place(place, self.checker) {
            return None;
        }
        let ty = self.checker.get_type(place.id)?;
        let reached = self.checker.reached_program().copies();
        let copy = reached_resource_copy(self.body?, ty, (reached, self.checker.resource_types()))?;
        Some(copy.compiled_at())
    }

    /// Every resource the call lends at a place.
    fn lent(&self) -> Vec<Lent<'b>> {
        let mut lent = Vec::new();
        let mut lend = |place: &'b Expression, lent_as| {
            let only_at = self.resource_copy(place);
            if only_at.is_some() || is_resource_place(place, self.checker) {
                lent.extend(self.key(place).map(|key| Lent {
                    lent_as,
                    place,
                    key,
                    only_at,
                }));
            }
        };
        if let ExpressionKind::Member(object, _) = &self.callee.node {
            lend(object, LentAs::Receiver);
        }
        for (index, argument) in self.arguments.iter().enumerate() {
            let (value, _) = argument_value(argument);
            if let ExpressionKind::Lambda(_) = &value.node {
                for mention in self.mentions_in(value) {
                    lend(mention.expression, LentAs::Capture);
                }
            } else if !binds_out_parameter(self.checker, self.callee, self.arguments, index) {
                for place in lent_places(argument, self.checker) {
                    lend(place, LentAs::Argument);
                }
            }
        }
        lent
    }

    /// How `lent` stands to what `write` writes; `None` when the two are
    /// proven apart, when neither reads the other, and when the call is
    /// refused for the pair elsewhere.
    fn relation(&self, write: &Write, lent: &Lent) -> Option<Relation> {
        let is_one_party = match write.writer {
            Writer::Method(_) => lent.lent_as == LentAs::Receiver,
            Writer::Out => false,
            Writer::Closure => lent.lent_as == LentAs::Capture,
        };
        if is_one_party || !write.key.meets(&lent.key) {
            return None;
        }
        let depth = write.key.steps.len();
        let relation = match lent.key.steps.get(depth) {
            Some(KeyStep::Field(field)) => {
                let reaches = (write.fields.as_ref()).is_none_or(|fields| fields.covers(field));
                return reaches.then_some(Relation::Released);
            }
            Some(KeyStep::Element(_)) => return Some(Relation::Released),
            None if lent.key.steps.len() < depth => Relation::Holds,
            None if write.key == lent.key
                && (lent.key.is_through_fields() || names_one_place(lent.place, write.place)) =>
            {
                Relation::Same
            }
            None => Relation::MaybeSame,
        };
        let is_argument = lent.lent_as == LentAs::Argument;
        let is_refused_elsewhere = match write.writer {
            Writer::Method(_) => is_argument && !matches!(relation, Relation::MaybeSame),
            Writer::Out => {
                lent.lent_as != LentAs::Capture
                    && lends_holder_of_taken(
                        (lent.place, write.place),
                        &self.checker.fn_analysis.constant_indexes,
                    )
            }
            Writer::Closure => false,
        };
        (!is_refused_elsewhere).then_some(relation)
    }

    /// The message and the help refusing the call for `write` beside `lent`.
    fn words(&self, write: &Write, lent: &Lent, relation: Relation) -> (String, String) {
        let callee = self.callee_name(write.writer);
        let holder = spelled(lent.place);
        let object = spelled(write.place);
        let written = match (relation, &write.fields) {
            (Relation::Released, Some(_)) => {
                written_field_spelling(lent.place, write.place, &object)
            }
            (Relation::Released | Relation::Same | Relation::MaybeSame | Relation::Holds, _) => {
                object
            }
        };
        let writes = match write.writer {
            Writer::Method(method) => format!("'{method}' writes '{written}'"),
            Writer::Out => format!("'{callee}' writes '{written}' through an 'out' parameter"),
            Writer::Closure => format!("a closure handed to '{callee}' writes '{written}'"),
        };
        let lends = match lent.lent_as {
            LentAs::Argument => format!("the call also lends '{holder}'"),
            LentAs::Receiver => format!("the call is made on '{holder}'"),
            LentAs::Capture => format!("a closure the call is handed captures '{holder}'"),
        };
        let stands = match relation {
            Relation::Released => "a resource that write may release",
            Relation::Same => "a resource, and the same place",
            Relation::MaybeSame => "a resource that may be the same place",
            Relation::Holds => "a resource holding that place",
        };
        let at_copy = lent.only_at.as_ref().map(|at| copy_note(at));
        (
            format!(
                "{writes}, and {lends}, {stands}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read{}",
                at_copy.unwrap_or_default()
            ),
            self.help(write, lent, (&callee, &holder, &written)),
        )
    }

    /// The repair of the call for `write` beside `lent`, spelled `holder`,
    /// the place it writes spelled `written`.
    fn help(
        &self,
        write: &Write,
        lent: &Lent,
        (callee, holder, written): (&str, &str, &str),
    ) -> String {
        match (lent.lent_as, write.writer) {
            (LentAs::Argument, _) => {
                format!("read what '{callee}' needs from '{holder}' before the call and pass that")
            }
            (LentAs::Receiver, Writer::Closure) => format!(
                "write '{written}' once '{callee}' has returned: have the closure answer what to change, or collect it in a value of its own"
            ),
            (LentAs::Receiver, Writer::Method(_) | Writer::Out) => format!(
                "read what '{callee}' needs from '{holder}' before the call, and pass that to a function that takes 'out {written}' alone"
            ),
            (LentAs::Capture, _) => format!(
                "read what the closure needs from '{holder}' before the call, and capture that"
            ),
        }
    }

    /// The function the call runs, as a refusal names it.
    fn callee_name(&self, writer: Writer) -> String {
        if let Writer::Method(method) = writer {
            return method.to_string();
        }
        if let ExpressionKind::Member(_, method) = &self.callee.node {
            if let ExpressionKind::Identifier(method, _) = &method.node {
                return method.clone();
            }
        }
        spelled(self.callee)
    }
}
