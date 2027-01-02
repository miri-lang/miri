// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which methods state a write of their receiver, and the fields each
//! writes.
//!
//! The block analysis ([`super::ReceiverWrites`]) counts a method that hands
//! `self` on, binds it or captures it as a writer, since a write it missed
//! would lose data. A refusal of a call needs the opposite: a write some body
//! states. A method states one when it assigns through `self`, hands `self`
//! or a place below it to an `out` parameter, hands it to a runtime entry
//! point that changes it, writes an element or a payload of it through a
//! loop's binding or a payload slot, or calls, on `self`, on `super` or on a
//! place below `self`, a method that states one. Lending `self` to a call
//! states none, since only an `out` parameter is written through, and
//! neither does a second name for it, which is a copy.
//!
//! A method called through a trait or a base class states what the body of
//! any class implementing or extending it states.
//!
//! A call on a place whose type is a parameter of the class (`self.item.step()`
//! in `Box<T>`) writes at some instances of the class and not at others, so it
//! is stated per instance ([`super::instance_writes`]).

use super::instance_writes::{InstanceWrite, ParameterCall, ParameterWrite, ParameterWrites};
use super::value_writers::{FieldsWritten, Pending};
use super::{Declarations, MethodBodies, WrittenFields};
use crate::type_checker::TypeChecker;

/// The methods stating a write of their receiver, with the fields each
/// writes.
#[derive(Debug, Default)]
pub(crate) struct StatedWrites {
    /// The writes a call on a value typed at the class or trait named may
    /// make, whichever class's body it runs.
    called: FieldsWritten,
    /// The writes the body an instance of exactly the class named runs
    /// makes: what a call on `self` and on `super` reaches.
    run: FieldsWritten,
    /// The writes a call on a value typed at the class named may make only
    /// where a type parameter, of that class or one above it, stands for a
    /// type whose method writes.
    pub(super) called_by_parameter: ParameterWrites,
    /// The same of the body an instance of exactly the class named runs.
    run_by_parameter: ParameterWrites,
}

impl StatedWrites {
    /// Whether the body an instance of exactly `owner` runs for `method`
    /// states a write.
    pub(super) fn is_run_by(&self, owner: &str, method: &str) -> bool {
        self.run.get(owner, method).is_some()
    }

    /// The fields a call of `method` on a value that is each of `owners`
    /// writes; `None` when no body states a write.
    pub(super) fn fields_of(&self, owners: &[String], method: &str) -> Option<WrittenFields> {
        let mut written = WrittenFields::default();
        for owner in owners {
            if let Some(fields) = self.called.get(owner, method) {
                written.absorb(fields);
            }
        }
        (!written.is_empty()).then_some(written)
    }

    /// Whether a body a call of `method` on a value held at `owner` may run
    /// states a write at every instance of its class.
    pub(super) fn is_called_writing(&self, owner: &str, method: &str) -> bool {
        self.called.get(owner, method).is_some()
    }

    /// Adds what the body `entry` runs writes: `written` at every instance,
    /// and `conditional` where a parameter stands for a writing type. A value
    /// held at a trait or a class above `entry`'s class may be an instance of
    /// it. The type it is held at says what the parameter stands for when the
    /// parameter is that type's or one's above it, and there the write stays
    /// conditional; elsewhere it counts when some type meeting the parameter's
    /// bounds writes. Answers whether anything was new.
    fn absorb(
        &mut self,
        entry: &Pending<'_, '_>,
        written: &WrittenFields,
        conditional: Vec<ParameterWrite>,
        declarations: &Declarations<'_>,
    ) -> bool {
        if written.is_empty() && conditional.is_empty() {
            return false;
        }
        let (class, method) = (entry.class, entry.method);
        let mut grew = false;
        for owner in declarations.lineage(class) {
            let above = declarations.lineage(owner);
            let (named, open): (Vec<_>, Vec<_>) = (conditional.iter().cloned())
                .partition(|write| above.contains(&write.declaring.as_str()));
            let mut there = written.clone();
            for write in open {
                let ParameterCall { bounds, method, .. } = &write.call;
                if (bounds.iter()).any(|bound| self.is_called_writing(bound, method)) {
                    there.add(write.field.as_deref());
                }
            }
            grew |= self.called_by_parameter.add((owner, method), named);
            if !there.is_empty() {
                grew |= self.called.absorb((owner, method), &there);
            }
        }
        if !written.is_empty() {
            grew |= self.run.absorb((class, method), written);
        }
        self.run_by_parameter.add((class, method), conditional) | grew
    }
}

