// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which slots a call to a method may overwrite, worked out for the verifiers
//! on their own, over the program with every release written out.
//!
//! A method that replaces a field of its receiver releases what the field
//! held, so an argument held there dies under it, while one held in a slot
//! beside it stands. A pass that lends the second with no count stamps the
//! call with what it found; this rule never reads the stamp. It lists what
//! each body **overwrites** that something outside it holds:
//!
//! - the slot of a store that is neither harmless ([`BodyHarm`]) nor a word,
//!   of a release, of a value moved away and of a runtime write in place, when
//!   the place starts at the receiver: the field it starts with;
//! - nothing, when it starts at a local holding a value the body built
//!   ([`built_here`]), or is a release of any other local;
//! - anything, for every other such place, for a call through a vtable or a
//!   closure value, a kernel launch, a runtime call running code of the
//!   program, and an address or a closure taken of the receiver;
//! - for a call to a function of the program that is not harmless, what its
//!   callee overwrites of the value it is called on, read where the call is
//!   handed that value; and for a callee that may overwrite anything, every
//!   value the call is handed.
//!
//! A list grows until no call adds to it.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::borrow_reach::{parts_at_own_field, steps_only_through_resources};
use super::callee_effects::{BodyHarm, HarmlessCallees};
use super::owner_paths::{names_nothing, OwnerPaths};
use crate::ast::types::TypeKind;
use crate::mir::place_type::PlaceTypes;
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::type_facts::DropHookReach;
use crate::mir::{
    lent_entry, AggregateKind, BasicBlock, Body, Local, Operand, Place, PlaceElem, Rvalue,
    StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
use crate::type_checker::context::TypeDefinition;

/// What the verifiers' own rules found of the calls one body makes, each by
/// the block it ends.
#[derive(Debug, Clone, Default)]
pub struct CreditedCalls {
    /// The calls to functions of the program that are harmless
    /// ([`super::HarmlessCallees`]).
    pub harmless: HashSet<BasicBlock>,
    /// The slots each other call overwrites that something outside its callee
    /// holds, where no more than those may be.
    pub overwritten: HashMap<BasicBlock, Vec<Place>>,
}

/// What one body, or a call it makes, overwrites that something outside the
/// body holds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Overwritten {
    /// These fields of its receiver, and nothing else.
    Fields(BTreeSet<usize>),
    Anything,
}

impl Overwritten {
    fn nothing() -> Self {
        Overwritten::Fields(BTreeSet::new())
    }

    /// Takes `other` in, and says whether that added anything.
    fn take_in(&mut self, other: &Overwritten) -> bool {
        match (&mut *self, other) {
            (Overwritten::Anything, _) => false,
            (Overwritten::Fields(_), Overwritten::Anything) => {
                *self = Overwritten::Anything;
                true
            }
            (Overwritten::Fields(fields), Overwritten::Fields(more)) => {
                let before = fields.len();
                fields.extend(more);
                fields.len() > before
            }
        }
    }
}

/// Where a call finds a value it is handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// Built by the calling body, or leading nowhere.
    Own,
    /// The calling body's whole receiver.
    Receiver,
    /// Under this field of it.
    Field(usize),
    Elsewhere,
}

impl Origin {
    /// What overwriting a value found here overwrites, when it is not known
    /// which part of the value is.
    fn overwritten(self) -> Overwritten {
        match self {
            Origin::Own => Overwritten::nothing(),
            Origin::Field(field) => Overwritten::Fields(BTreeSet::from([field])),
            Origin::Receiver | Origin::Elsewhere => Overwritten::Anything,
        }
    }
}

/// A call that is not harmless to a function of the program.
struct Call {
    callee: String,
    /// What the callee is called on, its first argument.
    on: Origin,
    handed: Vec<Origin>,
}

/// What each function of a program overwrites, by its link name.
pub(super) struct ReceiverOverwrites {
    overwritten: HashMap<String, Overwritten>,
}

