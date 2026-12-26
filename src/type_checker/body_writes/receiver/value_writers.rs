// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The methods that change the value their receiver is without writing the
//! receiver's own block: a call on a field or an element of `self` writes
//! that field's block, and a write through the binding of a loop over a
//! path from `self`, or through a payload slot naming a place reached from
//! it, writes an element or a payload, so no copy of the receiver is needed
//! before the call, but the value the receiver is changes, which
//! [`super::ReceiverWrites::proves_write`] answers.
//!
//! Which method a call on a field runs is read off the field's checked
//! type, so this is settled once every body is checked, to a fixed point
//! over the calls each body makes on `self` and below it: a body whose
//! write is shown wakes every body calling it.

use std::collections::HashMap;

use super::{MethodBodies, MethodSet, ReceiverSlotMentions, ReceiverWord};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::type_checker::body_writes::loop_writes::mention_place;
use crate::type_checker::body_writes::parameters::writes_argument;
use crate::type_checker::body_writes::{BodyWrites, Mention, Role, Scope};
use crate::type_checker::loop_facts::LoopFacts;
use crate::type_checker::loop_places::RootKind;
use crate::type_checker::TypeChecker;

/// The writes one method body makes below its receiver: the calls on a
/// field or an element of it, and on `self` itself, and the writes through
/// a binding naming a place below `self` — the binding of a loop whose
/// place starts at `self`, or a payload slot reached from it.
#[derive(Default)]
pub(super) struct PathFacts<'s> {
    /// The receiver path and the method of each call on a path below `self`,
    /// a binding naming a place below `self` among them.
    path_calls: Vec<(&'s Expression, &'s str)>,
    /// The methods called on `self` itself.
    self_calls: Vec<&'s str>,
    /// Whether the body assigns through a binding naming a place below
    /// `self`: a write to an element or a payload of the receiver.
    assigns_below: bool,
    /// Each call handed such a binding: the callee, the arguments, the
    /// argument's position and whether a cast stands around it.
    below_arguments: Vec<(&'s Expression, &'s [Expression], usize, bool)>,
}

impl<'s> PathFacts<'s> {
    /// The writes below its receiver the body `writes` walked makes, the
    /// loop bindings and the receiver's payload slots among its mentions read
    /// off `loops` and `slots`.
    pub(super) fn of_body(
        writes: &BodyWrites<'s>,
        (loops, slots): (&LoopFacts, &ReceiverSlotMentions),
    ) -> Self {
        let mut facts = Self::default();
        for mention in &writes.mentions {
            if mention.scope != Scope::Body || mention.role.is_none() {
                continue;
            }
            if super::receiver_word(mention.expression) == Some(ReceiverWord::Itself) {
                facts.receiver_call(mention);
            } else if slots.names(mention)
                || (mention_place(loops, writes, mention))
                    .is_some_and(|place| place.root.kind == RootKind::Receiver)
            {
                facts.write_below(mention);
            }
        }
        facts
    }

    /// A call on `self`, or on a path below it, that `mention` of `self`
    /// is the receiver of.
    fn receiver_call(&mut self, mention: &Mention<'s>) {
        let Some(Role::Receiver { object, method, .. }) = mention.role else {
            return;
        };
        let ExpressionKind::Identifier(method, _) = &method.node else {
            return;
        };
        if std::ptr::eq(object, mention.expression) {
            self.self_calls.push(method);
        } else {
            self.path_calls.push((object, method));
        }
    }

    /// A write `mention` makes through a binding naming a place below
    /// `self`: an assignment writes an element or a payload of the receiver,
    /// an argument does when its callee writes it in place, and a method
    /// call on it does when its method is shown to write.
    fn write_below(&mut self, mention: &Mention<'s>) {
        match mention.role {
            Some(Role::Assigned { .. }) => self.assigns_below = true,
            Some(Role::Argument {
                callee,
                arguments,
                index,
                through_cast,
                ..
            }) => (self.below_arguments).push((callee, arguments, index, through_cast)),
            Some(Role::Receiver { object, method, .. }) => {
                if let ExpressionKind::Identifier(method, _) = &method.node {
                    self.path_calls.push((object, method));
                }
            }
            None => {}
        }
    }

