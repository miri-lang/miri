// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a loop writing elements through its binding walks a place
//! nothing in the loop resizes or replaces.
//!
//! `for e in es` binds `e` to the place `es[i]`, `i` the index the loop
//! counts by, read against the length `es` had when the loop began. A write
//! through the binding lands in `es[i]`; were `es` to grow, shrink or be
//! replaced inside the loop, `i` would name a different element, or none,
//! on the next pass. The type checker refuses such a change; this check
//! re-derives the rule from the body alone.
//!
//! The index is the local lowering marks as the one such a loop counts by
//! ([`crate::mir::LocalDecl::is_walking_index`]). Its loop is the innermost
//! natural loop holding a step of it — a statement adding to the index —
//! and the place it walks is every place the loop indexes by it, cut before
//! that index: `g[i]` walks `g`, `g[i][j]` walks `g[i]` for `j`. Inside that
//! loop no statement may replace the walked place or a place it lies in,
//! and no call may write one of them in place, take one `out`, move it away
//! or write it as the receiver it is handed first. A write strictly below an
//! element of the walked place leaves the place as it is. Two ways of
//! replacing a place leave it as it was, and are no change: a copy of it
//! written straight back — the copy a write makes of a shared value first —
//! and a move of it into a temporary and back. An optional laid out as its
//! payload's own pointer has no payload slot apart from itself, so the copy
//! of its payload is written back as the optional, `Some` of the copy: that
//! too leaves the place as it was.
//!
//! A place walked through a map's entry, `m[k][i]`, is indexed through the
//! value a lookup of `m` under `k` hands back, and that lookup runs again
//! wherever the entry is read: it names the entry anew and changes nothing.
//! The walked place then lies in the map, so a call writing the map in place
//! inside the loop is a change, but for two that leave the entry looked up
//! under `k` where it was: the store under `k` of a copy of it — the copy a
//! write makes of a shared entry first — and the call putting it back after a
//! write into the bytes the lookup lent.

use super::{local_display_name, VerificationViolation};
use crate::mir::analysis::dominators::DominatorTree;
use crate::mir::analysis::loops::{natural_loops, NaturalLoop};
use crate::mir::place::PlaceContext;
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::type_facts::unsharing::rebuilt_place;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, BinOp, Body, Local, Operand, Place, PlaceElem, Rvalue,
    StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
use std::collections::{BTreeMap, HashMap};

/// Every statement and call in a loop counting by a walking index that
/// resizes or replaces the place the loop walks.
pub fn verify_walked_places(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() {
        return Vec::new();
    }
    let stepping = stepping_blocks(body);
    if stepping.is_empty() {
        return Vec::new();
    }
    let dominators = DominatorTree::compute(body);
    let loops = natural_loops(body, &dominators);
    let mut violations = Vec::new();
    for (index, blocks) in stepping {
        for walked in innermost_loops(&loops, &blocks) {
            violations.extend(WalkedLoop::of(body, walked, index).violations());
        }
    }
    violations
}

/// Each walking index a statement of `body` steps, in the order of the
/// locals, with every block stepping it, found in one pass over the body.
fn stepping_blocks(body: &Body) -> Vec<(Local, Vec<usize>)> {
    let mut stepping: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        for statement in &data.statements {
            let Some(index) = stepped_index(body, &statement.kind) else {
                continue;
            };
            let blocks = stepping.entry(index.0).or_default();
            if blocks.last() != Some(&block) {
                blocks.push(block);
            }
        }
    }
    (stepping.into_iter())
        .map(|(index, blocks)| (Local(index), blocks))
        .collect()
}

