// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which methods write their receiver, read off the methods' own bodies.
//!
//! A collection is a value: a second binding shares the first one's block
//! until either writes, and the write copies a block still shared. A method
//! that writes its receiver must therefore be handed a receiver only its
//! caller holds, and the call site checks it before the call. Which methods
//! write is decided here, from what their bodies do with `self`, so the
//! compiler names no method of the standard library.
//!
//! A body writes its receiver when it
//! - hands `self` to a runtime entry point at a position its declaration
//!   does not state it only reads ([`RuntimeEffect::only_reads`]), the way
//!   every runtime entry point that mutates a collection is reached; a cast
//!   of `self` is looked through,
//! - assigns through `self`, to an element or a field of it,
//! - assigns through a payload slot naming a place reached from `self`
//!   (`cur.left = n` under `match self.root: Some(var cur)`), or hands one to
//!   an `out` parameter, which writes that field of the receiver,
//! - calls a method on `self` that writes its receiver, or one on `super`
//!   whose body in the parent chain does, or
//! - uses `self` any other way: binds it, casts it outside a runtime call,
//!   hands it to a function or a method of another value, or captures it in
//!   a closure. A runtime entry point writes the block it is handed in place,
//!   so a write through any of those reaches the receiver's block itself.
//!
//! An enum method replaces its receiver when it assigns `self` whole,
//! `self = ...`, hands `self` itself to an `out` parameter, or calls on
//! `self` a method that does. Every call of such a
//! method takes the receiver's place and restores it with what the method
//! leaves there, the way an `out` argument is. A call of a method with no
//! body found replaces nothing. The methods that run as an instance is built
//! or released, and those a container calls on elements it only lends, have
//! no place to restore a receiver to, so replacing it there is refused. A
//! class holds its state in its fields, so a class method assigns those
//! instead (the type checker refuses `self = ...` there).
//!
//! Reading `self` writes nothing: indexing it, reading a field of it,
//! comparing it, formatting it, iterating over it, returning it, and handing
//! it to a runtime entry point at a position the runtime only reads.
//!
//! Calls on `self` are followed through every method the class has, its own
//! and those its base classes and traits supply bodies for, nearest first,
//! to a fixed point. A call of a method that has no body anywhere the class
//! can reach is taken to write, and so is any method of a class this pass
//! never analysed: a needless copy costs time, a missing one loses a write
//! or frees a block another binding still holds.

use crate::ast::implicit_methods::{CONSTRUCTION_METHOD_NAMES, THUNK_METHOD_NAMES};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::runtime_effects::{RuntimeEffect, RuntimeEffects};
use crate::type_checker::TypeChecker;

use super::{argument_value, BodyWrites, Mention, Place, Role, Scope};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::statement::{Statement, StatementKind};
use crate::type_checker::loop_facts::LoopFacts;
use crate::type_checker::place_key::{ConstantIndexes, KeyStep, PlaceKey};
use std::collections::{HashMap, HashSet};

/// The name the receiver goes by inside a method body.
const RECEIVER: &str = "self";

/// A write to every field of a receiver.
static EVERY_FIELD: WrittenFields = WrittenFields::Every;

/// Every mention of a payload slot naming a place reached from a method's
/// receiver (`cur` under `match self.root: Some(var cur)`), by the id of the
/// mentioning expression, recorded as names are resolved: a write through
/// such a slot writes the receiver.
#[derive(Debug, Default)]
pub struct ReceiverSlotMentions {
    mentions: HashSet<usize>,
}

impl ReceiverSlotMentions {
    /// Records the expression `id` as a mention of a receiver's slot.
    pub(crate) fn record(&mut self, id: usize) {
        self.mentions.insert(id);
    }

    /// Whether `mention` is of a payload slot naming a place reached from
    /// the receiver.
    pub(crate) fn names(&self, mention: &Mention) -> bool {
        self.mentions.contains(&mention.expression.id)
    }
}

/// What the analysis knows of the functions a body calls: what each runtime
/// entry point does with its arguments, and whether the argument written
/// `index`th of a call of `callee` on `arguments` binds an `out` parameter.
pub struct Callees<'c> {
    pub runtime: &'c RuntimeEffects,
    pub binds_out: &'c dyn Fn(&Expression, &[Expression], usize) -> bool,
}