    /// Whether the body writes below its receiver whatever the methods it
    /// calls do: through a binding naming a place below `self`, or by
    /// calling on a path below `self` a method replacing its receiver whole.
    fn writes_of_itself(&self, checker: &TypeChecker) -> bool {
        let replaces = |(object, method): &(&Expression, &str)| {
            (checker.get_type(object.id)).is_some_and(|ty| checker.restores_receiver(ty, method))
        };
        let hands_out = |&(callee, arguments, index, through_cast): &(_, _, _, _)| {
            writes_argument(checker, callee, arguments, index, through_cast)
        };
        self.assigns_below
            || self.below_arguments.iter().any(hands_out)
            || self.path_calls.iter().any(replaces)
    }

    /// The methods whose write the body writes below its receiver through,
    /// by the identity of the type declaring each: those it calls on a path
    /// below `self`, and those of `class` it calls on `self`.
    fn callees(&self, class: &str, checker: &TypeChecker) -> Vec<(String, &'s str)> {
        let below = (self.path_calls.iter()).filter_map(|&(object, method)| {
            let owner = checker.method_owner(checker.get_type(object.id)?)?;
            Some((owner, method))
        });
        let on_self = (self.self_calls.iter()).map(|&method| (class.to_string(), method));
        below.chain(on_self).collect()
    }
}

/// One method an instance of a class runs, with the writes its body makes
/// below the receiver.
struct Pending<'b, 's> {
    class: &'b str,
    method: &'b str,
    facts: &'b PathFacts<'s>,
}

impl MethodBodies<'_> {
    /// The methods among the classes this program declares that write a
    /// field or an element of their receiver through a method shown to
    /// write it or through the binding of a loop over a path from `self`,
    /// or call one such on `self`, each with every trait and base class of
    /// its class, to a fixed point. A method shown already
    /// ([`super::ReceiverWrites::proves_write`]) is not added again.
    pub(crate) fn settle_value_writers(&self, checker: &TypeChecker) -> MethodSet {
        let pending = self.pending();
        let mut waiting: HashMap<String, HashMap<&str, Vec<usize>>> = HashMap::new();
        let mut queue = Vec::new();
        let known = &checker.receiver_writes;
        for (position, entry) in pending.iter().enumerate() {
            let callees = entry.facts.callees(entry.class, checker);
            let shown = |(owner, method): &(String, &str)| known.proves_write(owner, method);
            if entry.facts.writes_of_itself(checker) || callees.iter().any(shown) {
                queue.push(position);
            }
            for (owner, method) in callees {
                let methods = waiting.entry(owner).or_default();
                methods.entry(method).or_default().push(position);
            }
        }
        let mut found = MethodSet::default();
        while let Some(position) = queue.pop() {
            let Some(entry) = pending.get(position) else {
                continue;
            };
            let (class, method) = (entry.class, entry.method);
            if found.contains(class, method) || known.proves_write(class, method) {
                continue;
            }
            for owner in self.declarations.lineage(class) {
                if found.insert(owner, method) {
                    let woken = (waiting.get(owner)).and_then(|methods| methods.get(method));
                    queue.extend(woken.into_iter().flatten());
                }
            }
        }
        found
    }

    /// Every method an instance of every class runs, with the writes its
    /// body makes below the receiver.
    fn pending(&self) -> Vec<Pending<'_, '_>> {
        let declarations = &self.declarations;
        let mut pending = Vec::new();
        for class in &declarations.classes {
            for (method, node) in declarations.methods_of(class) {
                let body = declarations.body(node);
                if let Some(facts) = body.and_then(|body| self.paths.get(&body.id)) {
                    pending.push(Pending {
                        class,
                        method,
                        facts,
                    });
                }
            }
        }
        pending
    }
}