/// The walking index `statement` adds to the value it held, if it steps one.
fn stepped_index(body: &Body, statement: &StatementKind) -> Option<Local> {
    match statement {
        StatementKind::Assign(dest, Rvalue::BinaryOp(BinOp::Add, left, _))
        | StatementKind::Reassign(dest, Rvalue::BinaryOp(BinOp::Add, left, _)) => {
            let reads_itself = left
                .place()
                .is_some_and(|read| read.local == dest.local && read.projection.is_empty());
            let is_walking =
                (body.local_decls.get(dest.local.0)).is_some_and(|decl| decl.is_walking_index);
            (dest.projection.is_empty() && reads_itself && is_walking).then_some(dest.local)
        }
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => None,
    }
}

/// The innermost loop of `loops` holding each of `blocks`, each once.
fn innermost_loops<'l>(loops: &'l [NaturalLoop], blocks: &[usize]) -> Vec<&'l NaturalLoop> {
    let mut stepping: Vec<&NaturalLoop> = Vec::new();
    let innermost = blocks.iter().filter_map(|block| {
        (loops.iter())
            .filter(|found| found.blocks.contains(block))
            .min_by_key(|found| found.blocks.len())
    });
    for found in innermost {
        if !stepping.iter().any(|known| known.header == found.header) {
            stepping.push(found);
        }
    }
    stepping
}

/// One loop counting by a walking index, with the places it walks.
struct WalkedLoop<'b> {
    body: &'b Body,
    blocks: Vec<usize>,
    index: Local,
    /// Every place the loop indexes by `index`, cut before that index.
    walked: Vec<Place>,
    /// Each temporary the loop gives a copy of a place, or the place itself
    /// moved out: writing it back into that place is no change.
    held_copies: HashMap<Local, Place>,
    /// Each temporary the loop looks a map's entry up into, with the entry.
    lookups: HashMap<Local, EntryLookup>,
    /// Every map a walked place lies in, through the entries it is looked
    /// up in.
    maps: Vec<Place>,
}

/// A map's entry a lookup names: the map and the place holding the key.
#[derive(Clone, PartialEq)]
struct EntryLookup {
    map: Place,
    key: Place,
}

impl<'b> WalkedLoop<'b> {
    fn of(body: &'b Body, found: &NaturalLoop, index: Local) -> Self {
        let blocks: Vec<usize> = found.blocks.iter().copied().collect();
        let mut walked = WalkedPlaces {
            index,
            places: Vec::new(),
        };
        for &block in &blocks {
            if let Some(data) = body.basic_blocks.get(block) {
                walked.visit_basic_block(BasicBlock(block), data);
            }
        }
        let held_copies = held_copies(body, &blocks);
        let lookups = entry_lookups(body, &blocks);
        let maps = maps_walked_through(&walked.places, &lookups);
        WalkedLoop {
            body,
            blocks,
            index,
            walked: walked.places,
            held_copies,
            lookups,
            maps,
        }
    }

    fn violations(&self) -> Vec<VerificationViolation> {
        if self.walked.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for &block in &self.blocks {
            let Some(data) = self.body.basic_blocks.get(block) else {
                continue;
            };
            for statement in &data.statements {
                if let Some(place) = self.replaced_by(&statement.kind) {
                    found.push(self.violation(block, "replaces", place));
                }
            }
            let changed = data.terminator.iter().flat_map(|t| self.changed_by(t));
            found.extend(changed.map(|(what, place)| self.violation(block, what, place)));
        }
        found
    }