/// The methods of every class and enum that write their receiver, by the
/// identity of the type the receiver is an instance of and the method's name,
/// with every such pair the analysis looked at, and those among them that
/// replace their receiver whole.
#[derive(Debug, Default)]
pub struct ReceiverWrites {
    /// The methods whose body writes the receiver's own block.
    writers: MethodSet,
    /// The methods a call of which is shown to change the value its
    /// receiver is without writing the receiver's own block: a trait's or a
    /// base class's method whose body in some class extending or
    /// implementing it writes the receiver, and a method writing a field or
    /// an element of its receiver through a method shown to write it
    /// (`self.items.push(x)`) or through the binding of a loop over a path
    /// from `self` (`for row in self.rows: row.clear()`), with those of a
    /// trait or a base class one of them overrides.
    value_writers: MethodSet,
    /// The fields of its receiver each value writer, and each method in
    /// `writers`, writes, for those whose writes each name a field; any
    /// other writes every field.
    value_fields: FieldsWritten,
    /// The methods whose text states a write of their receiver, with the
    /// fields each writes ([`StatedWrites`]).
    stated: StatedWrites,
    analysed: MethodSet,
    replacers: MethodSet,
    refused: Vec<RefusedReplacement>,
}

/// A set of methods, each by the identity of the type declaring it and its
/// name, looked up by borrowed names.
#[derive(Debug, Default)]
pub(crate) struct MethodSet {
    methods: HashMap<String, HashSet<String>>,
}

impl MethodSet {
    /// Whether the set holds `method` of `owner`.
    pub(crate) fn contains(&self, owner: &str, method: &str) -> bool {
        (self.methods.get(owner)).is_some_and(|methods| methods.contains(method))
    }

    /// Adds `method` of `owner`, answering whether it was new.
    pub(crate) fn insert(&mut self, owner: &str, method: &str) -> bool {
        if self.contains(owner, method) {
            return false;
        }
        let methods = self.methods.entry(owner.to_string()).or_default();
        methods.insert(method.to_string())
    }

    /// Adds every method of `other`.
    fn extend(&mut self, other: MethodSet) {
        for (owner, methods) in other.methods {
            self.methods.entry(owner).or_default().extend(methods);
        }
    }

    /// Every method of the set, with the type declaring it.
    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        (self.methods.iter()).flat_map(|(owner, methods)| {
            methods
                .iter()
                .map(move |method| (owner.as_str(), method.as_str()))
        })
    }
}

/// The receiver of a method call, as the questions of whether the call
/// writes it read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CalledReceiver {
    /// The method is not named, or the receiver's type is not known.
    Unknown,
    /// A value of a type declaring methods, by the type's identity, with
    /// whether it is a built-in collection.
    Owned { owner: String, is_collection: bool },
    /// A value of a type parameter, with the identity of each trait
    /// bounding it.
    Parameter(Vec<String>),
    /// A value of a type declaring no methods.
    Ownerless,
}

/// One of the questions [`ReceiverWrites`] answers of a method call.
pub(crate) type ReceiverQuestion = fn(&ReceiverWrites, &CalledReceiver, &str) -> bool;

/// An enum method that replaces its receiver where no call can restore it:
/// a method the compiler or a container's runtime calls on a value it only
/// lends ([`unrestorable_receiver`]).
#[derive(Debug, Clone)]
pub struct RefusedReplacement {
    pub owner: String,
    pub method: String,
    pub reason: UnrestorableReceiver,
    /// Where the body assigns `self`, or calls the method on `self` that does.
    pub span: Span,
}

/// Why a method's receiver has no place a call could restore it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnrestorableReceiver {
    /// The method runs as an instance is built or released.
    Construction,
    /// A container's runtime calls the method on elements it only lends.
    ContainerElement,
}

/// Why a method named `name` cannot restore its receiver, when it cannot:
/// the methods building and releasing an instance run, and the ones a
/// container's runtime thunk calls on its elements.
fn unrestorable_receiver(name: &str) -> Option<UnrestorableReceiver> {
    if CONSTRUCTION_METHOD_NAMES.contains(&name) {
        Some(UnrestorableReceiver::Construction)
    } else if THUNK_METHOD_NAMES.contains(&name) {
        Some(UnrestorableReceiver::ContainerElement)
    } else {
        None
    }
}