impl ReceiverOverwrites {
    /// Reads `program`, whose harmless functions are `harmless`; `link_name`
    /// names a body the way a call to it names its callee.
    pub(super) fn of<N>(
        program: &[(N, Body)],
        link_name: impl Fn(&N) -> String,
        harmless: &HarmlessCallees,
        hooks: &DropHookReach,
    ) -> Self {
        let mut overwritten: HashMap<String, Overwritten> = HashMap::new();
        let mut calls: Vec<(String, Call)> = Vec::new();
        for (name, body) in program {
            let name = link_name(name);
            let harmless_calls = harmless.calls_in(body);
            let (own, made) = Reader::of(body, hooks, &harmless_calls).read(&harmless_calls);
            (overwritten.entry(name.clone()))
                .or_insert_with(Overwritten::nothing)
                .take_in(&own);
            calls.extend(made.into_iter().map(|call| (name.clone(), call)));
        }
        let mut grew = true;
        while grew {
            grew = false;
            for (caller, call) in &calls {
                let by_call = overwritten_by(call, &overwritten);
                if let Some(of_caller) = overwritten.get_mut(caller) {
                    grew |= of_caller.take_in(&by_call);
                }
            }
        }
        ReceiverOverwrites { overwritten }
    }

    /// What the rules found of the calls of `body`, whose harmless functions
    /// are `harmless`.
    pub(super) fn credited_calls(&self, body: &Body, harmless: &HarmlessCallees) -> CreditedCalls {
        let overwritten = (body.basic_blocks.iter().enumerate())
            .filter_map(|(index, data)| {
                let slots = self.slots_overwritten(body, data.terminator.as_ref()?)?;
                Some((BasicBlock(index), slots))
            })
            .collect();
        CreditedCalls {
            harmless: harmless.calls_in(body),
            overwritten,
        }
    }

    /// The slots the call `terminator` of `body` makes overwrites: fields of
    /// what a method is called on, or what a runtime entry point writes in
    /// place. `None` when it may overwrite more, and for any other terminator.
    fn slots_overwritten(&self, body: &Body, terminator: &Terminator) -> Option<Vec<Place>> {
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            return None;
        };
        let symbol = func.called_symbol()?;
        if let Some(effect) = symbol.runtime_effect() {
            let written = written_in_place(body, effect, args)?;
            return Some(written.into_iter().cloned().collect());
        }
        let Overwritten::Fields(fields) = self.overwritten.get(&symbol.link_name())? else {
            return None;
        };
        let called_on = args.first().and_then(Operand::place);
        (fields.iter())
            .map(|&field| Some(called_on?.field(field)))
            .collect()
    }

    /// Whether the slot `place`, the argument at `position` of the call
    /// `terminator` ending block `at` of `body`, holds the same value until
    /// the call returns: only resources lead to it
    /// ([`steps_only_through_resources`]), and it lies beside every field the
    /// callee overwrites, or under a root no operation ties to the value the
    /// callee is called on.
    pub(super) fn leaves(
        &self,
        body: &Body,
        (at, terminator): (BasicBlock, &Terminator),
        (position, place): (usize, &Place),
    ) -> bool {
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            return false;
        };
        let fields =
            (func.called_symbol()).and_then(|symbol| self.overwritten.get(&symbol.link_name()));
        let Some(Overwritten::Fields(fields)) = fields else {
            return false;
        };
        if place.projection.is_empty() || !steps_only_through_resources(body, place) {
            return false;
        }
        if fields.is_empty() || position == 0 {
            return true;
        }
        let Some(receiver) = args.first().and_then(Operand::place) else {
            return false;
        };
        if receiver.local == place.local {
            return (fields.iter())
                .all(|&field| parts_at_own_field(body, &receiver.field(field), place));
        }
        !OwnerPaths::of(body)
            .locals_naming(&[place.local], at)
            .contains(&receiver.local)
    }
}