    /// The walked place, or a place it lies in, `statement` replaces with
    /// anything but a copy of what it held.
    fn replaced_by<'s>(&self, statement: &'s StatementKind) -> Option<&'s Place> {
        let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
            statement
        else {
            return None;
        };
        (self.holds_walked(dest) && !self.is_written_back(dest, rvalue)).then_some(dest)
    }

    /// Whether `rvalue`, stored into `dest`, is a copy of what `dest` held
    /// written straight back: the temporary holding a copy of `dest` moved
    /// in, or `Some` of the temporary holding a copy of the optional's
    /// payload — the one spelling of a store into the payload of an optional
    /// laid out as the payload's own pointer.
    fn is_written_back(&self, dest: &Place, rvalue: &Rvalue) -> bool {
        let held_copy = |operand: &Operand| match operand {
            Operand::Move(source) if source.projection.is_empty() => {
                self.held_copies.get(&source.local)
            }
            Operand::Move(_) | Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => {
                None
            }
        };
        match rvalue {
            Rvalue::Use(operand) => held_copy(operand) == Some(dest),
            Rvalue::Aggregate(AggregateKind::Option(_), payload) => {
                let [operand] = payload.as_slice() else {
                    return false;
                };
                held_copy(operand).is_some_and(|copied| {
                    copied.local == dest.local
                        && (copied.projection.split_last())
                            == Some((&PlaceElem::Field(0), dest.projection.as_slice()))
                })
            }
            Rvalue::Aggregate(..)
            | Rvalue::Ref(..)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Cast(..)
            | Rvalue::Len(..)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(..)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(..) => false,
        }
    }

    /// Each walked place, or a place one lies in, `terminator` changes, with
    /// how.
    fn changed_by<'t>(
        &'t self,
        terminator: &'t Terminator,
    ) -> impl Iterator<Item = (&'static str, &'t Place)> + 't {
        let (destination, handed) = match &terminator.kind {
            TerminatorKind::Call {
                func,
                args,
                arg_modes,
                flags,
                destination,
                ..
            } => {
                let callee = Callee {
                    runtime: func.called_runtime_effect(),
                    writes_receiver: flags.unique_receiver,
                };
                (Some(destination), Some((args, arg_modes, callee)))
            }
            TerminatorKind::VirtualCall {
                args,
                arg_modes,
                destination,
                ..
            } => {
                let callee = Callee {
                    runtime: None,
                    writes_receiver: false,
                };
                (Some(destination), Some((args, arg_modes, callee)))
            }
            TerminatorKind::GpuLaunch { destination, .. } => (Some(destination), None),
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => (None, None),
        };
        let is_lookup = self.looks_up_again(terminator);
        let stored = (destination
            .filter(|destination| !is_lookup && self.holds_walked(destination)))
        .map(|destination| ("stores a result into", destination));
        let handed = (handed.into_iter())
            .flat_map(move |(args, modes, callee)| self.handed_changes(args, modes, callee));
        stored.into_iter().chain(handed)
    }

    /// Each walked place, or a place one lies in, handed to `callee` among
    /// `args` in a way that changes it, with how.
    fn handed_changes<'t>(
        &'t self,
        args: &'t [Operand],
        modes: &'t [ArgMode],
        callee: Callee<'t>,
    ) -> impl Iterator<Item = (&'static str, &'t Place)> + 't {
        (args.iter().enumerate()).filter_map(move |(position, arg)| {
            let place = arg.place().filter(|place| self.holds_walked(place))?;
            let how = match callee.runtime {
                Some(effect)
                    if self.stores_entry_copy_back(effect, args)
                        || self.puts_lent_entry_back(effect, args) =>
                {
                    None
                }
                Some(effect) => runtime_change(effect, position),
                None => {
                    let writes_receiver = position == 0 && callee.writes_receiver;
                    call_change(arg, arg_mode(modes, position), writes_receiver)
                }
            };
            how.map(|how| (how, place))
        })
    }

    /// Whether `place` is a walked place, one a walked place lies in, or a
    /// map one is looked up in.
    fn holds_walked(&self, place: &Place) -> bool {
        (self.walked.iter().chain(&self.maps)).any(|walked| {
            walked.local == place.local && walked.projection.starts_with(&place.projection)
        })
    }

    /// Whether `terminator` looks a map's entry up again into a temporary
    /// the loop looks that same entry up into: a read naming it anew.
    fn looks_up_again(&self, terminator: &Terminator) -> bool {
        let Some((destination, lookup)) = entry_lookup(terminator) else {
            return false;
        };
        self.lookups.get(&destination) == Some(&lookup)
    }

    /// Whether a call to the entry point `effect` with `args` stores, under
    /// the key of an entry the loop looks up, a copy of that entry as the
    /// lookup handed it: the entry made its own, which leaves it as it was.
    fn stores_entry_copy_back(&self, effect: &RuntimeEffect, args: &[Operand]) -> bool {
        let Some((key_at, value_at)) = effect.stored_entry() else {
            return false;
        };
        let place_at = |position: usize| args.get(position).and_then(Operand::place);
        let (Some(map), Some(key), Some(value)) =
            (place_at(0), place_at(key_at), place_at(value_at))
        else {
            return false;
        };
        let copied = (self.held_copies.get(&value.local)).filter(|_| value.projection.is_empty());
        let entry = copied
            .filter(|copied| copied.projection.is_empty())
            .and_then(|copied| self.lookups.get(&copied.local));
        entry.is_some_and(|entry| entry.map == *map && entry.key == *key)
    }

    /// Whether a call to the entry point `effect` with `args` puts back,
    /// under the key of an entry the loop looks up, the value that lookup
    /// lent: the entry's own bytes, whose every write is judged where it is
    /// made.
    fn puts_lent_entry_back(&self, effect: &RuntimeEffect, args: &[Operand]) -> bool {
        let Some(value_at) = effect.put_back_position() else {
            return false;
        };
        let place_at = |position: usize| args.get(position).and_then(Operand::place);
        let (Some(map), Some(key), Some(value)) = (place_at(0), place_at(1), place_at(value_at))
        else {
            return false;
        };
        let entry = (self.lookups.get(&value.local)).filter(|_| value.projection.is_empty());
        entry.is_some_and(|entry| entry.map == *map && entry.key == *key)
    }

    fn violation(&self, block: usize, what: &str, place: &Place) -> VerificationViolation {
        VerificationViolation {
            local: place.local,
            local_name: local_display_name(self.body, place.local),
            message: format!(
                "bb{block} {what} {place} inside the loop counting by {}, which writes \
                 elements of the place it walks: a loop writing through its binding must \
                 neither resize nor replace the place it walks",
                self.index
            ),
        }
    }
}

