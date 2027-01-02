// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which fields of its receiver a method may overwrite, and which fields of
//! what it captures a closure may, when neither overwrites anything else
//! another name holds that its caller cannot tell from the call.
//!
//! A loud callee may release a value another name holds; this says which. A
//! method that replaces `self.held` releases what that field held, and leaves
//! `p.other` where it was for the whole of `p.replaced(p.other)`, so its
//! caller lends the field with no count. A method storing only words through
//! its receiver (`self.count += 1`) overwrites nothing that is counted.
//!
//! The answer for one body is a set of fields, or nothing known. Each
//! operation adds the field it may overwrite:
//!
//! - a store rooted at the receiver, a runtime call writing in place a value
//!   reached from it, and a value moved out of it: the first field on the way;
//! - a store into a local of the body's own, by value steps or through a value
//!   the body built, adds nothing; nor does the end of such a local: a drop
//!   hook it runs receives a value with one owner and what that value holds,
//!   which never holds a resource another name owns;
//! - a call to another body adds what its callee overwrites of its receiver,
//!   read at the place it is handed: `self` whole, or a part of it. Where
//!   nothing is known of the callee, it may overwrite whatever it is handed;
//! - a closure built over a value adds what the closure's body overwrites of
//!   what it captures, read at the place it captured.
//!
//! Two writes are left to the caller, which sees them at the call: one
//! through an `out` parameter, whose place the call names, and one a closure
//! the body is handed makes when it is called, which the body building that
//! closure accounts for ([`super::overwritten_places`]).
//!
//! A closure's body is read the same way, each value it captures standing in
//! for the receiver.
//!
//! Any other loud operation — a virtual call, a call of a closure read out of
//! another value, a kernel launch, a runtime call running code of the program,
//! a store through a second name for a value (`let t = self.part`, then
//! `t.n = ..`) — leaves nothing known.
//! The least fixpoint over the program starts from every body overwriting
//! nothing, so a recursive method adds only what it overwrites itself.
//!
//! What a shared instance reaches is not followed: a class whose instances
//! may be shared holds no resource, so a caller reads this answer only for a
//! value no such instance leads to.

use super::{
    built_closure, called_program_symbol, handed_closures, holds_fields_apart, CallFacts,
    Classifier, HeapEffects, Noise, Phase, TypeKind,
};
use crate::mir::facts::ProgramFacts;
use crate::mir::place::PlaceContext;
use crate::mir::symbol::Symbol;
use crate::mir::terminator::{arg_mode, ArgMode, FieldSet};
use crate::mir::type_facts::DropHookReach;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, Body, Local, Operand, Place, PlaceElem, Rvalue, Statement,
    StatementKind, Terminator, TerminatorKind,
};
use std::collections::HashSet;

/// What the bodies of a program may overwrite of their receivers.
pub(super) struct ReceiverOverwrites {
    fields: Vec<Option<FieldSet>>,
}

/// Where a place a body writes, or hands on, is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// In a value of the body's own, or as a word.
    Apart,
    /// In an `out` parameter, a write to which the caller sees at the call.
    Out,
    /// Under this field of the receiver, or of a value a closure captured.
    Field(usize),
    /// The whole receiver, or the whole of a value a closure captured.
    Receiver,
    /// Anywhere.
    Unknown,
}

impl Held {
    /// The fields of the receiver overwriting what is held there may
    /// overwrite; `None` when they are not known.
    fn overwritten(self) -> Option<FieldSet> {
        match self {
            Held::Apart | Held::Out => Some(FieldSet::default()),
            Held::Field(field) => FieldSet::of(field),
            Held::Receiver | Held::Unknown => None,
        }
    }
}

/// A call of one body to bodies of the program that may be loud.
struct LoudCall {
    callees: Vec<usize>,
    /// Where the value the callee is called on is held, or the value a
    /// closure captures.
    receiver: Held,
    /// What an unknown callee may overwrite of everything it is handed.
    handed: Option<FieldSet>,
}

/// What one body's own operations may overwrite, and the calls it makes.
struct OwnOverwrites {
    fields: Option<FieldSet>,
    calls: Vec<LoudCall>,
}