/// What `call` overwrites of what its caller's receiver holds, with
/// `overwritten` known of every function so far.
fn overwritten_by(call: &Call, overwritten: &HashMap<String, Overwritten>) -> Overwritten {
    match overwritten.get(&call.callee) {
        None => Overwritten::Anything,
        Some(Overwritten::Anything) => {
            let mut all = Overwritten::nothing();
            for origin in &call.handed {
                all.take_in(&origin.overwritten());
            }
            all
        }
        Some(Overwritten::Fields(fields)) if fields.is_empty() => Overwritten::nothing(),
        Some(of_callee @ Overwritten::Fields(_)) => match call.on {
            Origin::Receiver => of_callee.clone(),
            on @ (Origin::Own | Origin::Field(_) | Origin::Elsewhere) => on.overwritten(),
        },
    }
}

/// Reads what one body overwrites.
struct Reader<'b> {
    body: &'b Body,
    harm: BodyHarm<'b>,
    places: PlaceTypes<'b>,
    built_here: HashSet<Local>,
}

impl<'b> Reader<'b> {
    fn of(body: &'b Body, hooks: &'b DropHookReach<'b>, harmless: &'b HashSet<BasicBlock>) -> Self {
        Reader {
            body,
            harm: BodyHarm::of(body, hooks, Some(harmless)),
            places: PlaceTypes::of(body),
            built_here: built_here(body),
        }
    }

    fn read(&self, harmless: &HashSet<BasicBlock>) -> (Overwritten, Vec<Call>) {
        let mut own = Overwritten::nothing();
        let mut calls = Vec::new();
        if self.body.is_gpu() {
            return (Overwritten::Anything, calls);
        }
        for (index, data) in self.body.basic_blocks.iter().enumerate() {
            for statement in &data.statements {
                own.take_in(&self.by_statement(&statement.kind));
            }
            let Some(terminator) = &data.terminator else {
                continue;
            };
            own.take_in(&self.by_hand_over(terminator));
            let at = BasicBlock(index);
            if !harmless.contains(&at) && !self.harm.is_harmless_terminator(at, terminator) {
                match self.call(terminator) {
                    Made::Overwrites(more) => {
                        own.take_in(&more);
                    }
                    Made::Calls(call) => calls.push(call),
                }
            }
        }
        (own, calls)
    }

    /// Where a value is found by the place it is read at.
    fn origin(&self, place: &Place) -> Origin {
        if self.body.signature.receiver != Some(place.local) {
            return if self.built_here.contains(&place.local) {
                Origin::Own
            } else {
                Origin::Elsewhere
            };
        }
        match place.projection.as_slice() {
            [] => Origin::Receiver,
            [PlaceElem::Field(field), ..] if self.keeps_receiver_fields_apart() => {
                Origin::Field(*field)
            }
            [PlaceElem::Field(_)
            | PlaceElem::Index(..)
            | PlaceElem::VariantField { .. }
            | PlaceElem::Deref, ..] => Origin::Elsewhere,
        }
    }

    /// Whether the receiver is an instance of a class or a struct, whose
    /// fields share no slot.
    fn keeps_receiver_fields_apart(&self) -> bool {
        let declared = (self.body.signature.receiver)
            .and_then(|receiver| self.places.declared(&Place::new(receiver)));
        let Some(TypeKind::Custom(name, _)) = declared.map(|ty| ty.kind) else {
            return false;
        };
        matches!(
            self.places.definitions.get(&name),
            Some(TypeDefinition::Class(_) | TypeDefinition::Struct(_))
        )
    }

