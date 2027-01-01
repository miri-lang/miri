// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The method calls that write their receiver while they lend a value holding
//! it, decided once every body is checked.
//!
//! `world.entities[0].strike(world)`, where `strike` writes its receiver,
//! hands `strike` a `world` whose entity is the one from before the call: the
//! call lends a value containing a place it writes, and what the method reads
//! through it is stale. The call is refused (`MER_TYP_066`), as one handing
//! such a place to an `out` parameter is where its arguments are checked.
//!
//! The test compares places step by step ([`PlaceKey`]):
//!
//! - An argument naming a value on the way to the receiver holds it, whatever
//!   the indexes: two indexes may be equal, so `grid[i].cell.step(grid[j])`
//!   is refused.
//! - An argument naming the receiver itself is refused when that is certain:
//!   one binding and the same fields (`a.absorb(a)`).
//! - Any other place is a sibling, a part of the receiver or an element that
//!   may be the same one (`bodies[i].apply(bodies[j])`). It is read before
//!   the call and yields the value from then
//!   ([`super::HeldOperands`]).
//!
//! A loop's binding is the element it walks and a payload slot bound `var`
//! is the payload, so each is compared by the place it names. An argument
//! wrapped in a variant (`Some(world)`) lends what it wraps, as the bare
//! value an optional parameter takes does.
//!
//! A resource cannot be held as a value from before the call: it has one
//! owner. So a resource reached through fields alone below a field the method
//! writes (`p.replace(p.held)`, where `replace` assigns `self.held`) is
//! refused too, since the write may release it while the method reads it.
//!
//! Which methods write is [`super::ReceiverWrites::stated_fields`]: a refusal
//! rests on a write some body states, never on one an analysis could not
//! rule out.

use super::loop_writes::BoundMentions;
use super::parameters::{binds_out_parameter, called_receiver};
use super::structural_writes::place_key;
use super::{argument_value, BodyWrites, Mention, Role, WrittenFields};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::place_path::{path_links, path_root, PathLink};
use crate::ast::statement::{Statement, RECEIVER_PARAM_NAME};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::place_key::{BindingKey, KeyStep, PlaceKey};
use crate::type_checker::place_reads::{place_spelling, steps_below};
use crate::type_checker::{CalleeKind, TypeChecker};

/// A method call that writes its receiver and lends a value holding it.
#[derive(Debug)]
struct LentHolder {
    message: String,
    help: String,
    span: Span,
    source: Option<SourceOverride>,
}

/// The method calls of every body of a program that lend a value holding
/// the receiver they write.
#[derive(Debug, Default)]
pub struct LentHolders {
    refusals: Vec<LentHolder>,
}

/// The method call a mention is the receiver's root of.
struct WritingCall<'b> {
    object: &'b Expression,
    method: &'b str,
    callee: &'b Expression,
    arguments: &'b [Expression],
    span: Span,
    /// The place the method is called on.
    receiver: PlaceKey,
    /// The fields of the receiver the method writes.
    fields: WrittenFields,
}

/// An argument place holding what a call writes.
struct Held<'e> {
    place: &'e Expression,
    overlap: Overlap,
    /// Whether the argument is handed to an `out` parameter, so the call
    /// writes it too and a copy of it would not do.
    is_out: bool,
}

/// What a lent argument names of the place a call writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlap {
    /// A value on the way to the receiver.
    Encloses,
    /// The receiver itself.
    Same,
    /// A resource at or below a field of the receiver the method writes.
    WrittenResource,
}

impl LentHolders {
    /// Records the calls among the mentions of `writes`, a body of the
    /// top-level statement `statement`, that lend a value holding the
    /// receiver they write, each loop binding's place read off `bound`.
    // NOTE: a write a closure argument makes is no write of the call here, so
    // `cb(fn(): p.reset(1), p.held)`, where `reset` replaces `held`, is
    // accepted though running the closure may release the resource the call
    // lends. Nothing is known of what a closure call overwrites
    // (`mir/analysis/heap_effects/receiver_overwrites.rs`), so the argument
    // keeps a count of its own and outlives the call, and the resource has a
    // second holder for that long.
    pub(super) fn record(
        &mut self,
        (writes, bound): (&BodyWrites, &BoundMentions),
        checker: &TypeChecker,
        statement: &Statement,
    ) {
        for mention in &writes.mentions {
            let Some(call) = WritingCall::of(mention, bound, checker) else {
                continue;
            };
            let held = (call.arguments.iter().enumerate()).find_map(|(index, argument)| {
                let is_out = binds_out_parameter(checker, call.callee, call.arguments, index);
                lent_places(argument, checker)
                    .into_iter()
                    .find_map(|place| {
                        let overlap = call.overlap(place, bound, checker)?;
                        // An `out` argument at or below the receiver is refused
                        // where the call's arguments are checked.
                        let is_reported = is_out && overlap != Overlap::Encloses;
                        (!is_reported).then_some(Held {
                            place,
                            overlap,
                            is_out,
                        })
                    })
            });
            if let Some(held) = held {
                let source = checker.statement_source(statement);
                self.refusals.push(call.refusal(held, checker, source));
            }
        }
    }
}

