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
//!
//! Each value writer, and each method writing its receiver's own block,
//! also records the fields of its receiver it writes ([`WrittenFields`]), so
//! a caller knows a call writing one field leaves another standing. A write
//! through a payload slot lands in the field of `self` the slot's place
//! starts with (`root` under `match self.root: Some(var cur)`). A write below
//! an element of `self`, to `self` whole, through a slot whose place is not
//! known, by a method no body answers for, or by one some other class's body
//! answers for names no one field, and counts as a write to every field.

use std::collections::{HashMap, HashSet};

use super::{
    BodyFacts, MethodBodies, MethodSet, ReceiverSlotMentions, ReceiverWord, ReceiverWrites,
    RECEIVER,
};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::types::Type;
use crate::type_checker::body_writes::loop_writes::mention_place;
use crate::type_checker::body_writes::parameters::writes_argument;
use crate::type_checker::body_writes::{BodyWrites, Mention, Role, Scope};
use crate::type_checker::loop_facts::LoopFacts;
use crate::type_checker::loop_places::{IteratedRoot, RootKind};
use crate::type_checker::place_key::{ConstantIndexes, KeyStep, PlaceKey};
use crate::type_checker::writable_places::PlaceStep;
use crate::type_checker::TypeChecker;

/// The fields of its receiver a method writes: those named, or every
/// field, when some write it makes names no one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrittenFields {
    Named(HashSet<String>),
    Every,
}

impl Default for WrittenFields {
    /// No field written yet.
    fn default() -> Self {
        Self::Named(HashSet::new())
    }
}

impl WrittenFields {
    /// The fields named, `None` for every field.
    pub fn named(&self) -> Option<&HashSet<String>> {
        match self {
            Self::Named(fields) => Some(fields),
            Self::Every => None,
        }
    }

    /// Adds `field`, or every field when the write names none; answers
    /// whether the set grew.
    pub(super) fn add(&mut self, field: Option<&str>) -> bool {
        let Self::Named(fields) = self else {
            return false;
        };
        match field {
            Some(field) => !fields.contains(field) && fields.insert(field.to_string()),
            None => {
                *self = Self::Every;
                true
            }
        }
    }

    /// Adds every field `other` holds; answers whether the set grew.
    pub(super) fn absorb(&mut self, other: &Self) -> bool {
        match other {
            Self::Every => self.add(None),
            Self::Named(fields) => {
                (fields.iter()).fold(false, |grew, field| self.add(Some(field)) | grew)
            }
        }
    }

    /// Whether no field is written.
    pub(super) fn is_empty(&self) -> bool {
        matches!(self, Self::Named(fields) if fields.is_empty())
    }

    /// Whether a write may land in `field`.
    pub(crate) fn covers(&self, field: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Named(fields) => fields.contains(field),
        }
    }
}

/// The fields each value writer writes below its receiver, by the identity
/// of the type declaring it and its name.
#[derive(Debug, Default)]
pub(crate) struct FieldsWritten {
    methods: HashMap<String, HashMap<String, WrittenFields>>,
}

impl FieldsWritten {
    /// The fields `method` of `owner` writes, when they were settled.
    pub(super) fn get(&self, owner: &str, method: &str) -> Option<&WrittenFields> {
        self.methods.get(owner)?.get(method)
    }

    /// Adds the fields `written` to those `method` of `owner` writes;
    /// answers whether they grew.
    pub(super) fn absorb(
        &mut self,
        (owner, method): (&str, &str),
        written: &WrittenFields,
    ) -> bool {
        let methods = self.methods.entry(owner.to_string()).or_default();
        match methods.get_mut(method) {
            Some(fields) => fields.absorb(written),
            None => {
                methods.insert(method.to_string(), written.clone());
                true
            }
        }
    }

    /// Drops the fields of every method `shown` holds, whose writes some
    /// other answer already covers.
    pub(super) fn forget(&mut self, shown: &MethodSet) {
        for (owner, methods) in &mut self.methods {
            methods.retain(|method, _| !shown.contains(owner, method));
        }
    }
}

/// The value writers [`MethodBodies::settle_value_writers`] finds, with the
/// fields each, and each method writing its receiver's own block, writes.
pub(crate) struct ValueWriters {
    pub(super) methods: MethodSet,
    pub(super) fields: FieldsWritten,
}