    fn by_statement(&self, kind: &StatementKind) -> Overwritten {
        let mut all = Overwritten::nothing();
        match kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                all.take_in(&self.by_rvalue(rvalue));
                if !self.harm.is_harmless_in_range(kind) {
                    all.take_in(&self.origin(dest).overwritten());
                }
            }
            // A release of a local other than the receiver drops a reference
            // of the body's own, and its drop hook reaches only what the
            // value released holds.
            StatementKind::DecRef(place) | StatementKind::Dealloc(place)
                if self.body.signature.receiver == Some(place.local) =>
            {
                all.take_in(&self.origin(place).overwritten());
            }
            StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::IncRef(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => {}
        }
        all
    }

    /// What giving a value built by `rvalue` takes out of the receiver, or may
    /// later overwrite through the address or the closure it makes of it.
    fn by_rvalue(&self, rvalue: &Rvalue) -> Overwritten {
        match rvalue {
            Rvalue::Ref(place) => self.by_lasting_name(place),
            Rvalue::Use(operand) => self.by_moves(std::slice::from_ref(operand)),
            Rvalue::UnaryOp(_, operand) | Rvalue::Cast(operand, _) => {
                self.by_moves(std::slice::from_ref(operand))
            }
            Rvalue::Aggregate(kind, operands) => {
                let mut all = self.by_moves(operands);
                if let AggregateKind::Closure(..) = kind {
                    for place in operands.iter().filter_map(Operand::place) {
                        all.take_in(&self.by_lasting_name(place));
                    }
                }
                all
            }
            Rvalue::MathIntrinsic(_, operands) => self.by_moves(operands),
            Rvalue::BinaryOp(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => Overwritten::nothing(),
        }
    }

    fn by_lasting_name(&self, place: &Place) -> Overwritten {
        if self.body.signature.receiver == Some(place.local) {
            Overwritten::Anything
        } else {
            Overwritten::nothing()
        }
    }

    /// The slots of the receiver `operands` move a value out of.
    fn by_moves(&self, operands: &[Operand]) -> Overwritten {
        let mut all = Overwritten::nothing();
        for operand in operands {
            if let Operand::Move(place) = operand {
                if self.body.signature.receiver == Some(place.local) {
                    all.take_in(&self.origin(place).overwritten());
                }
            }
        }
        all
    }

    /// What `terminator` overwrites by storing its result and its `out`
    /// arguments, and by moving values into the call.
    fn by_hand_over(&self, terminator: &Terminator) -> Overwritten {
        let mut all = match &terminator.kind {
            TerminatorKind::Call { args, .. } | TerminatorKind::VirtualCall { args, .. } => {
                self.by_moves(args)
            }
            TerminatorKind::GpuLaunch { .. } => Overwritten::Anything,
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => Overwritten::nothing(),
        };
        for place in terminator.written_places() {
            let is_whole_local = place.projection.is_empty() && place.local.0 > self.body.arg_count;
            if !is_whole_local && place.local.0 != 0 && !self.holds_a_word(place) {
                all.take_in(&self.origin(place).overwritten());
            }
        }
        all
    }

    /// What the call `terminator` makes does, one that is not harmless.
    fn call(&self, terminator: &Terminator) -> Made {
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            return Made::Overwrites(Overwritten::Anything);
        };
        let Some(symbol) = func.called_symbol() else {
            return Made::Overwrites(Overwritten::Anything);
        };
        if let Some(effect) = symbol.runtime_effect() {
            return Made::Overwrites(self.by_runtime_call(effect, args));
        }
        let origin_of = |arg: &Operand| match arg.place() {
            Some(place) if !self.leads_nowhere(place) => self.origin(place),
            Some(_) | None => Origin::Own,
        };
        Made::Calls(Call {
            callee: symbol.link_name(),
            on: args.first().map_or(Origin::Own, origin_of),
            handed: args.iter().map(origin_of).collect(),
        })
    }

    /// What a runtime entry point doing `effect` writes in place of `args`;
    /// anything when it runs code of the program.
    fn by_runtime_call(&self, effect: &RuntimeEffect, args: &[Operand]) -> Overwritten {
        let Some(written) = written_in_place(self.body, effect, args) else {
            return Overwritten::Anything;
        };
        let mut all = Overwritten::nothing();
        for place in written {
            all.take_in(&self.origin(place).overwritten());
        }
        all
    }

    /// Whether what `place` holds is a word or bytes with no count.
    fn holds_a_word(&self, place: &Place) -> bool {
        (self.places.declared(place)).is_some_and(|ty| self.body.holds_no_reference(&ty.kind))
    }

    /// Whether nothing is reached through what `place` holds.
    fn leads_nowhere(&self, place: &Place) -> bool {
        leads_nowhere(self.body, place)
    }
}