impl<'b> WritingCall<'b> {
    /// The method call `mention` is the receiver's root of, when its method
    /// states a write of the receiver and the receiver is a place.
    fn of(mention: &Mention<'b>, bound: &BoundMentions, checker: &TypeChecker) -> Option<Self> {
        let Some(Role::Receiver {
            object,
            method,
            call,
        }) = mention.role
        else {
            return None;
        };
        let ExpressionKind::Call(callee, arguments) = &call.node else {
            return None;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return None;
        };
        if arguments.is_empty() {
            return None;
        }
        let owner = called_receiver(checker, checker.get_type(object.id)?);
        let fields = (checker.receiver_writes).stated_fields(&owner, method)?;
        Some(Self {
            object,
            method,
            callee,
            arguments,
            span: call.span,
            receiver: compared_key(object, bound, checker)?,
            fields,
        })
    }

    /// How the argument place `lent` holds what the call writes, when it
    /// does.
    fn overlap(
        &self,
        lent: &Expression,
        bound: &BoundMentions,
        checker: &TypeChecker,
    ) -> Option<Overlap> {
        let key = compared_key(lent, bound, checker)?;
        if key.encloses(&self.receiver) {
            return Some(Overlap::Encloses);
        }
        if key == self.receiver {
            let is_one = key.is_through_fields() || names_one_place(lent, self.object);
            return is_one.then_some(Overlap::Same);
        }
        let is_certain = key.is_through_fields() && self.receiver.encloses(&key);
        let first = is_certain.then(|| key.steps.get(self.receiver.steps.len()))??;
        let is_written = match first {
            KeyStep::Field(field) => self.fields.covers(field),
            KeyStep::Element => false,
        };
        (is_written && is_resource_place(lent, checker)).then_some(Overlap::WrittenResource)
    }

    /// The refusal of the call, which lends `held`.
    fn refusal(
        &self,
        held: Held<'_>,
        checker: &TypeChecker,
        source: Option<SourceOverride>,
    ) -> LentHolder {
        let Held {
            place: lent,
            overlap,
            is_out,
        } = held;
        let method = self.method;
        let receiver = spelled(self.object);
        let holder = spelled(lent);
        let is_resource = is_resource_place(lent, checker);
        let (message, help) = match overlap {
            Overlap::Encloses => (
                format!(
                    "'{method}' writes '{receiver}', and the call also lends '{holder}', a value holding that place: a call may not lend a value containing a place it writes, since '{method}' would read '{receiver}' through '{holder}' as it was before the call"
                ),
                if is_out {
                    self.out_holder_help((&receiver, &holder), checker)
                } else if is_resource {
                    format!("read what '{method}' needs from '{holder}' before the call and pass that; '{holder}' is a resource, so no second name keeps its old value")
                } else {
                    format!("pass the part of '{holder}' that '{method}' reads, or read it before the call: 'let before = {holder}', then pass 'before'")
                },
            ),
            Overlap::Same => (
                format!(
                    "'{method}' writes '{receiver}', and the call also lends '{holder}', the same place: a call may not lend a value containing a place it writes, since '{method}' would read '{receiver}' through its argument as it was before the call"
                ),
                if is_resource {
                    format!("read what '{method}' needs from '{holder}' before the call and pass that; '{holder}' is a resource, so no second name keeps its old value")
                } else {
                    format!("read it before the call: 'let before = {holder}', then pass 'before'")
                },
            ),
            Overlap::WrittenResource => {
                let written = written_field_spelling(lent, self.object, &receiver);
                (
                    format!(
                        "'{method}' writes '{written}', and the call also lends '{holder}', a resource that write may release: a call may not lend a value containing a place it writes, since '{method}' would read '{holder}' after its release"
                    ),
                    format!("read what '{method}' needs from '{holder}' before the call and pass that"),
                )
            }
        };
        LentHolder {
            message,
            help,
            span: self.span,
            source,
        }
    }