impl ReceiverOverwrites {
    /// The fields each body of `program` may overwrite; `calls` holds the
    /// facts `effects` found of the calls of each, in order.
    pub(super) fn of(
        program: &[(Symbol, Body)],
        facts: &ProgramFacts,
        (effects, calls): (&HeapEffects, &[CallFacts]),
        hooks: &DropHookReach,
    ) -> Self {
        let bodies: Vec<OwnOverwrites> = (program.iter().zip(facts.iter()).zip(calls))
            .map(|(((_, body), facts), calls)| {
                let classifier = Classifier::of(body, facts.ownership(), Phase::Lowered, hooks);
                own_overwrites(&classifier, effects, &calls.quiet)
            })
            .collect();
        let mut fields: Vec<Option<FieldSet>> = bodies.iter().map(|own| own.fields).collect();
        let mut changed = true;
        while changed {
            changed = false;
            for (index, own) in bodies.iter().enumerate() {
                let reached = (own.calls.iter())
                    .map(|call| overwritten_by_call(call, &fields))
                    .fold(fields[index], FieldSet::union_known);
                if reached != fields[index] {
                    fields[index] = reached;
                    changed = true;
                }
            }
        }
        ReceiverOverwrites { fields }
    }

    /// The fields of its receiver the callee `terminator` calls directly may
    /// overwrite; `None` when they are not known, or it calls none.
    pub(super) fn by_callee(
        &self,
        effects: &HeapEffects,
        terminator: &Terminator,
    ) -> Option<FieldSet> {
        let bodies = effects.bodies_of(called_program_symbol(terminator)?)?;
        union_of(bodies, &self.fields)
    }

    /// The fields of what they capture the closures `terminator`, a call
    /// `classifier`'s body makes, hands its callee may overwrite; `None` when
    /// they are not known, or it hands none.
    pub(super) fn by_closures(
        &self,
        effects: &HeapEffects,
        classifier: &Classifier,
        terminator: &Terminator,
    ) -> Option<FieldSet> {
        let TerminatorKind::Call { args, .. } = &terminator.kind else {
            return None;
        };
        let mut closures = handed_closures(&classifier.types, args).peekable();
        closures.peek()?;
        closures
            .map(|closure| {
                let (symbol, _) = built_closure(classifier.body, closure)?;
                union_of(effects.bodies_of(symbol)?, &self.fields)
            })
            .fold(Some(FieldSet::default()), FieldSet::union_known)
    }
}

/// What `bodies` may overwrite between them.
fn union_of(bodies: &[usize], fields: &[Option<FieldSet>]) -> Option<FieldSet> {
    (bodies.iter().map(|&body| fields[body])).fold(Some(FieldSet::default()), FieldSet::union_known)
}

/// The fields of its caller's receiver `call` may overwrite, with `fields`
/// known of every body so far.
fn overwritten_by_call(call: &LoudCall, fields: &[Option<FieldSet>]) -> Option<FieldSet> {
    let Some(of_callee) = union_of(&call.callees, fields) else {
        return call.handed;
    };
    if of_callee.is_empty() || call.receiver == Held::Receiver {
        return Some(of_callee);
    }
    call.receiver.overwritten()
}

/// What `body`'s own operations may overwrite, its calls set aside.
fn own_overwrites(
    classifier: &Classifier,
    effects: &HeapEffects,
    quiet: &HashSet<BasicBlock>,
) -> OwnOverwrites {
    let body = classifier.body;
    let mut own = OwnOverwrites {
        fields: (!body.is_gpu()).then(FieldSet::default),
        calls: Vec::new(),
    };
    let holders = Holders {
        classifier,
        second_names: second_names(classifier),
    };
    for (index, data) in body.basic_blocks.iter().enumerate() {
        for statement in &data.statements {
            own.add(holders.overwritten_by_statement(statement));
            own.calls
                .extend(holders.captures_of_a_closure(statement, effects));
        }
        let Some(terminator) = &data.terminator else {
            continue;
        };
        own.add(holders.overwritten_by_writes(terminator));
        if quiet.contains(&BasicBlock(index)) {
            continue;
        }
        match holders.call(terminator, effects) {
            CallEffect::Overwrites(fields) => own.add(fields),
            CallEffect::Calls(call) => own.calls.push(call),
        }
    }
    own
}