impl TypeChecker {
    /// Reports `MER_TYP_091` for each enum method replacing its receiver
    /// where no call can restore it.
    pub(crate) fn report_unrestorable_replacements(&mut self) {
        let refused = std::mem::take(&mut self.receiver_writes.refused);
        for replacement in refused {
            let reason = match replacement.reason {
                UnrestorableReceiver::Construction => "it runs as an instance is built or released",
                UnrestorableReceiver::ContainerElement => {
                    "a container calls it on elements it only lends"
                }
            };
            self.report_error_with_help(
                DiagnosticCode::TypReceiverReplaced,
                format!(
                    "'{}.{}' replaces its receiver, but {reason}, so no caller's place gets the new value back",
                    replacement.owner, replacement.method
                ),
                replacement.span,
                "return the new value instead, or replace the receiver in a method of its own"
                    .to_string(),
            );
        }
    }
}

impl ReceiverWrites {
    /// Whether calling `method` on an instance of the class `class` can
    /// write the receiver: it does, or it was never analysed.
    pub fn writes_receiver(&self, class: &str, method: &str) -> bool {
        self.writers.contains(class, method) || !self.analysed.contains(class, method)
    }

    /// Whether calling `method` on a value of the type `owner` is shown to
    /// write the receiver: the body it runs on an instance of `owner` does,
    /// or, `owner` being a trait or a base class, the body of some class
    /// extending or implementing it does. A method no analysed body answers
    /// for is shown to write nothing, so a refusal reads this answer and
    /// never refuses a call nothing shows writes.
    pub fn proves_write(&self, owner: &str, method: &str) -> bool {
        self.writers.contains(owner, method) || self.value_writers.contains(owner, method)
    }

    /// Whether calling `method` on `receiver` may write the receiver's own
    /// block, which a copy made before the call must hold apart from every
    /// other holder of it: a built-in collection's method whose body writes
    /// it or was never analysed, and a method replacing the receiver whole.
    /// A type parameter's or an unknown receiver's call writes no block a
    /// copy is made for.
    pub(crate) fn may_write_block(&self, receiver: &CalledReceiver, method: &str) -> bool {
        match receiver {
            CalledReceiver::Owned {
                owner,
                is_collection,
            } => {
                self.replaces_receiver(owner, method)
                    || *is_collection && self.writes_receiver(owner, method)
            }
            CalledReceiver::Unknown | CalledReceiver::Parameter(_) | CalledReceiver::Ownerless => {
                false
            }
        }
    }

    /// Whether calling `method` on `receiver` may change the value the
    /// receiver is: any method that may write it, a type parameter's and an
    /// unknown receiver's included, since no analysis rules them out. A copy
    /// made on a parameter's entry reads this answer: an unneeded copy costs
    /// time, a missing one loses a write.
    pub(crate) fn may_change_value(&self, receiver: &CalledReceiver, method: &str) -> bool {
        match receiver {
            CalledReceiver::Unknown | CalledReceiver::Parameter(_) => true,
            CalledReceiver::Owned { owner, .. } => {
                self.replaces_receiver(owner, method)
                    || self.writes_receiver(owner, method)
                    || self.proves_write(owner, method)
            }
            CalledReceiver::Ownerless => false,
        }
    }

    /// Whether calling `method` on `receiver` is shown to change the value
    /// the receiver is ([`Self::proves_write`]): a type parameter's call is
    /// answered by each trait bounding it, since every type the parameter
    /// stands for implements one, and an unknown receiver's call is shown to
    /// change nothing. A refusal, and a loop binding its element slot, read
    /// this answer, so neither rests on a write nothing shows.
    pub(crate) fn shows_value_change(&self, receiver: &CalledReceiver, method: &str) -> bool {
        match receiver {
            CalledReceiver::Owned { owner, .. } => {
                self.replaces_receiver(owner, method) || self.proves_write(owner, method)
            }
            CalledReceiver::Parameter(bounds) => {
                (bounds.iter()).any(|bound| self.proves_write(bound, method))
            }
            CalledReceiver::Unknown | CalledReceiver::Ownerless => false,
        }
    }

    /// The fields of `receiver` a call of `method` on it writes by what the
    /// bodies it may run state ([`StatedWrites`]), a type parameter's call
    /// answered by each trait bounding it; `None` when no body states a
    /// write. Unlike [`Self::shows_value_change`], a body that only hands its
    /// receiver on, binds it or captures it states none: a call lends, and a
    /// second name is a copy. A refusal of the call itself reads this answer.
    pub(crate) fn stated_fields(
        &self,
        receiver: &CalledReceiver,
        method: &str,
    ) -> Option<WrittenFields> {
        let owners = match receiver {
            CalledReceiver::Owned { owner, .. } => std::slice::from_ref(owner),
            CalledReceiver::Parameter(bounds) => bounds.as_slice(),
            CalledReceiver::Unknown | CalledReceiver::Ownerless => &[],
        };
        self.stated.fields_of(owners, method)
    }