/// The places among `args` a runtime entry point doing `effect`, called in
/// `body`, writes in place, each leading to something a write may release;
/// `None` when it runs code of the program.
fn written_in_place<'o>(
    body: &Body,
    effect: &RuntimeEffect,
    args: &'o [Operand],
) -> Option<Vec<&'o Place>> {
    let runs_code = !effect.closure_positions().is_empty()
        || effect.matches.is_some()
        || effect.orders.is_some();
    if runs_code {
        return None;
    }
    let written = (args.iter().enumerate())
        .filter(|(position, _)| effect.writes_in_place(*position))
        .filter_map(|(_, arg)| arg.place())
        .filter(|place| !leads_nowhere(body, place));
    Some(written.collect())
}

/// What a terminator that is not harmless does.
enum Made {
    Overwrites(Overwritten),
    Calls(Call),
}

/// The locals of `body`, its result among them but no parameter and no
/// capture, holding only values it
/// built or was handed back: each definition gives a constant, a computed
/// value, one built of such locals or of parts leading nowhere, or the result
/// of a call that lends nothing out of what it is handed.
fn built_here(body: &Body) -> HashSet<Local> {
    let own = (body.arg_count + 1..body.local_decls.len()).map(Local);
    let mut built: HashSet<Local> = (std::iter::once(Local(0)).chain(own))
        .filter(|local| !body.captures.env_capture_locals.contains(local))
        .collect();
    for terminator in (body.basic_blocks.iter()).filter_map(|data| data.terminator.as_ref()) {
        if let Some((entry, _)) = lent_entry(&terminator.kind) {
            built.remove(&entry);
        }
        for place in out_places(terminator) {
            built.remove(&place.local);
        }
    }
    let gives_its_own = |rvalue: &Rvalue, built: &HashSet<Local>| {
        let is_own = |operand: &Operand| match operand {
            Operand::Move(place) => {
                (place.projection.is_empty() && built.contains(&place.local))
                    || leads_nowhere(body, place)
            }
            Operand::Copy(place) => leads_nowhere(body, place),
            Operand::Constant(_) | Operand::Function(_) => true,
        };
        match rvalue {
            Rvalue::Use(operand) => is_own(operand),
            Rvalue::UnaryOp(_, operand) | Rvalue::Cast(operand, _) => is_own(operand),
            Rvalue::Aggregate(_, operands) => operands.iter().all(is_own),
            Rvalue::Ref(_) => false,
            Rvalue::BinaryOp(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => true,
        }
    };
    loop {
        let before = built.len();
        for statement in body.basic_blocks.iter().flat_map(|data| &data.statements) {
            if let StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) =
                &statement.kind
            {
                if !gives_its_own(rvalue, &built) {
                    built.remove(&dest.local);
                }
            }
        }
        if built.len() == before {
            return built;
        }
    }
}

/// Whether nothing is reached through what `place` of `body` holds.
fn leads_nowhere(body: &Body, place: &Place) -> bool {
    names_nothing(body, place)
        || (PlaceTypes::of(body).declared(place))
            .is_some_and(|ty| body.holds_no_reference(&ty.kind))
}

/// The places a call assigns through its `out` arguments.
fn out_places(terminator: &Terminator) -> Vec<&Place> {
    match &terminator.kind {
        TerminatorKind::Call {
            args, arg_modes, ..
        }
        | TerminatorKind::VirtualCall {
            args, arg_modes, ..
        } => (args.iter().enumerate())
            .filter(|(position, _)| arg_mode(arg_modes, *position) == ArgMode::Out)
            .filter_map(|(_, arg)| arg.place())
            .collect(),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => Vec::new(),
    }
}