/// What a call runs: a runtime entry point, by what it declares, or a
/// function of the program, by whether it writes the receiver it is handed
/// first in place.
#[derive(Clone, Copy)]
struct Callee<'e> {
    runtime: Option<&'e RuntimeEffect>,
    writes_receiver: bool,
}

/// How a runtime entry point changes what it is handed at `position`, if it
/// does: written in place, a push or a removal included, or overwritten.
fn runtime_change(effect: &RuntimeEffect, position: usize) -> Option<&'static str> {
    if effect.writes_in_place(position) {
        Some("writes in place")
    } else if effect.overwrites(position) {
        Some("overwrites")
    } else {
        None
    }
}

/// How a call of the program changes the place it is handed as `arg`, if it
/// does: takes it `out`, moves it away, or writes it as the receiver.
fn call_change(arg: &Operand, mode: ArgMode, writes_receiver: bool) -> Option<&'static str> {
    let is_moved = matches!(arg, Operand::Move(_));
    match mode {
        ArgMode::Out => Some("hands `out`"),
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated if is_moved => Some("moves away"),
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated if writes_receiver => {
            Some("writes the receiver")
        }
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated => None,
    }
}

/// Each temporary a block of `blocks` gives a copy of a place — the result
/// of a runtime entry point copying what it is handed, a struct or tuple
/// built from every field of one, or the place itself moved out — keyed by
/// the temporary, with the place it copies.
fn held_copies(body: &Body, blocks: &[usize]) -> HashMap<Local, Place> {
    let mut held = HashMap::new();
    for data in blocks
        .iter()
        .filter_map(|block| body.basic_blocks.get(*block))
    {
        for statement in &data.statements {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                continue;
            };
            let source = match rvalue {
                Rvalue::Use(Operand::Move(source)) => Some(source.clone()),
                Rvalue::Aggregate(kind, fields) => rebuilt_place(body, kind, fields),
                Rvalue::Use(Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_))
                | Rvalue::Ref(..)
                | Rvalue::BinaryOp(..)
                | Rvalue::UnaryOp(..)
                | Rvalue::Cast(..)
                | Rvalue::Len(..)
                | Rvalue::SameClass(..)
                | Rvalue::GpuIntrinsic(..)
                | Rvalue::MathIntrinsic(..)
                | Rvalue::AtomicOp { .. }
                | Rvalue::ConstantTable(..) => None,
            };
            if let Some(source) = source.filter(|_| dest.projection.is_empty()) {
                held.insert(dest.local, source);
            }
        }
        let Some(TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        }) = data.terminator.as_ref().map(|terminator| &terminator.kind)
        else {
            continue;
        };
        let copies = (func.called_runtime_effect())
            .is_some_and(|effect| effect.returns_copy() || effect.is_copy_on_write());
        if let ([copied], true) = (args.as_slice(), copies && destination.projection.is_empty()) {
            if let Some(place) = copied.place() {
                held.insert(destination.local, place.clone());
            }
        }
    }
    held
}

