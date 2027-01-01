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

use super::value_writers::FieldsWritten;
use super::{MethodBodies, WrittenFields};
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
                if written.is_empty() {
                    continue;
                }
                grew |= stated.run.absorb((entry.class, entry.method), &written);
                for owner in self.declarations.lineage(entry.class) {
                    grew |= stated.called.absorb((owner, entry.method), &written);
                }
            }
        }
        stated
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