impl OwnOverwrites {
    fn add(&mut self, fields: Option<FieldSet>) {
        self.fields = FieldSet::union_known(self.fields, fields);
    }
}

/// What a terminator that is no quiet call may overwrite.
enum CallEffect {
    Overwrites(Option<FieldSet>),
    /// What the bodies it calls do.
    Calls(LoudCall),
}

/// Where each place of one body is held.
struct Holders<'c, 'b> {
    classifier: &'c Classifier<'b>,
    /// The locals that may be a second name for a value held elsewhere.
    second_names: HashSet<Local>,
}

impl Holders<'_, '_> {
    /// Where what `place` holds is.
    fn held(&self, place: &Place) -> Held {
        let classifier = self.classifier;
        if !self.is_receiver_or_capture(place.local) {
            return if self.is_own_value(place.local) {
                Held::Apart
            } else if classifier.is_out_parameter(place.local) {
                Held::Out
            } else {
                Held::Unknown
            };
        }
        match place.projection.first() {
            None => Held::Receiver,
            Some(PlaceElem::Field(field)) if classifier.holds_fields_of(place.local) => {
                Held::Field(*field)
            }
            Some(
                PlaceElem::Field(_)
                | PlaceElem::Index(..)
                | PlaceElem::VariantField { .. }
                | PlaceElem::Deref,
            ) => Held::Unknown,
        }
    }

    /// Whether `local` is the receiver, or holds a value a closure captured.
    fn is_receiver_or_capture(&self, local: Local) -> bool {
        let body = self.classifier.body;
        body.signature.receiver == Some(local) || body.captures.env_capture_locals.contains(&local)
    }

    /// Whether `local` is one of the body's own, holding a value it built or
    /// was handed back.
    fn is_own_value(&self, local: Local) -> bool {
        let body = self.classifier.body;
        !(1..=body.arg_count).contains(&local.0)
            && !body.captures.env_capture_locals.contains(&local)
            && !self.second_names.contains(&local)
    }

    /// What a store into `dest` may overwrite.
    fn overwritten_by_store(&self, dest: &Place) -> Option<FieldSet> {
        let is_own = !self.classifier.is_shared_store(dest);
        if is_own || self.classifier.is_slot_holding_no_reference(dest) {
            return Some(FieldSet::default());
        }
        self.held(dest).overwritten()
    }