/// The temporary `terminator` looks a map's entry up into, with the entry,
/// when it calls an entry point handing back a borrow of what the map
/// holds under a key: the map handed first, the key second.
fn entry_lookup(terminator: &Terminator) -> Option<(Local, EntryLookup)> {
    let TerminatorKind::Call {
        func,
        args,
        destination,
        ..
    } = &terminator.kind
    else {
        return None;
    };
    let is_lookup = func.called_runtime_effect()?.hands_back_a_borrow();
    let (map, key) = (args.first()?.place()?, args.get(1)?.place()?);
    let is_whole = destination.projection.is_empty();
    (is_lookup && is_whole).then(|| {
        let entry = EntryLookup {
            map: map.clone(),
            key: key.clone(),
        };
        (destination.local, entry)
    })
}

/// Each temporary a block of `blocks` looks a map's entry up into, with the
/// entry; a temporary looked up into twice keeps the first entry.
fn entry_lookups(body: &Body, blocks: &[usize]) -> HashMap<Local, EntryLookup> {
    let mut lookups = HashMap::new();
    let terminators = (blocks.iter())
        .filter_map(|block| body.basic_blocks.get(*block))
        .filter_map(|data| data.terminator.as_ref());
    for (destination, entry) in terminators.filter_map(entry_lookup) {
        lookups.entry(destination).or_insert(entry);
    }
    lookups
}

/// Every map a place of `walked` lies in through an entry `lookups` names,
/// a map itself looked up in another followed to that one too.
fn maps_walked_through(walked: &[Place], lookups: &HashMap<Local, EntryLookup>) -> Vec<Place> {
    let mut maps: Vec<Place> = Vec::new();
    let mut pending: Vec<Local> = walked.iter().map(|place| place.local).collect();
    while let Some(local) = pending.pop() {
        let Some(entry) = lookups.get(&local) else {
            continue;
        };
        if !maps.contains(&entry.map) {
            maps.push(entry.map.clone());
            pending.push(entry.map.local);
        }
    }
    maps
}

/// Every place a visited node indexes by `index`, cut before that index.
struct WalkedPlaces {
    index: Local,
    places: Vec<Place>,
}

impl Visitor for WalkedPlaces {
    fn visit_place(&mut self, place: &Place, _context: PlaceContext, _location: BasicBlock) {
        let cut = (place.projection.iter())
            .position(|step| matches!(step, PlaceElem::Index(local, _) if *local == self.index));
        let Some(cut) = cut else {
            return;
        };
        let above = &place.projection[..cut];
        let is_known = (self.places.iter())
            .any(|known| known.local == place.local && known.projection == above);
        if !is_known {
            self.places.push(Place {
                local: place.local,
                projection: above.to_vec(),
            });
        }
    }
}