/// A call on a path below `self`: the receiver path, the method, and the
/// field of `self` the path starts with, when it names one.
struct PathCall<'s> {
    object: &'s Expression,
    method: &'s str,
    field: Option<String>,
}

/// A call handed a binding naming a place below `self`: the callee, the
/// arguments, the argument's position, whether a cast stands around it,
/// and the field of `self` the binding's place starts with, when known.
struct BelowArgument<'s> {
    callee: &'s Expression,
    arguments: &'s [Expression],
    index: usize,
    through_cast: bool,
    field: Option<String>,
}

/// The writes one method body makes below its receiver: the calls on a
/// field or an element of it, and on `self` itself, and the writes through
/// a binding naming a place below `self` — the binding of a loop whose
/// place starts at `self`, or a payload slot reached from it.
#[derive(Default)]
pub(super) struct PathFacts<'s> {
    /// Each call on a path below `self`, a binding naming a place below
    /// `self` among them.
    path_calls: Vec<PathCall<'s>>,
    /// The methods called on `self` itself.
    self_calls: Vec<&'s str>,
    /// The field of `self` each assignment through a binding naming a place
    /// below `self` lands in, when known: a write to an element or a payload
    /// of the receiver.
    assigns_below: Vec<Option<String>>,
    /// Each call handed such a binding.
    below_arguments: Vec<BelowArgument<'s>>,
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
            } else if slots.names(mention) {
                facts.write_below(mention, slot_field(loops, mention.expression.id));
            } else if let Some(place) = (mention_place(loops, writes, mention))
                .filter(|place| place.root.kind == RootKind::Receiver)
            {
                let field = receiver_field(loops, &place.root, &place.steps);
                facts.write_below(mention, field);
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
            let key = PlaceKey::of(object, |_| None, &ConstantIndexes::default());
            let field = match key.as_ref().and_then(|key| key.steps.first()) {
                Some(KeyStep::Field(field)) => Some(field.clone()),
                Some(KeyStep::Element(_)) | None => None,
            };
            self.path_calls.push(PathCall {
                object,
                method,
                field,
            });
        }
    }

    /// A write `mention` makes through a binding naming a place below
    /// `self`: an assignment writes an element or a payload of the receiver,
    /// an argument does when its callee writes it in place, and a method
    /// call on it does when its method is shown to write; each lands in
    /// `field` of the receiver, when known.
    fn write_below(&mut self, mention: &Mention<'s>, field: Option<String>) {
        match mention.role {
            Some(Role::Assigned { .. }) => self.assigns_below.push(field),
            Some(Role::Argument {
                callee,
                arguments,
                index,
                through_cast,
                ..
            }) => self.below_arguments.push(BelowArgument {
                callee,
                arguments,
                index,
                through_cast,
                field,
            }),
            Some(Role::Receiver { object, method, .. }) => {
                if let ExpressionKind::Identifier(method, _) = &method.node {
                    self.path_calls.push(PathCall {
                        object,
                        method,
                        field,
                    });
                }
            }
            None => {}
        }
    }

    /// Whether the body writes below its receiver whatever the methods it
    /// calls do: through a binding naming a place below `self`, or by
    /// calling on a path below `self` a method replacing its receiver whole.
    fn writes_of_itself(&self, checker: &TypeChecker) -> bool {
        !self.assigns_below.is_empty()
            || self.below_arguments.iter().any(|arg| arg.writes(checker))
            || self.path_calls.iter().any(|call| call.replaces(checker))
    }

    /// The fields of `self` the body writes below its receiver through,
    /// leaving out its calls on `self`: an assignment or an argument
    /// written through a binding naming a place below `self`, and a call on
    /// a path below `self` replacing its receiver or running a method
    /// `shown` answers writes.
    pub(super) fn written_fields(
        &self,
        checker: &TypeChecker,
        shown: impl Fn(&str, &str) -> bool,
    ) -> WrittenFields {
        let mut fields = WrittenFields::Named(HashSet::new());
        for field in &self.assigns_below {
            fields.add(field.as_deref());
        }
        for argument in self
            .below_arguments
            .iter()
            .filter(|arg| arg.writes(checker))
        {
            fields.add(argument.field.as_deref());
        }
        let writes = |call: &&PathCall| {
            call.replaces(checker)
                || (call.owner(checker)).is_some_and(|owner| shown(&owner, call.method))
        };
        for call in self.path_calls.iter().filter(writes) {
            fields.add(call.field.as_deref());
        }
        fields
    }

    /// Each call the body makes on a place below `self`: the type of that
    /// place, the method, and the field of `self` the place lies in, when it
    /// names one.
    pub(super) fn calls_below<'f>(
        &'f self,
        checker: &'f TypeChecker,
    ) -> impl Iterator<Item = (&'f Type, &'s str, Option<&'f str>)> {
        (self.path_calls.iter()).filter_map(|call| {
            let receiver = checker.get_type(call.object.id)?;
            Some((receiver, call.method, call.field.as_deref()))
        })
    }

    /// The methods whose write the body writes below its receiver through,
    /// by the identity of the type declaring each: those it calls on a path
    /// below `self`, and those of `class` it calls on `self`.
    fn callees(&self, class: &str, checker: &TypeChecker) -> Vec<(String, &'s str)> {
        let below =
            (self.path_calls.iter()).filter_map(|call| Some((call.owner(checker)?, call.method)));
        let on_self = (self.self_calls.iter()).map(|&method| (class.to_string(), method));
        below.chain(on_self).collect()
    }
}