    /// Whether a body a call of `method` on `receiver` may run states a write
    /// of it ([`Self::stated_fields`]): a body handing its receiver on to a
    /// call that lends it states none.
    pub(crate) fn states_write(&self, receiver: &CalledReceiver, method: &str) -> bool {
        self.stated_fields(receiver, method).is_some()
    }

    /// Whether the body an instance of exactly the type `owner` runs for
    /// `method` states a write; false for a write only the body of a type
    /// implementing or extending `owner` states.
    pub(crate) fn states_itself(&self, owner: &str, method: &str) -> bool {
        self.stated.is_run_by(owner, method)
    }

    /// Adds the writes the method bodies state, found by
    /// [`MethodBodies::settle_stated_writes`].
    pub(crate) fn add_stated_writes(&mut self, stated: StatedWrites) {
        self.stated = stated;
    }

    /// Adds `writers`, found by [`MethodBodies::settle_value_writers`], with
    /// the fields every writer of its receiver writes. A method already
    /// shown to change the value its receiver is, through the body of a
    /// class extending its own, writes every field.
    pub(crate) fn add_value_writers(&mut self, writers: ValueWriters) {
        let ValueWriters {
            methods,
            mut fields,
        } = writers;
        fields.forget(&self.value_writers);
        self.value_writers.extend(methods);
        self.value_fields = fields;
    }

    /// What calling `method` on an instance of the class `class` may write
    /// of its receiver: nothing (`None`); every field, when the method was
    /// never analysed or makes a write naming no one field; or the fields
    /// named, when each write it makes, to the receiver itself or below it,
    /// lands in one of those fields ([`value_writers`]). The one answer to
    /// whether a call writes the receiver at a given field.
    pub(crate) fn written_below(&self, class: &str, method: &str) -> Option<&WrittenFields> {
        if !self.analysed.contains(class, method) {
            return Some(&EVERY_FIELD);
        }
        if !self.proves_write(class, method) {
            return None;
        }
        Some((self.value_fields.get(class, method)).unwrap_or(&EVERY_FIELD))
    }

    /// Whether calling `method` on an instance of the enum `owner` assigns
    /// the receiver whole, itself or through a method it calls on `self`, so
    /// every call takes the receiver's place and restores it; false for any
    /// other pair. The one answer the ownership checks, the method bodies MIR
    /// lowering binds and every call of them read.
    pub fn replaces_receiver(&self, owner: &str, method: &str) -> bool {
        self.replacers.contains(owner, method)
    }

    /// The receiver writers among the classes `statements` declare, at any
    /// depth of top-level blocks, each class and trait named by `identity`.
    #[cfg(test)]
    pub(crate) fn of<'s>(
        statements: impl Iterator<Item = &'s Statement>,
        identity: impl Fn(&Expression) -> Option<String>,
        callees: &Callees,
    ) -> Self {
        let loops = crate::type_checker::loop_facts::LoopFacts::default();
        let slots = ReceiverSlotMentions::default();
        Self::of_bodies(&MethodBodies::of(
            statements,
            identity,
            callees,
            (&loops, &slots),
        ))
    }

    /// The receiver writers among the method bodies `bodies` holds.
    pub(crate) fn of_bodies(bodies: &MethodBodies<'_>) -> Self {
        let declarations = &bodies.declarations;
        let mut writes = Self::default();
        for class in &declarations.classes {
            let is_enum = declarations.enums.contains(class);
            let methods = declarations.methods_of(class);
            let analysis = Analysis::of(bodies, &methods);
            let writers = analysis.closure(|fact| fact.writes, true);
            let replacers = analysis.closure(|fact| fact.replaced_at.is_some(), false);
            for (name, node) in &methods {
                if writers.contains(node) {
                    writes.writers.insert(class, name);
                    for ancestor in declarations.lineage(class).into_iter().skip(1) {
                        writes.value_writers.insert(ancestor, name);
                    }
                }
                if is_enum && replacers.contains(node) {
                    match unrestorable_receiver(name) {
                        None => {
                            writes.replacers.insert(class, name);
                        }
                        Some(reason) => writes.refused.push(RefusedReplacement {
                            owner: class.clone(),
                            method: name.to_string(),
                            reason,
                            span: analysis.replacement_site(node, &replacers),
                        }),
                    }
                }
                writes.analysed.insert(class, name);
            }
        }
        writes
    }
}