    /// The repair of a call on `receiver` whose `out` argument `holder` holds
    /// it. The call writes both, so a copy of `holder` would lose what it
    /// writes there: the receiver is the one copied and stored back, or, when
    /// it is a resource and has no copy, the method takes a smaller place.
    fn out_holder_help(&self, (receiver, holder): (&str, &str), checker: &TypeChecker) -> String {
        let method = self.method;
        if is_resource_place(self.object, checker) {
            return format!("declare the 'out' parameter of '{method}' for the part of '{holder}' it writes, and pass that part; '{receiver}' is a resource, so it cannot be copied out of '{holder}' for the call");
        }
        format!("call '{method}' on a copy and store it back: 'var value = {receiver}', call '{method}' on 'value', then '{receiver} = value'")
    }
}

/// Whether the value at `place` is a resource.
fn is_resource_place(place: &Expression, checker: &TypeChecker) -> bool {
    (checker.get_type(place.id)).is_some_and(|ty| checker.resource_types().holds(&ty.kind))
}

/// The places `argument` lends: the place it names, looked at through its
/// label and any cast, and the places a variant built in its place wraps.
/// Any other expression makes a value of its own before the call.
fn lent_places<'e>(argument: &'e Expression, checker: &TypeChecker) -> Vec<&'e Expression> {
    let (value, _) = argument_value(argument);
    let wrapped: &[Expression] = if let ExpressionKind::EnumValue(_, payload) = &value.node {
        payload
    } else if let ExpressionKind::Call(callee, payload) = &value.node {
        if checker.callee_kind(callee.id) != CalleeKind::VariantConstructor {
            return Vec::new();
        }
        payload
    } else {
        return vec![value];
    };
    (wrapped.iter())
        .flat_map(|payload| lent_places(payload, checker))
        .collect()
}

/// The key of the place `expression` names, `super` and every mention of
/// `self` keyed alike: both name the one receiver a body has.
fn compared_key(
    expression: &Expression,
    bound: &BoundMentions,
    checker: &TypeChecker,
) -> Option<PlaceKey> {
    let (root, links) = path_links(expression);
    let mut key = if matches!(root.node, ExpressionKind::Super) {
        let root = BindingKey {
            name: RECEIVER_PARAM_NAME.to_string(),
            scope: None,
        };
        let mut key = PlaceKey {
            root,
            steps: Vec::new(),
        };
        key.extend(&links)?;
        key
    } else {
        place_key(expression, bound, checker)?
    };
    if key.root.name == RECEIVER_PARAM_NAME {
        key.root.scope = None;
    }
    Some(key)
}

/// Whether `one` and `other`, whose places compare alike, name one place for
/// certain though it lies in an element: both start at one loop binding or
/// payload slot and take fields alone, so no index chooses between two
/// elements.
fn names_one_place(one: &Expression, other: &Expression) -> bool {
    let names_fields = |place: &Expression| {
        let (_, links) = path_links(place);
        (links.iter()).all(|link| matches!(link, PathLink::Member(..)))
    };
    let same_root = place_spelling(path_root(one)) == place_spelling(path_root(other));
    same_root && names_fields(one) && names_fields(other)
}

/// The field of `receiver` the place `lent` lies at or below, as a refusal
/// names it: `p.held` for `p.held.next` lent by a call on `p`.
fn written_field_spelling(lent: &Expression, object: &Expression, receiver: &str) -> String {
    let (_, links) = path_links(lent);
    let depth = path_links(object).1.len();
    match links.get(depth) {
        Some(PathLink::Member(_, field, _)) => format!("{receiver}.{}", field.node),
        Some(PathLink::Index(..)) | None => receiver.to_string(),
    }
}

/// `place` as the program writes it.
pub(super) fn spelled(place: &Expression) -> String {
    place_spelling(place).unwrap_or_else(|| {
        let root = place_spelling(path_root(place)).unwrap_or_else(|| "value".to_string());
        format!("{root}{}", steps_below(place, None))
    })
}

impl TypeChecker {
    /// Reports `MER_TYP_066` for each method call lending a value that holds
    /// the receiver it writes, each in the source of the module it was
    /// checked in.
    pub(crate) fn report_lent_receiver_holders(&mut self, holders: LentHolders) {
        for refusal in holders.refusals {
            self.report_in_source(refusal.source.as_ref(), |this| {
                this.report_error_with_help(
                    DiagnosticCode::TypOutParameterMisuse,
                    refusal.message,
                    refusal.span,
                    refusal.help,
                );
            });
        }
    }
}