impl PathCall<'_> {
    /// Whether the method called replaces its receiver whole.
    fn replaces(&self, checker: &TypeChecker) -> bool {
        (checker.get_type(self.object.id))
            .is_some_and(|ty| checker.restores_receiver(ty, self.method))
    }

    /// The identity of the type declaring the method called.
    fn owner(&self, checker: &TypeChecker) -> Option<String> {
        checker.method_owner(checker.get_type(self.object.id)?)
    }
}

impl BelowArgument<'_> {
    /// Whether the callee writes the argument in place.
    fn writes(&self, checker: &TypeChecker) -> bool {
        let Self {
            callee,
            arguments,
            index,
            through_cast,
            ..
        } = *self;
        writes_argument(checker, callee, arguments, index, through_cast)
    }
}

/// The field of `self` the place the payload slot mentioned by the
/// expression `mention` names lies in: `root` for `cur` under
/// `match self.root: Some(var cur)`. `None` when the place starts at no
/// field of `self`, or was not recorded.
pub(super) fn slot_field(loops: &LoopFacts, mention: usize) -> Option<String> {
    let place = loops.places.mentioned_slot_place(mention)?;
    let (_payload, steps) = place.steps.split_last()?;
    self_field(&place.root, steps)
}

/// The field of `self` a place reached from the receiver, `steps` below
/// `root`, lies in: the first step of a place starting at `self`, and the
/// field the slot's own place lies in for one starting at a payload slot
/// over a place reached from `self` ([`slot_field`]).
fn receiver_field(loops: &LoopFacts, root: &IteratedRoot, steps: &[PlaceStep]) -> Option<String> {
    if root.kind == RootKind::Receiver && root.name != RECEIVER {
        return slot_field(loops, root.expression);
    }
    self_field(root, steps)
}

/// The field of `self` the first of `steps` below `root` names, when `root`
/// is `self` and that step is a field.
fn self_field(root: &IteratedRoot, steps: &[PlaceStep]) -> Option<String> {
    if root.kind != RootKind::Receiver || root.name != RECEIVER {
        return None;
    }
    match steps.first()? {
        PlaceStep::Field(field) => Some(field.to_string()),
        PlaceStep::Element(_) | PlaceStep::Entry => None,
    }
}

/// One method an instance of a class runs: the class or trait whose body
/// it runs, with what that body does with the receiver itself and the
/// writes it makes below it.
pub(super) struct Pending<'b, 's> {
    pub(super) class: &'b str,
    pub(super) owner: &'b str,
    pub(super) method: &'b str,
    pub(super) body: &'b BodyFacts<'s>,
    pub(super) facts: &'b PathFacts<'s>,
}

impl Pending<'_, '_> {
    /// The fields of `self` the body writes, leaving out its calls on `self`
    /// and `super`: those its writes to the receiver itself land in, and
    /// those it writes below the receiver through ([`PathFacts::written_fields`]).
    fn own_fields(
        &self,
        checker: &TypeChecker,
        shown: impl Fn(&str, &str) -> bool,
    ) -> WrittenFields {
        let mut fields = self.facts.written_fields(checker, shown);
        fields.absorb(&self.body.written);
        fields
    }
}