/// Every method body the classes, enums and traits of a program declare,
/// each walked once, with what it does with its receiver: what the block
/// analysis of [`ReceiverWrites`] and the value writers settled once every
/// body is checked both read.
pub(crate) struct MethodBodies<'s> {
    declarations: Declarations<'s>,
    /// What each method body does with `self`, by the body's id.
    facts: HashMap<usize, BodyFacts<'s>>,
    /// The writes each method body makes below its receiver, by the body's
    /// id.
    paths: HashMap<usize, PathFacts<'s>>,
}

impl<'s> MethodBodies<'s> {
    /// The method bodies the classes, enums and traits `statements` declare,
    /// at any depth of top-level blocks, each named by `identity`, with the
    /// loop bindings and the receiver's payload slots among their mentions
    /// read off `loops` and `slots`.
    pub(crate) fn of(
        statements: impl Iterator<Item = &'s Statement>,
        identity: impl Fn(&Expression) -> Option<String>,
        callees: &Callees,
        (loops, slots): (&LoopFacts, &ReceiverSlotMentions),
    ) -> Self {
        let declarations = Declarations::of(statements, &identity);
        let mut facts = HashMap::new();
        let mut paths = HashMap::new();
        for &(_, body) in declarations.bodies.values().flatten() {
            let writes = BodyWrites::of(body);
            facts.insert(body.id, BodyFacts::of(&writes, callees, (loops, slots)));
            paths.insert(body.id, PathFacts::of_body(&writes, (loops, slots)));
        }
        Self {
            declarations,
            facts,
            paths,
        }
    }
}

/// One method body: the class or trait that declares it and its name.
type Node<'d> = (&'d str, &'d str);

/// The classes and traits a program declares, each with the methods it
/// writes a body for, and the classes and traits each extends or implements.
struct Declarations<'s> {
    classes: Vec<String>,
    /// The enums among `classes`.
    enums: HashSet<String>,
    bodies: HashMap<String, Vec<(&'s str, &'s Statement)>>,
    parents: HashMap<String, Vec<String>>,
}

impl<'s> Declarations<'s> {
    fn of(
        statements: impl Iterator<Item = &'s Statement>,
        identity: &impl Fn(&Expression) -> Option<String>,
    ) -> Self {
        let mut declarations = Self {
            classes: Vec::new(),
            enums: HashSet::new(),
            bodies: HashMap::new(),
            parents: HashMap::new(),
        };
        for statement in statements.flat_map(top_level) {
            declarations.add(statement, identity);
        }
        declarations
    }

    fn add(&mut self, statement: &'s Statement, identity: &impl Fn(&Expression) -> Option<String>) {
        match &statement.node {
            StatementKind::Class(class) => {
                let Some(name) = identity(&class.name) else {
                    return;
                };
                let parents = class.base_class.iter().map(|base| &**base);
                let named: Vec<String> = (parents.chain(&class.traits))
                    .filter_map(|parent| type_named(parent, identity))
                    .collect();
                self.parents.insert(name.clone(), named);
                self.bodies.insert(name.clone(), bodies(&class.body));
                self.classes.push(name);
            }
            StatementKind::Trait(name, _, parents, body, _, _) => {
                let Some(name) = identity(name) else {
                    return;
                };
                let named = (parents.iter())
                    .filter_map(|parent| type_named(parent, identity))
                    .collect();
                self.parents.insert(name.clone(), named);
                self.bodies.insert(name, bodies(body));
            }
            StatementKind::Enum(name, _, _, methods, _, _) => {
                let Some(name) = identity(name) else {
                    return;
                };
                self.parents.insert(name.clone(), Vec::new());
                self.bodies.insert(name.clone(), bodies(methods));
                self.enums.insert(name.clone());
                self.classes.push(name);
            }
            StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Expression(_)
            | StatementKind::Block(_)
            | StatementKind::Variable(..)
            | StatementKind::If(..)
            | StatementKind::While(..)
            | StatementKind::For(..)
            | StatementKind::Forall { .. }
            | StatementKind::GpuFrame(..)
            | StatementKind::GpuFrameBlock(_)
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Return(_)
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::Struct(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => {}
        }
    }

    /// The body each method an instance of `class` runs comes from, by
    /// name: its own, then those of its base classes and traits it does not
    /// declare itself, nearest first.
    fn methods_of<'d>(&'d self, class: &str) -> HashMap<&'d str, Node<'d>> {
        let mut methods = HashMap::new();
        for owner in self.lineage(class) {
            for &(name, _) in self.bodies_of(owner) {
                methods.entry(name).or_insert((owner, name));
            }
        }
        methods
    }