    fn overwritten_by_statement(&self, statement: &Statement) -> Option<FieldSet> {
        let by_store = match &statement.kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                if self.names_receiver_for_good(rvalue) {
                    return None;
                }
                self.overwritten_by_store(dest)
            }
            StatementKind::StorageDead(place, _)
            | StatementKind::DecRef(place)
            | StatementKind::Dealloc(place) => {
                let is_receiver = self.is_receiver_or_capture(place.local);
                let ends_a_lent_parameter = place.projection.is_empty()
                    && !self.classifier.ownership.is_owned_param(place.local);
                if is_receiver && !ends_a_lent_parameter {
                    return None;
                }
                Some(FieldSet::default())
            }
            StatementKind::StorageLive(_)
            | StatementKind::IncRef(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => Some(FieldSet::default()),
        };
        let moved = self.moved_out(|moves| moves.visit_statement(BasicBlock(0), statement));
        FieldSet::union_known(by_store, moved)
    }

    /// Whether `rvalue` takes the address of the receiver or a part of it,
    /// through which a write names no field.
    fn names_receiver_for_good(&self, rvalue: &Rvalue) -> bool {
        matches!(rvalue, Rvalue::Ref(place) if self.is_receiver_or_capture(place.local))
    }

    /// What calling the closure `statement` builds overwrites, as one call of
    /// its body on each value it captures. A closure is called while a call it
    /// is handed to runs, or later by a body that read it out of another
    /// value, of which nothing is known.
    fn captures_of_a_closure(&self, statement: &Statement, effects: &HeapEffects) -> Vec<LoudCall> {
        let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
            &statement.kind
        else {
            return Vec::new();
        };
        let Rvalue::Aggregate(AggregateKind::Closure(symbol, _), captured) = rvalue else {
            return Vec::new();
        };
        let callees = effects.bodies_of(symbol).unwrap_or_default();
        (captured.iter())
            .map(|operand| LoudCall {
                callees: callees.to_vec(),
                receiver: self.handed(operand),
                handed: self.handed(operand).overwritten(),
            })
            .collect()
    }

    /// What `terminator` may overwrite where it writes its result and its
    /// `out` arguments, and by moving values out of the receiver.
    fn overwritten_by_writes(&self, terminator: &Terminator) -> Option<FieldSet> {
        let written = (terminator.written_places())
            .map(|place| self.overwritten_by_store(place))
            .fold(Some(FieldSet::default()), FieldSet::union_known);
        let moved = self.moved_out(|moves| moves.visit_terminator(BasicBlock(0), terminator));
        FieldSet::union_known(written, moved)
    }

    /// What the moves `visit` finds empty of the receiver.
    fn moved_out(&self, visit: impl FnOnce(&mut Moves)) -> Option<FieldSet> {
        let mut moves = Moves::default();
        visit(&mut moves);
        (moves.places.iter())
            .filter(|place| self.is_receiver_or_capture(place.local))
            .map(|place| self.held(place).overwritten())
            .fold(Some(FieldSet::default()), FieldSet::union_known)
    }

    /// What `terminator`, no quiet call, runs: nothing for one that calls
    /// nothing.
    fn call(&self, terminator: &Terminator, effects: &HeapEffects) -> CallEffect {
        let nothing = CallEffect::Overwrites(Some(FieldSet::default()));
        match self.classifier.noise(terminator) {
            Noise::Quiet => nothing,
            Noise::Matches(_) => CallEffect::Overwrites(None),
            Noise::Loud if self.calls_handed_closure(terminator) => nothing,
            Noise::Loud => CallEffect::Overwrites(self.overwritten_in_place(terminator)),
            Noise::Calls(symbol, args) => match effects.bodies_of(symbol) {
                Some(bodies) => CallEffect::Calls(LoudCall {
                    callees: bodies.to_vec(),
                    receiver: args.first().map_or(Held::Apart, |arg| self.handed(arg)),
                    handed: (args.iter())
                        .map(|arg| self.handed(arg).overwritten())
                        .fold(Some(FieldSet::default()), FieldSet::union_known),
                }),
                None => CallEffect::Overwrites(None),
            },
        }
    }

    /// Whether `terminator` calls a closure the body was handed as an
    /// argument, whose writes the body building it accounts for.
    fn calls_handed_closure(&self, terminator: &Terminator) -> bool {
        let TerminatorKind::Call { func, .. } = &terminator.kind else {
            return false;
        };
        (func.bare_local()).is_some_and(|closure| {
            (1..=self.classifier.body.arg_count).contains(&closure.0)
                && !self.classifier.is_out_parameter(closure)
        })
    }

    /// Where a value handed to a call is held, as far as its callee can reach
    /// another value through it.
    fn handed(&self, arg: &Operand) -> Held {
        match arg.place() {
            Some(place) if !self.classifier.leads_nowhere(place) => self.held(place),
            Some(_) | None => Held::Apart,
        }
    }

    /// What the loud runtime call `terminator` makes may overwrite; nothing is
    /// known of any other terminator.
    fn overwritten_in_place(&self, terminator: &Terminator) -> Option<FieldSet> {
        (self.classifier.written_in_place(terminator)?.into_iter())
            .map(|place| self.held(place).overwritten())
            .fold(Some(FieldSet::default()), FieldSet::union_known)
    }
}

/// Collects every place a MIR fragment moves a value out of.
#[derive(Default)]
struct Moves {
    places: Vec<Place>,
}

impl Visitor for Moves {
    fn visit_operand(&mut self, operand: &Operand, _location: BasicBlock) {
        if let Operand::Move(place) = operand {
            self.places.push(place.clone());
        }
    }

    fn visit_place(&mut self, _place: &Place, _context: PlaceContext, _location: BasicBlock) {}
}