impl MethodBodies<'_> {
    /// The methods among the classes this program declares that write a
    /// field or an element of their receiver through a method shown to
    /// write it or through the binding of a loop over a path from `self`,
    /// or call one such on `self`, each with every trait and base class of
    /// its class, to a fixed point. A method shown already
    /// ([`super::ReceiverWrites::proves_write`]) is not added again. Each,
    /// and each method writing its receiver's own block, comes with the
    /// fields of its receiver it writes.
    pub(crate) fn settle_value_writers(&self, checker: &TypeChecker) -> ValueWriters {
        let pending = self.pending();
        let methods = self.settle_methods(&pending, checker);
        let fields = self.settle_fields(&pending, &methods, checker);
        ValueWriters { methods, fields }
    }

    /// The value writers among `pending`, with the traits and base classes
    /// of each one's class, to a fixed point.
    fn settle_methods(&self, pending: &[Pending<'_, '_>], checker: &TypeChecker) -> MethodSet {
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

    /// The fields of its receiver each value writer of `found`, and each
    /// method writing its receiver's own block, writes, to a fixed point over
    /// the calls each makes on `self` and `super`: a method's own writes, and
    /// those of each method it calls there ([`Self::absorb_call`]). A trait's
    /// or a base class's method writes every field any class's body for it
    /// writes; a field name names one field across a class's lineage.
    fn settle_fields(
        &self,
        pending: &[Pending<'_, '_>],
        found: &MethodSet,
        checker: &TypeChecker,
    ) -> FieldsWritten {
        let known = &checker.receiver_writes;
        let shown = |owner: &str, method: &str| {
            known.proves_write(owner, method) || found.contains(owner, method)
        };
        let settled = |entry: &&Pending| {
            found.contains(entry.class, entry.method)
                || known.writers.contains(entry.class, entry.method)
        };
        let own: Vec<_> = (pending.iter().filter(settled))
            .map(|entry| (entry, entry.own_fields(checker, shown)))
            .collect();
        let mut fields = FieldsWritten::default();
        let mut grew = true;
        while grew {
            grew = false;
            for (entry, own) in &own {
                let mut written = own.clone();
                for &(method, _) in &entry.body.calls_on_self {
                    Self::absorb_call(&mut written, (known, &fields), Some((entry.class, method)));
                }
                for &method in &entry.body.calls_on_super {
                    let parent = self.declarations.inherited(entry.owner, method);
                    Self::absorb_call(&mut written, (known, &fields), parent);
                }
                for owner in self.declarations.lineage(entry.class) {
                    grew |= fields.absorb((owner, entry.method), &written);
                }
            }
        }
        fields
    }

    /// Adds to `written` the fields a call on the receiver of the body
    /// `callee` names writes, as settled so far: every field for a call no
    /// body answers for, one never analysed, and one shown to write through
    /// the body of a class extending its own before the value writers were
    /// settled; the fields settled for it otherwise.
    fn absorb_call(
        written: &mut WrittenFields,
        (known, fields): (&ReceiverWrites, &FieldsWritten),
        callee: Option<(&str, &str)>,
    ) {
        let Some((owner, method)) = callee else {
            written.add(None);
            return;
        };
        if !known.analysed.contains(owner, method) || known.value_writers.contains(owner, method) {
            written.add(None);
        } else if let Some(theirs) = fields.get(owner, method) {
            written.absorb(theirs);
        }
    }

    /// Every method an instance of every class runs, with what its body
    /// does with the receiver and the writes it makes below it.
    pub(super) fn pending(&self) -> Vec<Pending<'_, '_>> {
        let declarations = &self.declarations;
        let mut pending = Vec::new();
        for class in &declarations.classes {
            for (method, node) in declarations.methods_of(class) {
                let Some(id) = declarations.body(node).map(|body| body.id) else {
                    continue;
                };
                if let (Some(body), Some(facts)) = (self.facts.get(&id), self.paths.get(&id)) {
                    pending.push(Pending {
                        class,
                        owner: node.0,
                        method,
                        body,
                        facts,
                    });
                }
            }
        }
        pending
    }
}