    /// The body of `method` the parents of `owner` supply, nearest first.
    fn inherited<'d>(&'d self, owner: &str, method: &str) -> Option<Node<'d>> {
        (self.lineage(owner).into_iter().skip(1)).find_map(|parent| {
            let &(name, _) = (self.bodies_of(parent).iter()).find(|&&(name, _)| name == method)?;
            Some((parent, name))
        })
    }

    /// The body `node` names.
    fn body(&self, (owner, method): Node<'_>) -> Option<&'s Statement> {
        (self.bodies_of(owner).iter())
            .find(|&&(name, _)| name == method)
            .map(|&(_, body)| body)
    }

    fn bodies_of(&self, owner: &str) -> &[(&'s str, &'s Statement)] {
        self.bodies.get(owner).map_or(&[], Vec::as_slice)
    }

    /// `name` and every class and trait it extends or implements that this
    /// program declares, nearest first, each once.
    fn lineage<'d>(&'d self, name: &str) -> Vec<&'d str> {
        let mut lineage: Vec<&'d str> = (self.parents.get_key_value(name))
            .map(|(name, _)| name.as_str())
            .into_iter()
            .collect();
        let mut next = 0;
        while let Some(&current) = lineage.get(next) {
            next += 1;
            for parent in self.parents.get(current).into_iter().flatten() {
                let Some((parent, _)) = self.parents.get_key_value(parent) else {
                    continue;
                };
                if !lineage.contains(&parent.as_str()) {
                    lineage.push(parent.as_str());
                }
            }
        }
        lineage
    }
}

/// What every body an instance of one class can run does with its
/// receiver, keyed by body.
struct Analysis<'s, 'd> {
    declarations: &'d Declarations<'s>,
    methods: &'d HashMap<&'d str, Node<'d>>,
    facts: HashMap<Node<'d>, &'d BodyFacts<'s>>,
}

impl<'s, 'd> Analysis<'s, 'd> {
    /// The facts of the bodies `methods` name and of every parent body a
    /// call on `super` in one of them reaches.
    fn of(bodies: &'d MethodBodies<'s>, methods: &'d HashMap<&'d str, Node<'d>>) -> Self {
        let declarations = &bodies.declarations;
        let mut facts = HashMap::new();
        let mut pending: Vec<Node<'d>> = methods.values().copied().collect();
        while let Some(node) = pending.pop() {
            if facts.contains_key(&node) {
                continue;
            }
            let Some(fact) = (declarations.body(node)).and_then(|body| bodies.facts.get(&body.id))
            else {
                continue;
            };
            pending.extend(
                (fact.calls_on_super.iter())
                    .filter_map(|method| declarations.inherited(node.0, method)),
            );
            facts.insert(node, fact);
        }
        Self {
            declarations,
            methods,
            facts,
        }
    }

    /// The bodies `does` holds of themselves, then, round by round, those
    /// calling one on `self` or `super`, and those calling a method no body is
    /// found for when `unknown_does`.
    fn closure(
        &self,
        does: impl Fn(&BodyFacts<'s>) -> bool,
        unknown_does: bool,
    ) -> HashSet<Node<'d>> {
        let mut found: HashSet<Node<'d>> = (self.facts.iter())
            .filter(|(_, fact)| does(fact))
            .map(|(&node, _)| node)
            .collect();
        loop {
            let callers: Vec<Node<'d>> = (self.facts.iter())
                .filter(|(node, _)| !found.contains(*node))
                .filter(|(&node, fact)| self.calls_one_of(node, fact, &found, unknown_does))
                .map(|(&node, _)| node)
                .collect();
            if callers.is_empty() {
                return found;
            }
            found.extend(callers);
        }
    }

    /// Where the replacing body `node` replaces its receiver: the assignment
    /// to `self` it makes itself, else the first call on `self` of a method
    /// among `replacers`.
    fn replacement_site(&self, node: &Node<'d>, replacers: &HashSet<Node<'d>>) -> Span {
        let Some(fact) = self.facts.get(node) else {
            return Span::default();
        };
        let called = |(method, span): &(&str, Span)| {
            let callee = self.methods.get(method)?;
            replacers.contains(callee).then_some(*span)
        };
        (fact.replaced_at)
            .or_else(|| fact.calls_on_self.iter().find_map(called))
            .unwrap_or_default()
    }