impl MethodBodies<'_> {
    /// The methods stating a write of their receiver, to a fixed point over
    /// the calls each body makes on `self`, on `super` and on a place below
    /// `self`.
    pub(crate) fn settle_stated_writes(&self, checker: &TypeChecker) -> StatedWrites {
        let pending = self.pending();
        let mut stated = StatedWrites::default();
        let mut grew = true;
        while grew {
            grew = false;
            for entry in &pending {
                let mut written = (entry.facts).written_fields(checker, |owner, method| {
                    stated.called.get(owner, method).is_some()
                });
                written.absorb(&entry.body.stated);
                for &(method, _) in &entry.body.calls_on_self {
                    if let Some(theirs) = stated.run.get(entry.class, method) {
                        written.absorb(theirs);
                    }
                }
                for &method in &entry.body.calls_on_super {
                    if let Some(theirs) = self.stated_by_parent(&stated, entry.owner, method) {
                        written.absorb(theirs);
                    }
                }
                let conditional = self.writes_by_parameter((&stated, entry), &mut written, checker);
                grew |= stated.absorb(entry, &written, conditional, &self.declarations);
            }
        }
        stated
    }

    /// The writes the body `entry` runs makes where a type parameter stands
    /// for a type whose method writes: through its calls on a place below
    /// `self`, and through the methods it calls on `self` and `super`. A call
    /// on a place whose own type settles that it writes is added to `written`.
    fn writes_by_parameter(
        &self,
        (stated, entry): (&StatedWrites, &Pending<'_, '_>),
        written: &mut WrittenFields,
        checker: &TypeChecker,
    ) -> Vec<ParameterWrite> {
        let mut conditional = Vec::new();
        for (receiver, method, field) in entry.facts.calls_below(checker) {
            match stated.write_at(checker, receiver, method) {
                InstanceWrite::Never => {}
                InstanceWrite::Stated { .. } => {
                    written.add(field);
                }
                InstanceWrite::OnParameters(calls) => {
                    conditional.extend(calls.into_iter().map(|call| ParameterWrite {
                        declaring: entry.owner.to_string(),
                        call,
                        field: field.map(str::to_string),
                    }));
                }
            }
        }
        for &(method, _) in &entry.body.calls_on_self {
            conditional.extend_from_slice(stated.run_by_parameter.of(entry.class, method));
        }
        for &method in &entry.body.calls_on_super {
            if let Some((parent, _)) = self.declarations.inherited(entry.owner, method) {
                conditional.extend_from_slice(stated.run_by_parameter.of(parent, method));
            }
        }
        conditional
    }

    /// What the body of `method` a parent of `owner` supplies states. A
    /// trait's body runs in no instance of the trait itself, so it is
    /// answered for by the classes implementing it.
    fn stated_by_parent<'f>(
        &self,
        stated: &'f StatedWrites,
        owner: &str,
        method: &str,
    ) -> Option<&'f WrittenFields> {
        let (parent, _) = self.declarations.inherited(owner, method)?;
        let is_class = (self.declarations.classes.iter()).any(|class| class == parent);
        let answers = if is_class {
            &stated.run
        } else {
            &stated.called
        };
        answers.get(parent, method)
    }
}