/// The locals some definition of which copies a value held elsewhere, or is
/// lent one: a whole or projected copy, a view of one at another type, a
/// value built out of copies that lead on, an address, an entry a call lends
/// out of what it is handed, an `out` argument. A local a move defines from
/// one of them is another.
fn second_names(classifier: &Classifier) -> HashSet<Local> {
    let body = classifier.body;
    let mut names = HashSet::new();
    let mut moved: Vec<(Local, Local)> = Vec::new();
    for data in &body.basic_blocks {
        for statement in &data.statements {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                continue;
            };
            if let Some(from) = moved_whole(rvalue) {
                moved.push((from, dest.local));
            } else if copies_a_way_on(classifier, rvalue) {
                names.insert(dest.local);
            }
        }
        let Some(terminator) = &data.terminator else {
            continue;
        };
        let lent = crate::mir::lent_entry(&terminator.kind).map(|(entry, _)| entry);
        names.extend(lent);
        names.extend(out_arguments(terminator).map(|place| place.local));
    }
    loop {
        let before = names.len();
        for (from, into) in &moved {
            if names.contains(from) {
                names.insert(*into);
            }
        }
        if names.len() == before {
            return names;
        }
    }
}

/// The places the call `terminator` makes assigns through an `out` argument.
fn out_arguments(terminator: &Terminator) -> impl Iterator<Item = &Place> {
    let (args, modes): (&[Operand], &[ArgMode]) = match &terminator.kind {
        TerminatorKind::Call {
            args, arg_modes, ..
        }
        | TerminatorKind::VirtualCall {
            args, arg_modes, ..
        } => (args, arg_modes),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => (&[], &[]),
    };
    (args.iter().enumerate())
        .filter(|(position, _)| arg_mode(modes, *position) == ArgMode::Out)
        .filter_map(|(_, arg)| arg.place())
}

/// The local `rvalue` moves whole.
fn moved_whole(rvalue: &Rvalue) -> Option<Local> {
    let Rvalue::Use(Operand::Move(from)) = rvalue else {
        return None;
    };
    from.projection.is_empty().then_some(from.local)
}

/// Whether the value `rvalue` gives may lead to one held elsewhere.
fn copies_a_way_on(classifier: &Classifier, rvalue: &Rvalue) -> bool {
    let copies = |operand: &Operand| match operand {
        Operand::Copy(place) => !classifier.leads_nowhere(place),
        Operand::Move(place) => !place.projection.is_empty() && !classifier.leads_nowhere(place),
        Operand::Constant(_) | Operand::Function(_) => false,
    };
    match rvalue {
        Rvalue::Use(operand) => copies(operand),
        Rvalue::Cast(operand, _) | Rvalue::UnaryOp(_, operand) => copies(operand),
        Rvalue::Aggregate(_, operands) => operands.iter().any(copies),
        Rvalue::Ref(_) => true,
        Rvalue::BinaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => false,
    }
}

impl Classifier<'_> {
    /// The places the runtime call `terminator` makes writes in place, each
    /// holding something a write may release; `None` for one that may run a
    /// closure or code matching elements, and for any other terminator.
    pub(super) fn written_in_place<'t>(
        &self,
        terminator: &'t Terminator,
    ) -> Option<Vec<&'t Place>> {
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            return None;
        };
        let effect = func.called_runtime_effect()?;
        let runs_code = !effect.closure_positions().is_empty()
            || effect.matches.is_some()
            || effect.orders.is_some();
        if runs_code {
            return None;
        }
        let written = (args.iter().enumerate())
            .filter(|(position, _)| effect.writes_in_place(*position))
            .filter_map(|(_, arg)| arg.place())
            .filter(|place| !self.holds_no_counted_contents(place));
        Some(written.collect())
    }

    /// Whether what `place` holds leads to no other value: a word, a value
    /// held as its bytes with no reference in it, or a string.
    fn leads_nowhere(&self, place: &Place) -> bool {
        (self.types.declared(place)).is_some_and(|ty| {
            matches!(ty.kind, TypeKind::String) || self.body.holds_no_reference(&ty.kind)
        })
    }

    /// Whether `local` is an `out` parameter of the body.
    fn is_out_parameter(&self, local: Local) -> bool {
        (local.0.checked_sub(1))
            .and_then(|index| self.body.signature.out_params.get(index))
            .is_some_and(|is_out| *is_out)
    }

    /// Whether the value `local` holds has each of its fields in a slot of its
    /// own.
    fn holds_fields_of(&self, local: Local) -> bool {
        (self.types.declared(&Place::new(local)))
            .is_some_and(|ty| holds_fields_apart(&ty.kind, self.types.definitions))
    }
}