    /// Whether the body `node`, doing `fact`, calls a method among `callees`,
    /// or one no body is found for when `unknown_counts`.
    fn calls_one_of(
        &self,
        node: Node<'d>,
        fact: &BodyFacts<'s>,
        callees: &HashSet<Node<'d>>,
        unknown_counts: bool,
    ) -> bool {
        let counts = |callee: Option<Node<'d>>| {
            callee.map_or(unknown_counts, |callee| callees.contains(&callee))
        };
        (fact.calls_on_self.iter()).any(|(method, _)| counts(self.methods.get(method).copied()))
            || (fact.calls_on_super.iter())
                .any(|method| counts(self.declarations.inherited(node.0, method)))
    }
}

/// The identity of the class or trait the reference `expression` names,
/// read through the type arguments it is written with (`Queryable<T>`).
fn type_named(
    expression: &Expression,
    identity: &impl Fn(&Expression) -> Option<String>,
) -> Option<String> {
    identity(expression).or_else(|| {
        let (ExpressionKind::TypeDeclaration(named, ..) | ExpressionKind::GenericType(named, ..)) =
            &expression.node
        else {
            return None;
        };
        type_named(named, identity)
    })
}

/// `statement`, or the statements of the top-level block it is.
fn top_level(statement: &Statement) -> Vec<&Statement> {
    if let StatementKind::Block(statements) = &statement.node {
        statements.iter().collect()
    } else {
        vec![statement]
    }
}

/// The methods `body` declares with a body of their own, by name.
fn bodies(body: &[Statement]) -> Vec<(&str, &Statement)> {
    body.iter()
        .filter_map(|statement| {
            let StatementKind::FunctionDeclaration(declaration) = &statement.node else {
                return None;
            };
            let body = declaration.body.as_deref()?;
            Some((declaration.name.as_str(), body))
        })
        .collect()
}

/// What one method body does with `self`.
#[derive(Debug, Default)]
struct BodyFacts<'b> {
    /// Whether the body writes the receiver itself.
    writes: bool,
    /// The fields of `self` those writes land in, each write to `self`
    /// whole, to an element of it, or of a kind naming no field counting
    /// as every field.
    written: WrittenFields,
    /// The fields of `self` the writes among those the text states land in:
    /// an assignment, an `out` argument, or an argument a runtime entry point
    /// writes in place. Handing `self` on, binding it or capturing it states
    /// no write.
    stated: WrittenFields,
    /// Where the body first assigns the receiver whole itself, if it does.
    replaced_at: Option<Span>,
    /// Whether the body names the receiver anywhere.
    mentions_receiver: bool,
    /// The methods the body calls on `self`, each where it calls it.
    calls_on_self: Vec<(&'b str, Span)>,
    /// The methods the body calls on `super`.
    calls_on_super: Vec<&'b str>,
}

impl<'b> BodyFacts<'b> {
    /// The facts of the function body `body`, read off its mentions of the
    /// receiver and of the receiver's payload slots `slots` names
    /// ([`BodyWrites`]), the place each slot names read off `loops`.
    fn of(
        writes: &BodyWrites<'b>,
        callees: &Callees,
        (loops, slots): (&LoopFacts, &ReceiverSlotMentions),
    ) -> Self {
        let mut facts = Self::default();
        for mention in &writes.mentions {
            if let Some(word) = receiver_word(mention.expression) {
                facts.receiver_mention(mention, word, callees);
            } else if slots.names(mention) && writes_slot_in_place(mention, callees) {
                facts.state_write(slot_field(loops, mention.expression.id).as_deref());
            }
        }
        facts
    }

    /// A write to the receiver itself, landing in `field` of it, or in
    /// every field when `None`.
    fn write(&mut self, field: Option<&str>) {
        self.writes = true;
        self.written.add(field);
    }

    /// A write the text states, landing in `field` of the receiver, or in
    /// every field when `None`.
    fn state_write(&mut self, field: Option<&str>) {
        self.write(field);
        self.stated.add(field);
    }

    /// A mention of the receiver: a write when a closure holds it, when it
    /// starts an assignment's target, when it or a field or element of it is
    /// handed to an `out` parameter, when it is handed to a runtime entry
    /// point that does not only read it, or when it stands anywhere but a
    /// read; a replacement when it is assigned whole or handed whole to an
    /// `out` parameter; a call to follow when a method is called on it.
    fn receiver_mention(&mut self, mention: &Mention<'b>, word: ReceiverWord, callees: &Callees) {
        self.mentions_receiver = true;
        if mention.scope == Scope::Closure {
            self.write(None);
            return;
        }
        match mention.role {
            Some(Role::Assigned { target, .. }) => {
                self.state_write(assigned_field(target).as_deref());
                let replaces = word == ReceiverWord::Itself
                    && mention.scope == Scope::Body
                    && std::ptr::eq(target, mention.expression);
                if replaces && self.replaced_at.is_none() {
                    self.replaced_at = Some(mention.expression.span);
                }
            }
            Some(Role::Receiver { object, method, .. })
                if std::ptr::eq(object, mention.expression) =>
            {
                if let ExpressionKind::Identifier(method, _) = &method.node {
                    match word {
                        ReceiverWord::Itself => {
                            (self.calls_on_self).push((method.as_str(), mention.expression.span))
                        }
                        ReceiverWord::Super => self.calls_on_super.push(method.as_str()),
                    }
                }
            }
            Some(Role::Argument {
                callee,
                arguments,
                index,
                is_bare,
                ..
            }) if word == ReceiverWord::Itself
                && mention.scope == Scope::Body
                && (callees.binds_out)(callee, arguments, index) =>
            {
                self.write(None);
                let handed = arguments.get(index).map(|handed| argument_value(handed).0);
                self.stated.add(handed.and_then(assigned_field).as_deref());
                if is_bare && self.replaced_at.is_none() {
                    self.replaced_at = Some(mention.expression.span);
                }
            }
            Some(Role::Argument {
                callee,
                index,
                is_bare,
                ..
            }) => {
                let effect = runtime_callee(callee, callees.runtime).filter(|_| is_bare);
                let writes = match effect {
                    Some(effect) => !effect.only_reads(index),
                    None => mention.place == Place::Value,
                };
                if effect.is_some_and(|effect| effect.changes_argument(index)) {
                    self.state_write(None);
                } else if writes {
                    self.write(None);
                }
            }
            Some(Role::Receiver { .. }) | None => {
                if mention.place == Place::Value {
                    self.write(None);
                }
            }
        }
    }
}

/// Whether `mention`, of a payload slot naming a place reached from the
/// receiver, writes that place itself, as an assignment through `self`
/// does: it starts an assignment's target, or is handed to an `out`
/// parameter, in the body itself. A method called on the slot, or a call it
/// is lent to, writes a value below the receiver
/// ([`value_writers::PathFacts`]).
fn writes_slot_in_place(mention: &Mention, callees: &Callees) -> bool {
    if mention.scope != Scope::Body {
        return false;
    }
    match mention.role {
        Some(Role::Assigned { .. }) => true,
        Some(Role::Argument {
            callee,
            arguments,
            index,
            ..
        }) => (callees.binds_out)(callee, arguments, index),
        Some(Role::Receiver { .. }) | None => false,
    }
}

/// The field of `self` the assignment to `target`, a path starting at
/// `self`, lands in: the path's first step, when it names a field.
fn assigned_field(target: &Expression) -> Option<String> {
    match PlaceKey::of(target, |_| None, &ConstantIndexes::default())?
        .steps
        .first()?
    {
        KeyStep::Field(field) => Some(field.clone()),
        KeyStep::Element(_) => None,
    }
}

/// How a method body names its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiverWord {
    /// `self`, whose methods dispatch as the instance's class has them.
    Itself,
    /// `super`, whose methods are the parent chain's.
    Super,
}

/// How `expression` names the receiver, if it is the receiver itself.
fn receiver_word(expression: &Expression) -> Option<ReceiverWord> {
    if let ExpressionKind::NamedArgument(_, value) = &expression.node {
        return receiver_word(value);
    }
    if matches!(expression.node, ExpressionKind::Super) {
        return Some(ReceiverWord::Super);
    }
    let ExpressionKind::Identifier(name, None) = &expression.node else {
        return None;
    };
    (name == RECEIVER).then_some(ReceiverWord::Itself)
}

/// What the runtime entry point `callee` names does, when it names one.
fn runtime_callee<'r>(
    callee: &Expression,
    runtime: &'r RuntimeEffects,
) -> Option<&'r RuntimeEffect> {
    let ExpressionKind::Identifier(name, None) = &callee.node else {
        return None;
    };
    runtime.get(name.as_str()).map(|effect| &**effect)
}

mod instance_writes;
mod stated_writes;
#[cfg(test)]
mod tests;
mod value_writers;

pub(crate) use instance_writes::{InstanceWrite, ParameterCall};
use stated_writes::StatedWrites;
pub use value_writers::WrittenFields;
use value_writers::{slot_field, FieldsWritten, PathFacts, ValueWriters};
