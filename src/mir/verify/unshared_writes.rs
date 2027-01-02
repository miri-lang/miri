// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that a runtime entry point writes a collection in place only where
//! every path to the write made it the program's own.
//!
//! A runtime write ([`RuntimeEffect::writes_in_place`]) of a value a write copies
//! first (`type_facts::unsharing::is_copied_on_write`) lands in whatever block
//! its argument names, so every other name holding that block would see it.
//! Each such argument must therefore be known, on every path into the call,
//! to hold a block nothing else holds. The proof is re-derived here from the
//! body alone, by a forward must-dataflow of its own, without the passes that
//! place or drop the checks.
//!
//! A place becomes known on the edge a sharing check takes when the answer is
//! no, as the result of a clone or a copy-on-write entry point, when a struct,
//! a tuple, a variant with a payload or an optional layer held in a box of its
//! own just built is stored into it (the copy path of a shared tuple rebuilds
//! it from its elements this way, that of a shared enum the variant it holds
//! from its payload fields, and that of a shared box the box around what it
//! holds), when a known value nothing else
//! names is moved into it, when it is moved out and straight back, and after
//! its receiver check returns. The payload of an optional is known when such a
//! value is moved into it, wrapped `Some(..)`. The value a map holds under a
//! key is known after that value is checked, or a known value is stored
//! there; a later lookup under a key holding the same value hands back a
//! known place. Two lookups
//! may name one entry, so a field or element forgotten below one lookup's
//! result is forgotten below every result looked up in the same map, and
//! the entry itself stays known.
//!
//! A place is forgotten, with every place reached through it, when it is
//! retained, copied, moved elsewhere, stored into, released, or its storage
//! starts or ends; when an index local or a key it depends on is given another
//! value; and when it is handed to a function of the program, a virtual call
//! or a kernel. A borrowed local handed to one forgets what its definitions
//! name — the element or field each copies, or the whole value — rather than
//! every value it borrows from: a callee handed an element may keep the
//! element, but nothing inside a block reaches the block itself while one
//! name alone holds it, so the collection stays known.
//!
//! A place the program does not hold privately — one rooted at a parameter
//! not declared `out`, a capture, a borrow, a gpu-resident binding or a local
//! whose address is taken, or reached through a class instance, which every
//! name of it writes — is forgotten at every point that may run program code:
//! such a call, a release that may run a drop hook, and a runtime call that
//! calls a closure or may release an element whose release runs a hook. A
//! place inside a value with no block of its own, a struct held as its bytes,
//! is held as privately as that value: its bytes are its holder's, and a copy
//! of them, which retains each collection among them, forgets every place
//! inside.
//!
//! A field or element a call takes `out` is written by the callee in place,
//! through its address, so every value a write copies on the way to it — the
//! root and each field and element above the place, and an enum held as a
//! counted block whose payload field the path reaches — must be known, on
//! every path into the call, to hold a block nothing else holds. Once the call
//! returns, the place and everything under it are forgotten like anything
//! handed to program code: the callee may have kept a second name of what it
//! wrote.
//!
//! An element stored in place (`_2[_3] = v`) lands in the block of the
//! collection it indexes, as a runtime write of that collection does, and
//! that collection sits in the block of whatever holds it, so every value a
//! write copies on the way to the element — the root and each field and
//! element above it — must be known, on every path into the store, to hold
//! a block nothing else holds. A runtime write needs the same of the values
//! above the place it writes. A constant table is the sharpest case: every
//! read of it shares it and it lies in read-only data, so a store into it
//! without its copy faults. A store through the payload of an optional layer
//! held in a box of its own (`_1.0 = v`) lands in that box, which a copy of
//! the optional shares, so it needs the same proof of the box and of every
//! value above it.
//!
//! An atomic writes the element it acts on in place, in the block of the
//! buffer it indexes, so it needs the same proof as an element stored in
//! place: every value a write copies on the way to the element known
//! unshared on every path into it. An atomic on a buffer reached through a
//! parameter its caller lent is exempt: the caller made the buffer the
//! callee's own before the call, and the callee writes it where it is.
//!
//! A runtime write keeps the place it writes known and forgets only what is
//! reached through it: the runtime keeps no reference to what it writes in
//! place ([`RuntimeEffect::writes_in_place`], pinned by the contract test
//! `a_runtime_write_keeps_nothing_it_is_handed`), so the count it found is the
//! count it leaves. A GPU body holds no count and is skipped.

use super::{local_display_name, VerificationViolation};
use crate::ast::types::Type;
use crate::mir::analysis::traversal::reverse_postorder;
use crate::mir::facts::OwnershipFacts;
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::residency::{READBACK_FN, UPLOAD_FN};
use crate::mir::type_facts::unsharing::{
    boxed_layer_unsharing, holds_members_by_name, is_copied_on_write, variant_unsharing,
};
use crate::mir::type_facts::DropHookReach;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, Body, Discriminant, Local, Operand, Place, PlaceElem, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind,
};
use crate::runtime_effects::RuntimeEffect;
use std::collections::{HashMap, HashSet};

/// Every runtime write in `body` of a value another name may hold;
/// `ownership` says which locals the body borrows.
pub fn verify_unshared_writes(
    body: &Body,
    ownership: &OwnershipFacts,
) -> Vec<VerificationViolation> {
    let places = PlaceTypes::of(body);
    let is_checked = |data: &crate::mir::BasicBlockData| {
        ends_in_runtime_call(data)
            || taken_places(data).next().is_some()
            || (data.statements.iter())
                .any(|s| stored_in_place(body, &places, s).is_some() || atomic_element(s).is_some())
    };
    if body.is_gpu() || !body.basic_blocks.iter().any(is_checked) {
        return Vec::new();
    }
    let model = Model::of(body, ownership);
    let entries = model.entry_states();
    (body.basic_blocks.iter().enumerate())
        .filter_map(|(block, data)| Some((block, data, entries.get(block)?.as_ref()?)))
        .flat_map(|(block, data, entry)| model.block_violations(block, data, entry.clone()))
        .collect()
}

fn ends_in_runtime_call(data: &crate::mir::BasicBlockData) -> bool {
    matches!(
        data.terminator.as_ref().map(|terminator| &terminator.kind),
        Some(TerminatorKind::Call { func, .. }) if func.called_runtime_name().is_some()
    )
}

/// The place `statement` stores into in place, in the block of a value
/// holding it: the place an assignment writes when the path to it indexes
/// a collection, or opens the payload of an optional layer held in a box of
/// its own (`places` types the path).
fn stored_in_place<'s>(
    body: &Body,
    places: &PlaceTypes<'_>,
    statement: &'s Statement,
) -> Option<&'s Place> {
    let (StatementKind::Assign(dest, _) | StatementKind::Reassign(dest, _)) = &statement.kind
    else {
        return None;
    };
    let opens_box = |length: usize| {
        let holder = Place {
            local: dest.local,
            projection: dest.projection[..length].to_vec(),
        };
        (places.declared(&holder)).is_some_and(|ty| boxed_layer_unsharing(body, &ty).is_some())
    };
    let is_in_place = (dest.projection.iter().enumerate()).any(|(length, step)| match step {
        PlaceElem::Index(..) => true,
        PlaceElem::Field(0) => opens_box(length),
        PlaceElem::Field(_) | PlaceElem::VariantField { .. } | PlaceElem::Deref => false,
    });
    is_in_place.then_some(dest)
}

/// The element the atomic `statement` runs, if it runs one.
fn atomic_element(statement: &Statement) -> Option<&Place> {
    let StatementKind::Assign(_, Rvalue::AtomicOp { element, .. }) = &statement.kind else {
        return None;
    };
    Some(element)
}

/// Each field or element the call ending `data` takes `out`: a place the
/// callee writes in place through its address.
fn taken_places(data: &crate::mir::BasicBlockData) -> impl Iterator<Item = &Place> {
    (data.terminator.iter())
        .flat_map(|terminator| terminator.taken_places())
        .map(|(_, place)| place)
}

/// One thing known at a point of the body.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Fact {
    /// The place holds a block nothing else holds.
    Unshared(Place),
    /// The value `map` holds under the value `key` holds is unshared.
    Entry { map: Place, key: Local },
    /// `copy` holds the value `source` holds.
    Same { copy: Local, source: Local },
    /// `result` holds what `map` held under `key` when it was looked up.
    Lookup {
        result: Local,
        map: Place,
        key: Local,
    },
    /// `temp` holds the known value just moved out of `owner`, and nothing
    /// has happened since.
    MovedOut { temp: Local, owner: Local },
}

type Facts = HashSet<Fact>;

/// The body and the facts about it the dataflow reads.
struct Model<'a> {
    body: &'a Body,
    ownership: &'a OwnershipFacts,
    places: PlaceTypes<'a>,
    hooks: DropHookReach<'a>,
    /// Locals whose value something outside the body may also reach.
    shared_roots: HashSet<Local>,
    /// Per local, how often the body names it outside storage markers.
    mentions: Vec<usize>,
    /// Per local, how many times the whole of it is given a value.
    definitions: Vec<usize>,
    /// Per local, how many statements move the whole of it into a place.
    whole_moves: Vec<usize>,
    /// Each local a map lookup hands back, with the maps it looks into.
    lookups: HashMap<Local, Vec<Place>>,
    /// Each borrowed local with the places its definitions name.
    named: HashMap<Local, Vec<Place>>,
    /// Each block branching on a sharing check, with the checked place and
    /// the block the "no" answer goes to.
    checks: HashMap<usize, (Place, usize)>,
    predecessors: Vec<Vec<usize>>,
}

impl<'a> Model<'a> {
    fn of(body: &'a Body, ownership: &'a OwnershipFacts) -> Self {
        let mut predecessors = vec![Vec::new(); body.basic_blocks.len()];
        for (index, data) in body.basic_blocks.iter().enumerate() {
            for successor in data.terminator.iter().flat_map(Terminator::successors) {
                if let Some(list) = predecessors.get_mut(successor.0) {
                    list.push(index);
                }
            }
        }
        let (mentions, definitions) = count_uses(body);
        let mut model = Self {
            body,
            ownership,
            places: PlaceTypes::of(body),
            hooks: DropHookReach::new(body.rc_classifier.definitions(), &body.resource_types),
            shared_roots: shared_roots(body, ownership),
            mentions,
            definitions,
            whole_moves: count_whole_moves(body),
            lookups: lookups(body),
            named: named_places(body, ownership),
            checks: HashMap::new(),
            predecessors,
        };
        model.checks = model.sharing_checks();
        model
    }

    /// The facts known on entry to each block the entry reaches; `None` for
    /// a block it never reaches.
    fn entry_states(&self) -> Vec<Option<Facts>> {
        let count = self.body.basic_blocks.len();
        let order = reverse_postorder(self.body);
        let mut entries: Vec<Option<Facts>> = vec![None; count];
        let mut exits: Vec<Option<Facts>> = vec![None; count];
        let mut changed = true;
        while changed {
            changed = false;
            for &block in &order {
                let entry = self.meet(block, &exits);
                let exit = entry.clone().map(|facts| self.run_block(block, facts));
                changed |= entry != entries[block] || exit != exits[block];
                entries[block] = entry;
                exits[block] = exit;
            }
        }
        entries
    }

    fn meet(&self, block: usize, exits: &[Option<Facts>]) -> Option<Facts> {
        let mut result: Option<Facts> = (block == 0).then(Facts::new);
        for &pred in self.predecessors.get(block).into_iter().flatten() {
            let Some(Some(exit)) = exits.get(pred) else {
                continue;
            };
            let edge = self.along_edge(pred, block, exit);
            result = Some(match result {
                None => edge,
                Some(so_far) => so_far.intersection(&edge).cloned().collect(),
            });
        }
        result
    }

    /// `exit`, the facts leaving `from`, as they arrive at `to`: with the
    /// checked place known when `from` takes the "no" answer of a check.
    fn along_edge(&self, from: usize, to: usize, exit: &Facts) -> Facts {
        let mut facts = exit.clone();
        let Some((checked, no)) = self.checks.get(&from) else {
            return facts;
        };
        if *no != to {
            return facts;
        }
        let entries: Vec<Fact> = (exit.iter())
            .filter_map(|fact| match fact {
                Fact::Lookup { result, map, key } if Place::new(*result) == *checked => {
                    Some(entries_under(map, *key, exit))
                }
                Fact::Unshared(_)
                | Fact::Entry { .. }
                | Fact::Same { .. }
                | Fact::Lookup { .. }
                | Fact::MovedOut { .. } => None,
            })
            .flatten()
            .collect();
        facts.extend(entries);
        facts.insert(Fact::Unshared(checked.clone()));
        facts
    }

    fn run_block(&self, block: usize, mut facts: Facts) -> Facts {
        let Some(data) = self.body.basic_blocks.get(block) else {
            return facts;
        };
        for statement in &data.statements {
            self.step(statement, &mut facts);
        }
        if let Some(terminator) = &data.terminator {
            self.step_terminator(terminator, &mut facts);
        }
        facts
    }

    /// Every element `data`, at `block`, stores into in place and every
    /// place the call ending it writes in place, through a value not known
    /// unshared there, given the facts on entry.
    fn block_violations(
        &self,
        block: usize,
        data: &crate::mir::BasicBlockData,
        mut facts: Facts,
    ) -> Vec<VerificationViolation> {
        let mut found = Vec::new();
        for statement in &data.statements {
            if let Some(stored) = stored_in_place(self.body, &self.places, statement) {
                found.extend(self.element_store_violations(block, stored, &facts));
            }
            if let Some(element) = atomic_element(statement) {
                found.extend(self.atomic_violations(block, element, &facts));
            }
            self.step(statement, &mut facts);
        }
        found.extend(self.taken_place_violations(block, data, &facts));
        found.extend(self.runtime_write_violations(block, data, &facts));
        found
    }

    /// Every value a write copies above `element`, which the store at
    /// `block` writes in place, that is not known unshared there, given the
    /// facts before the store: the store lands in the block of the
    /// collection it indexes, and that collection in the block of whatever
    /// holds it, so each needs the same proof a runtime write of it does. A
    /// gpu-resident binding is exempt, as it is from a runtime write.
    fn element_store_violations(
        &self,
        block: usize,
        element: &Place,
        facts: &Facts,
    ) -> Vec<VerificationViolation> {
        if self.is_device_resident(element) {
            return Vec::new();
        }
        (self.unproven_holders(element, element.projection.len(), facts))
            .map(|holder| {
                let step = element.projection.get(holder.projection.len());
                let relation = if matches!(step, Some(PlaceElem::Index(..))) {
                    "which it indexes"
                } else {
                    "which holds it"
                };
                VerificationViolation {
                    local: element.local,
                    local_name: local_display_name(self.body, element.local),
                    message: format!(
                        "bb{block} stores into `{element}` in place while `{holder}`, {relation}, \
                         may be held by another name"
                    ),
                }
            })
            .collect()
    }

    /// Every value a write copies above `element`, which the atomic at
    /// `block` writes in place, that is not known unshared there, given the
    /// facts before the atomic. A buffer reached through a parameter its
    /// caller lent is exempt, and so is a gpu-resident binding.
    fn atomic_violations(
        &self,
        block: usize,
        element: &Place,
        facts: &Facts,
    ) -> Vec<VerificationViolation> {
        if self.body.is_lent_param(element.local) || self.is_device_resident(element) {
            return Vec::new();
        }
        (self.unproven_holders(element, element.projection.len(), facts))
            .map(|holder| VerificationViolation {
                local: element.local,
                local_name: local_display_name(self.body, element.local),
                message: format!(
                    "bb{block} runs an atomic on `{element}` while `{holder}`, which holds it, \
                     may be held by another name"
                ),
            })
            .collect()
    }

    /// Each place among the first `depth` holders of `place` — the root,
    /// then each place one more step down — whose value a write copies, or
    /// whose type the body cannot read, and that `facts` do not know
    /// unshared: a write landing in `place` lands in the block of each.
    fn unproven_holders<'p>(
        &'p self,
        place: &'p Place,
        depth: usize,
        facts: &'p Facts,
    ) -> impl Iterator<Item = Place> + 'p {
        (0..depth)
            .map(|length| Place {
                local: place.local,
                projection: place.projection[..length].to_vec(),
            })
            .filter(move |holder| {
                let next = place.projection.get(holder.projection.len());
                (self.places.declared(holder)).is_none_or(|ty| self.is_copied_by(&ty, next))
                    && !facts.contains(&Fact::Unshared(holder.clone()))
            })
    }

    /// Whether a write through `next`, the step out of a value of type `ty`
    /// toward the place written, copies that value first when another name
    /// holds it: a value a write copies, an enum held as a counted block
    /// written through a payload field of the variant it holds
    /// ([`variant_unsharing`]), and an optional layer held in a box of its
    /// own written through its payload ([`boxed_layer_unsharing`]).
    fn is_copied_by(&self, ty: &Type, next: Option<&PlaceElem>) -> bool {
        if is_copied_on_write(self.body, ty) {
            return true;
        }
        match next {
            Some(PlaceElem::VariantField { variant, .. }) => {
                variant_unsharing(self.body, ty, *variant).is_some()
            }
            Some(PlaceElem::Field(0)) => boxed_layer_unsharing(self.body, ty).is_some(),
            Some(PlaceElem::Field(_) | PlaceElem::Deref | PlaceElem::Index(..)) | None => false,
        }
    }

    /// Every field or element the call ending `data`, at `block`, takes
    /// `out` through a value a write copies that is not known unshared
    /// there, given the facts before the call. The callee writes the place in
    /// place, so each such value on the way to it must be the body's own.
    fn taken_place_violations(
        &self,
        block: usize,
        data: &crate::mir::BasicBlockData,
        facts: &Facts,
    ) -> Vec<VerificationViolation> {
        let mut found = Vec::new();
        for taken in taken_places(data) {
            let mut holder = Place::new(taken.local);
            for step in &taken.projection {
                let above = (taken, step);
                if let Some(message) = self.holder_violation(block, above, &holder, facts) {
                    found.push(VerificationViolation {
                        local: taken.local,
                        local_name: local_display_name(self.body, taken.local),
                        message,
                    });
                }
                holder.projection.push(step.clone());
            }
        }
        found
    }

    /// What is wrong with `holder`, a value above the place `taken` that the
    /// call ending `block` takes `out`, given the facts before the call: its
    /// type cannot be derived, or a write copies it and it is not known
    /// unshared.
    fn holder_violation(
        &self,
        block: usize,
        (taken, next): (&Place, &PlaceElem),
        holder: &Place,
        facts: &Facts,
    ) -> Option<String> {
        let Some(ty) = self.places.declared(holder) else {
            return Some(format!(
                "bb{block} takes `{taken}` out for a call, but the type of `{holder}`, which \
                 holds it, cannot be derived"
            ));
        };
        let is_unshared = facts.contains(&Fact::Unshared(holder.clone()));
        (self.is_copied_by(&ty, Some(next)) && !is_unshared).then(|| {
            format!(
                "bb{block} takes `{taken}` out for a call while `{holder}`, which holds it, may \
                 be held by another name"
            )
        })
    }

    /// Every runtime write the call ending `data`, at `block`, makes of a
    /// value not known unshared there, given the facts before the call.
    fn runtime_write_violations(
        &self,
        block: usize,
        data: &crate::mir::BasicBlockData,
        facts: &Facts,
    ) -> Vec<VerificationViolation> {
        let Some(TerminatorKind::Call { func, args, .. }) =
            data.terminator.as_ref().map(|terminator| &terminator.kind)
        else {
            return Vec::new();
        };
        let (Some(name), Some(effect)) = (func.called_runtime_name(), func.called_runtime_effect())
        else {
            return Vec::new();
        };
        (args.iter().enumerate())
            .filter(|(position, _)| effect.writes_in_place(*position))
            .filter_map(|(_, arg)| arg.place())
            .filter(|place| self.is_checked_write(name, place))
            .flat_map(|place| {
                let depth = place.projection.len() + 1;
                (self.unproven_holders(place, depth, facts)).map(move |holder| {
                    let message = if holder == *place {
                        format!(
                            "bb{block} writes `{place}` in place through `{name}` while another \
                             name may hold it"
                        )
                    } else {
                        format!(
                            "bb{block} writes `{place}` in place through `{name}` while \
                             `{holder}`, which holds it, may be held by another name"
                        )
                    };
                    VerificationViolation {
                        local: place.local,
                        local_name: local_display_name(self.body, place.local),
                        message,
                    }
                })
            })
            .collect()
    }

    /// Whether a write of `place` by the runtime entry point `name` must
    /// find it unshared: it holds a value a write copies first, or one whose
    /// type the body cannot read.
    ///
    /// A gpu-resident binding is exempt, and so is the host side of the
    /// transfers residency emits: the host block of a binding mirrors a
    /// device buffer, every write's copy-on-write leaves it alone, and an
    /// upload or a readback hands its host array to the runtime unchecked,
    /// for a binding or for a buffer lowering built for one (the array a
    /// whole-array assignment uploads, a reduction's result buffer).
    // TODO: an upload only reads its host array and belongs in
    // the compiler's record of it as only reading; a readback writes its host array
    // in place, and whether a readback into a gpu-resident parameter's host
    // array leaves the caller's value as it was is undecided. Until both are
    // settled these arguments are not checked.
    fn is_checked_write(&self, name: &str, place: &Place) -> bool {
        let is_device_resident = self.is_device_resident(place);
        let is_transfer = name == READBACK_FN || name == UPLOAD_FN;
        // TODO: a vector component place (`v.x`) has no declared type yet, so
        // a component handed to a runtime call types as unknown and is checked
        // as if it were a collection; `FLOAT_TO_STRING` and `F32_TO_STRING` are
        // listed as read-only to cover the calls that hand one today.
        !is_device_resident
            && !is_transfer
            && self
                .places
                .declared(place)
                .is_none_or(|ty| is_copied_on_write(self.body, &ty))
    }

    /// Whether `place` is rooted at a gpu-resident binding, whose host block
    /// mirrors a device buffer that every write's copy-on-write leaves
    /// alone, so a write to it is not checked.
    fn is_device_resident(&self, place: &Place) -> bool {
        (self.body.local_decls.get(place.local.0)).is_some_and(|decl| decl.device_handle.is_some())
    }

    fn step(&self, statement: &Statement, facts: &mut Facts) {
        match &statement.kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                self.step_assign(dest, rvalue, facts)
            }
            StatementKind::IncRef(place) => {
                // TODO: retaining a runtime call's result forgets only facts on
                // that result's place, not on the place it may alias (an
                // element a lookup hands back), so a stale unshared fact can
                // survive the retain; lowering checks again before every write
                // today, so no write relies on one.
                forget_moves(facts);
                self.forget_shared(place, facts);
            }
            StatementKind::DecRef(place) | StatementKind::Dealloc(place) => {
                forget_moves(facts);
                self.forget(place, facts);
                if self.may_run_hook(place) {
                    self.forget_non_private(facts);
                }
            }
            StatementKind::StorageLive(place) | StatementKind::StorageDead(place, _) => {
                forget_moves(facts);
                forget_local(place.local, facts);
            }
            StatementKind::Nop | StatementKind::ReadHeader(_) => {}
        }
    }

    fn step_assign(&self, dest: &Place, rvalue: &Rvalue, facts: &mut Facts) {
        let made = self.assigned_facts(dest, rvalue, facts);
        forget_moves(facts);
        for read in read_places(rvalue) {
            self.forget_shared(read, facts);
        }
        self.forget_store(dest, facts);
        facts.extend(made);
    }

    /// What storing `rvalue` into `dest` makes known, given `facts` before.
    fn assigned_facts(&self, dest: &Place, rvalue: &Rvalue, facts: &Facts) -> Vec<Fact> {
        let whole_dest = dest.projection.is_empty().then_some(dest.local);
        match rvalue {
            Rvalue::Aggregate(kind, operands) if is_fresh_aggregate(kind, operands) => {
                vec![Fact::Unshared(dest.clone())]
            }
            Rvalue::Use(Operand::Move(source)) if source.projection.is_empty() => {
                let mut made = self.moved_facts(dest, source.local, facts);
                if let Some(copy) = whole_dest {
                    made.extend(same(copy, source.local, facts));
                }
                made
            }
            Rvalue::Aggregate(AggregateKind::Option(built), operands) => {
                let mut made = self.wrapped_facts(dest, operands, facts);
                // A layer held in a box of its own is built in a box nothing
                // else holds; the copy path of a shared box rebuilds it so.
                if boxed_layer_unsharing(self.body, built).is_some() {
                    made.push(Fact::Unshared(dest.clone()));
                }
                made
            }
            Rvalue::Use(Operand::Copy(source)) if source.projection.is_empty() => whole_dest
                .map(|copy| same(copy, source.local, facts))
                .unwrap_or_default(),
            Rvalue::Use(_)
            | Rvalue::Aggregate(..)
            | Rvalue::Ref(_)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Cast(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            // A constant table is immortal and shared by every read of it,
            // so a write through its local copies first.
            | Rvalue::ConstantTable(_) => Vec::new(),
        }
    }

    /// What moving the whole of `source` into `dest` makes known: `dest`,
    /// when `source` is known and named nowhere else or is the value `dest`
    /// handed it the step before; a pending round trip, when the known value
    /// of `source` moves into a whole local.
    fn moved_facts(&self, dest: &Place, source: Local, facts: &Facts) -> Vec<Fact> {
        let whole_dest = dest.projection.is_empty().then_some(dest.local);
        let returns = whole_dest.is_some_and(|owner| {
            facts.contains(&Fact::MovedOut {
                temp: source,
                owner,
            })
        });
        let is_known = facts.contains(&Fact::Unshared(Place::new(source)));
        if returns || (is_known && self.is_only_handed_on(source)) {
            return vec![Fact::Unshared(dest.clone())];
        }
        (whole_dest.filter(|_| is_known))
            .map(|temp| Fact::MovedOut {
                temp,
                owner: source,
            })
            .into_iter()
            .collect()
    }

    /// What wrapping `operands` `Some(..)` into `dest` makes known: the
    /// payload, when the one operand moves a known value out of a local the
    /// body names nowhere else. The optional holds that value as its payload,
    /// so the block nothing else held is now held by the payload alone.
    fn wrapped_facts(&self, dest: &Place, operands: &[Operand], facts: &Facts) -> Vec<Fact> {
        let [Operand::Move(source)] = operands else {
            return Vec::new();
        };
        let whole = source.projection.is_empty().then_some(source.local);
        let is_handed_on = whole.is_some_and(|local| {
            facts.contains(&Fact::Unshared(Place::new(local))) && self.is_only_handed_on(local)
        });
        let mut payload = dest.clone();
        payload.projection.push(PlaceElem::Field(0));
        is_handed_on
            .then_some(Fact::Unshared(payload))
            .into_iter()
            .collect()
    }

    /// Whether the body names `local` only to give the whole of it a value
    /// and to move the whole of it on, never more often than it gives it
    /// one, so a move out of it leaves no other name of its value. A body
    /// duplicated with its temps (a versioned loop) gives such a local a
    /// value once per copy and moves each value on once.
    fn is_only_handed_on(&self, local: Local) -> bool {
        let count = |counts: &[usize]| counts.get(local.0).copied().unwrap_or_default();
        let (definitions, moves) = (count(&self.definitions), count(&self.whole_moves));
        definitions >= 1 && moves <= definitions && count(&self.mentions) == definitions + moves
    }

    fn step_terminator(&self, terminator: &Terminator, facts: &mut Facts) {
        match &terminator.kind {
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => return,
            TerminatorKind::Call { func, args, .. } => {
                forget_moves(facts);
                match func.called_runtime_effect() {
                    Some(effect) => return self.step_runtime_call(effect, terminator, args, facts),
                    None => self.forget_handed(args.iter().chain([func]), facts),
                }
            }
            TerminatorKind::VirtualCall { args, .. } => {
                forget_moves(facts);
                self.forget_handed(args.iter(), facts);
            }
            TerminatorKind::GpuLaunch {
                launch_args,
                scalar_args,
                ..
            } => {
                forget_moves(facts);
                self.forget_handed(launch_args.args().iter().chain(scalar_args), facts);
            }
        }
        for written in terminator.written_places() {
            self.forget_store(written, facts);
        }
    }

    fn step_runtime_call(
        &self,
        effect: &RuntimeEffect,
        terminator: &Terminator,
        args: &[Operand],
        facts: &mut Facts,
    ) {
        let TerminatorKind::Call { destination, .. } = &terminator.kind else {
            return;
        };
        let mut made = self.runtime_facts(effect, args, destination, facts);
        made.extend(lent_facts(effect, args, facts));
        let mut runs_program = !effect.closure_positions().is_empty();
        for (position, arg) in args.iter().enumerate() {
            let Some(place) = arg.place() else {
                continue;
            };
            let is_kept = effect.handed_over_positions().contains(&position)
                || effect.element_positions().contains(&position);
            if is_kept {
                self.forget(place, facts);
            } else if effect.writes_in_place(position) {
                self.forget_within(place, facts);
                runs_program |= self.may_run_hook(place);
            }
        }
        if runs_program {
            self.forget_non_private(facts);
        }
        for written in terminator.written_places() {
            self.forget_store(written, facts);
        }
        facts.extend(made);
    }

    /// What a call to the runtime entry point doing `effect` makes known once
    /// it returns, given `facts` before it.
    fn runtime_facts(
        &self,
        effect: &RuntimeEffect,
        args: &[Operand],
        destination: &Place,
        facts: &Facts,
    ) -> Vec<Fact> {
        let place_at = |position: usize| args.get(position).and_then(Operand::place);
        let key_at = |position: usize| args.get(position).and_then(Operand::bare_local);
        if effect.hands_back_unshared() {
            return vec![Fact::Unshared(destination.clone())];
        }
        if effect.insists_on_unique() {
            return place_at(0)
                .cloned()
                .map(Fact::Unshared)
                .into_iter()
                .collect();
        }
        if effect.hands_back_a_borrow() {
            return (place_at(0).zip(key_at(1)))
                .map(|(map, key)| looked_up(destination, map, key, facts))
                .unwrap_or_default();
        }
        let Some((key, value)) = effect.stored_entry() else {
            return Vec::new();
        };
        let is_stored_unshared =
            place_at(value).is_some_and(|value| facts.contains(&Fact::Unshared(value.clone())));
        (place_at(0).zip(key_at(key)))
            .filter(|_| is_stored_unshared)
            .map(|(map, key)| entries_under(map, key, facts))
            .unwrap_or_default()
    }

    /// Forgets every place `operands` hand a call that may run program code,
    /// with the places they borrow from or lend to, and every fact on a
    /// place the program does not hold privately.
    fn forget_handed<'o>(&self, operands: impl Iterator<Item = &'o Operand>, facts: &mut Facts) {
        for place in operands.filter_map(Operand::place) {
            self.forget(place, facts);
            let lends_to = (self.ownership.borrowed_locals.iter())
                .filter(|(_, owners)| owners.contains(&place.local))
                .map(|(borrow, _)| Place::new(*borrow));
            let borrows_from = self.borrowed_places(place.local);
            for named in lends_to.chain(borrows_from) {
                self.forget(&named, facts);
            }
        }
        self.forget_non_private(facts);
    }

    /// What a callee handed the borrowed `local` may reach of the values it
    /// borrows from: the places it names ([`named_places`]), or every owner
    /// whole when what it names cannot be read off its definitions. A borrow
    /// of an element or a field names only that, so its collection stays
    /// known: nothing inside a block reaches it while one name holds it.
    fn borrowed_places(&self, local: Local) -> Vec<Place> {
        if let Some(named) = self.named.get(&local) {
            return named.clone();
        }
        let owners = self.ownership.borrowed_locals.get(&local);
        (owners.into_iter().flatten())
            .map(|owner| Place::new(*owner))
            .collect()
    }

    /// Forgets `place` and everything reached through it: it is now shared,
    /// or held elsewhere. A lookup's result names a map's entry, so sharing
    /// it shares that entry.
    fn forget(&self, place: &Place, facts: &mut Facts) {
        facts.retain(|fact| match fact {
            Fact::Unshared(known) => !place.covers(known),
            Fact::Entry { map, .. } => !place.covers(map),
            Fact::Lookup { result, map, .. } => !place.covers(map) && *result != place.local,
            Fact::Same { .. } | Fact::MovedOut { .. } => true,
        });
        self.forget_entry_named(place, facts);
    }

    /// Forgets what a second holder of `place`'s value now reaches: `place`
    /// itself, and each place reached through it by values that hold what is
    /// inside them by name.
    /// A class instance is shared by design, so another name of one does
    /// not hold the blocks its fields hold a second time; a fact below it
    /// lives on until code that may reach the instance runs.
    fn forget_shared(&self, place: &Place, facts: &mut Facts) {
        facts.retain(|fact| match fact {
            Fact::Unshared(known) => !self.is_reached_by_copies(place, known),
            Fact::Entry { map, .. } => !self.is_reached_by_copies(place, map),
            Fact::Lookup { result, map, .. } => {
                !self.is_reached_by_copies(place, map) && *result != place.local
            }
            Fact::Same { .. } | Fact::MovedOut { .. } => true,
        });
        self.forget_entry_named(place, facts);
    }

    /// Forgets what `place` names when it is reached through a lookup's
    /// result. The whole result is the entry, so what happens to it happens
    /// to every entry of the maps it looks into. A field or element below it
    /// is a value of its own, as one below any place is, so the entries stay
    /// known, the way forgetting `_4.0` leaves `_4`; but every other result
    /// looked up in those maps may name the same entry, so the same field or
    /// element below each of them is forgotten too.
    fn forget_entry_named(&self, place: &Place, facts: &mut Facts) {
        let Some(maps) = self.lookups.get(&place.local) else {
            return;
        };
        if place.projection.is_empty() {
            for map in maps {
                self.forget_entries(map, facts);
            }
            return;
        }
        let aliases: Vec<Place> = (self.lookups.iter())
            .filter(|(_, looked)| {
                (looked.iter()).any(|looked| maps.iter().any(|map| map.covers(looked)))
            })
            .map(|(result, _)| Place {
                local: *result,
                projection: place.projection.clone(),
            })
            .collect();
        facts.retain(|fact| match fact {
            Fact::Unshared(known) => !aliases.iter().any(|alias| alias.covers(known)),
            Fact::Entry { .. }
            | Fact::Same { .. }
            | Fact::Lookup { .. }
            | Fact::MovedOut { .. } => true,
        });
    }

    /// Whether another name of what `place` holds is another holder of what
    /// `known` holds: `place` covers `known`, and it and every place between
    /// hold what is inside them by name ([`holds_members_by_name`]).
    fn is_reached_by_copies(&self, place: &Place, known: &Place) -> bool {
        place.covers(known)
            && (place.projection.len()..known.projection.len()).all(|length| {
                let between = Place {
                    local: known.local,
                    projection: known.projection[..length].to_vec(),
                };
                (self.places.declared(&between))
                    .is_none_or(|ty| holds_members_by_name(self.body, &ty))
            })
    }

    /// Forgets what is reached through `place`, which a runtime entry point
    /// writes in place, keeping `place` itself: its entries and elements
    /// may move, be released or be replaced.
    fn forget_within(&self, place: &Place, facts: &mut Facts) {
        facts.retain(|fact| match fact {
            Fact::Unshared(known) => {
                !place.covers(known) || known.projection.len() <= place.projection.len()
            }
            Fact::Entry { .. }
            | Fact::Same { .. }
            | Fact::Lookup { .. }
            | Fact::MovedOut { .. } => true,
        });
        self.forget_entries(place, facts);
    }

    /// Forgets every entry of `map` and every lookup into it.
    fn forget_entries(&self, map: &Place, facts: &mut Facts) {
        let results: Vec<Local> = (self.lookups.iter())
            .filter(|(_, maps)| maps.iter().any(|looked| map.covers(looked)))
            .map(|(result, _)| *result)
            .collect();
        facts.retain(|fact| match fact {
            Fact::Unshared(known) => !results.contains(&known.local),
            Fact::Entry { map: entry_map, .. } | Fact::Lookup { map: entry_map, .. } => {
                !map.covers(entry_map)
            }
            Fact::Same { .. } | Fact::MovedOut { .. } => true,
        });
    }

    /// Forgets what a store into `place` replaces. A store through a
    /// dereference may land in any place whose address is taken.
    fn forget_store(&self, place: &Place, facts: &mut Facts) {
        if place.projection.is_empty() {
            forget_local(place.local, facts);
            return;
        }
        self.forget(place, facts);
        if place.projection.contains(&PlaceElem::Deref) {
            self.forget_non_private(facts);
        }
    }

    /// Forgets every fact on a place something outside the body may reach,
    /// before code of the program that may reach it runs.
    fn forget_non_private(&self, facts: &mut Facts) {
        let before = facts.clone();
        facts.retain(|fact| match fact {
            Fact::Unshared(place) => self.is_private(place, &before),
            Fact::Entry { map, .. } => self.is_private(map, &before),
            Fact::Lookup { result, map, .. } => {
                self.is_private(map, &before) && !self.shared_roots.contains(result)
            }
            Fact::Same { copy, source } => {
                !self.shared_roots.contains(copy) && !self.shared_roots.contains(source)
            }
            Fact::MovedOut { temp, owner } => {
                !self.shared_roots.contains(temp) && !self.shared_roots.contains(owner)
            }
        });
    }

    /// Whether only this body reaches `place`: its root is a local of its
    /// own nothing else reaches, and every value it is reached through holds
    /// what is inside it by name ([`holds_members_by_name`]) or is, like a
    /// class instance just built, one `facts` know no other name holds.
    fn is_private(&self, place: &Place, facts: &Facts) -> bool {
        if self.shared_roots.contains(&place.local) {
            return false;
        }
        (0..place.projection.len()).all(|length| {
            let prefix = Place {
                local: place.local,
                projection: place.projection[..length].to_vec(),
            };
            let is_held_by_name = (self.places.declared(&prefix))
                .is_some_and(|ty| holds_members_by_name(self.body, &ty));
            is_held_by_name || facts.contains(&Fact::Unshared(prefix))
        })
    }

    fn may_run_hook(&self, place: &Place) -> bool {
        self.hooks.may_release_run_drop_hook(&self.places, place)
    }

    /// Each block that branches on a sharing check's answer, with the place
    /// checked and the block the "no" answer goes to: the check's own
    /// successor, entered from it alone, doing nothing but branching on the
    /// whole local the check wrote, to one block for 0 and another
    /// otherwise. Entered from the check alone with nothing in between, the
    /// branch reads the value the check just gave, however many other
    /// statements give that local a value: a versioned loop's copies each
    /// check into the same answer.
    fn sharing_checks(&self) -> HashMap<usize, (Place, usize)> {
        let mut checks = HashMap::new();
        for (call, data) in self.body.basic_blocks.iter().enumerate() {
            let Some(TerminatorKind::Call {
                func,
                args,
                destination,
                target: Some(switch),
                ..
            }) = data.terminator.as_ref().map(|terminator| &terminator.kind)
            else {
                continue;
            };
            let [arg] = args.as_slice() else {
                continue;
            };
            let is_check = func
                .called_runtime_effect()
                .is_some_and(RuntimeEffect::asks_whether_shared)
                && destination.projection.is_empty()
                && self.predecessors.get(switch.0).map(Vec::as_slice) == Some(&[call][..]);
            let no = (self.body.basic_blocks.get(switch.0))
                .filter(|block| is_check && block.statements.is_empty())
                .and_then(|block| block.terminator.as_ref())
                .and_then(|terminator| no_target(terminator, destination.local));
            if let Some((place, no)) = arg.place().zip(no) {
                checks.insert(switch.0, (place.clone(), no.0));
            }
        }
        checks
    }
}

/// Whether an aggregate of `kind` built from `operands` is a block only its
/// destination holds: a struct, a tuple or a class instance just built,
/// which code generation allocates afresh with a count of one or builds in
/// the destination's own bytes, or an empty map or set, which it allocates
/// afresh (`miri_rt_map_new`, `miri_rt_set_new`). A tuple rebuilt from the
/// elements of a shared one on a copy path (`_7 = (_4.0, _4.1)`) is such a
/// tuple. An array may be an immortal constant, and an option, enum or
/// closure holds its operand itself.
fn is_fresh_aggregate(kind: &AggregateKind, operands: &[Operand]) -> bool {
    match kind {
        AggregateKind::Struct(_) | AggregateKind::Tuple(_) | AggregateKind::Class(..) => true,
        AggregateKind::Map | AggregateKind::Set => operands.is_empty(),
        // A variant built with a payload is a block of its own; the copy
        // path of a shared enum rebuilds the variant it holds this way.
        AggregateKind::Enum(..) => operands.len() > 1,
        AggregateKind::Array
        | AggregateKind::List
        | AggregateKind::FormattedString
        | AggregateKind::Option(_)
        | AggregateKind::Closure(..) => false,
    }
}

/// The block `terminator` goes to when `answer` is 0, when it branches on
/// `answer` alone to one block for 0 and a different one otherwise.
fn no_target(terminator: &Terminator, answer: Local) -> Option<BasicBlock> {
    let TerminatorKind::SwitchInt {
        discr,
        targets,
        otherwise,
    } = &terminator.kind
    else {
        return None;
    };
    let [(value, no)] = targets.as_slice() else {
        return None;
    };
    let is_answer = discr.bare_local() == Some(answer);
    (is_answer && *value == Discriminant::from(0) && no != otherwise).then_some(*no)
}

/// What a lookup of `key` in `map` into `destination` makes known: the
/// lookup itself, and its result when the entry under that key is known.
fn looked_up(destination: &Place, map: &Place, key: Local, facts: &Facts) -> Vec<Fact> {
    if !destination.projection.is_empty() {
        return Vec::new();
    }
    let result = destination.local;
    let is_entry_known = key_names(key, facts).into_iter().any(|name| {
        facts.contains(&Fact::Entry {
            map: map.clone(),
            key: name,
        })
    });
    let lookup = Fact::Lookup {
        result,
        map: map.clone(),
        key,
    };
    let known = is_entry_known.then(|| Fact::Unshared(destination.clone()));
    [lookup].into_iter().chain(known).collect()
}

/// The facts of the lent value a call doing `effect` puts back over the
/// element it was lent from: the call takes no reference, so that value and
/// the element stay one, and what is known of it stays known although every
/// other lookup into the container is forgotten.
fn lent_facts(effect: &RuntimeEffect, args: &[Operand], facts: &Facts) -> Vec<Fact> {
    let lent = (effect.put_back_position())
        .and_then(|position| args.get(position))
        .and_then(Operand::bare_local);
    (facts.iter())
        .filter(|fact| match fact {
            Fact::Unshared(known) => Some(known.local) == lent,
            Fact::Entry { .. }
            | Fact::Same { .. }
            | Fact::Lookup { .. }
            | Fact::MovedOut { .. } => false,
        })
        .cloned()
        .collect()
}

/// The entry of `map` under `key` known unshared, under every local
/// `facts` know holds the key's value, so two paths that spell one key
/// differently still agree where they meet.
fn entries_under(map: &Place, key: Local, facts: &Facts) -> Vec<Fact> {
    key_names(key, facts)
        .into_iter()
        .map(|name| Fact::Entry {
            map: map.clone(),
            key: name,
        })
        .collect()
}

/// The facts that `copy` now holds the value `source` holds, and the value
/// of every local `source` is known to hold a copy of.
fn same(copy: Local, source: Local, facts: &Facts) -> Vec<Fact> {
    let mut made = vec![Fact::Same { copy, source }];
    made.extend(sources_of(source, facts).map(|source| Fact::Same { copy, source }));
    made
}

fn sources_of(copy: Local, facts: &Facts) -> impl Iterator<Item = Local> + '_ {
    facts.iter().filter_map(move |fact| match fact {
        Fact::Same {
            copy: named,
            source,
        } if *named == copy => Some(*source),
        Fact::Unshared(_)
        | Fact::Entry { .. }
        | Fact::Same { .. }
        | Fact::Lookup { .. }
        | Fact::MovedOut { .. } => None,
    })
}

/// Every local `facts` know holds the value `key` holds: `key`, the locals
/// it copies, and the other copies of those.
fn key_names(key: Local, facts: &Facts) -> Vec<Local> {
    let mut roots: Vec<Local> = sources_of(key, facts).collect();
    roots.push(key);
    let copies: Vec<Local> = (facts.iter())
        .filter_map(|fact| match fact {
            Fact::Same { copy, source } if roots.contains(source) => Some(*copy),
            Fact::Unshared(_)
            | Fact::Entry { .. }
            | Fact::Same { .. }
            | Fact::Lookup { .. }
            | Fact::MovedOut { .. } => None,
        })
        .collect();
    roots.extend(copies);
    roots
}

/// Forgets the pending round trips: something happened since the move out.
fn forget_moves(facts: &mut Facts) {
    facts.retain(|fact| !matches!(fact, Fact::MovedOut { .. }));
}

/// Forgets every fact that depends on the value the whole of `local` holds.
fn forget_local(local: Local, facts: &mut Facts) {
    let names = |place: &Place| place.local == local || place.index_locals().any(|i| i == local);
    facts.retain(|fact| match fact {
        Fact::Unshared(place) => !names(place),
        Fact::Entry { map, key } => !names(map) && *key != local,
        Fact::Same { copy, source } => *copy != local && *source != local,
        Fact::Lookup { result, map, key } => *result != local && !names(map) && *key != local,
        Fact::MovedOut { temp, owner } => *temp != local && *owner != local,
    });
}

/// The places `rvalue` reads a value out of, each of which another place
/// may hold afterwards. A length, an arithmetic result and a comparison
/// hold nothing of what they read.
fn read_places(rvalue: &Rvalue) -> Vec<&Place> {
    let operands: Vec<&Operand> = match rvalue {
        Rvalue::Use(operand) => vec![operand],
        Rvalue::Cast(operand, _) => vec![operand.as_ref()],
        Rvalue::Aggregate(_, operands) | Rvalue::MathIntrinsic(_, operands) => {
            operands.iter().collect()
        }
        Rvalue::AtomicOp {
            element,
            value,
            compare_expected,
            ..
        } => {
            let operands = std::iter::once(value.as_ref()).chain(compare_expected.as_deref());
            return std::iter::once(element)
                .chain(operands.filter_map(Operand::place))
                .collect();
        }
        Rvalue::Ref(place) => return vec![place],
        Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::ConstantTable(_) => Vec::new(),
    };
    operands.into_iter().filter_map(Operand::place).collect()
}

/// The locals whose value something outside the body may also reach:
/// parameters, captures, borrows, gpu-resident bindings and locals whose
/// address is taken. An `out` parameter is not one: its caller's place is
/// taken for the call and read by nothing until it is restored, so only the
/// body reaches the value.
fn shared_roots(body: &Body, ownership: &OwnershipFacts) -> HashSet<Local> {
    let is_out = |param: &Local| {
        body.signature.receiver != Some(*param)
            && body.signature.out_params.get(param.0 - 1) == Some(&true)
    };
    let mut roots: HashSet<Local> = (1..=body.arg_count)
        .map(Local)
        .filter(|param| !is_out(param))
        .collect();
    roots.extend(body.captures.env_capture_locals.iter().copied());
    roots.extend(ownership.borrowed_locals.keys().copied());
    roots.extend(
        (body.local_decls.iter().enumerate())
            .filter(|(_, decl)| decl.device_handle.is_some())
            .map(|(index, _)| Local(index)),
    );
    let address_taken = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Ref(place))
            | StatementKind::Reassign(_, Rvalue::Ref(place)) => Some(place.local),
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_, _)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => None,
        });
    roots.extend(address_taken);
    roots
}

/// Each local a lookup lends an entry into ([`crate::mir::lent_entry`]),
/// with every collection it is looked up in.
fn lookups(body: &Body) -> HashMap<Local, Vec<Place>> {
    let mut found: HashMap<Local, Vec<Place>> = HashMap::new();
    let calls = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .filter_map(|terminator| crate::mir::lent_entry(&terminator.kind))
        .filter_map(|(destination, map)| Some((destination, map?)));
    for (destination, map) in calls {
        found.entry(destination).or_default().push(map.clone());
    }
    found
}

/// Each local `ownership` records as borrowing whose every definition copies
/// or moves a place, with the places those definitions read — and, for one
/// read whole out of another borrowed local, what that local names in turn.
/// A borrow given a value any other way, or never given one, is left out:
/// nothing says what it names.
fn named_places(body: &Body, ownership: &OwnershipFacts) -> HashMap<Local, Vec<Place>> {
    let borrowed = &ownership.borrowed_locals;
    let mut reads: Reads = HashMap::new();
    let definitions = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                Some((dest, defined_read(rvalue)?))
            }
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_, _)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => None,
        });
    let call_results = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .flat_map(Terminator::written_places)
        .map(|place| (place, None));
    for (dest, read) in definitions.chain(call_results) {
        if dest.projection.is_empty() && borrowed.contains_key(&dest.local) {
            reads.entry(dest.local).or_default().push(read);
        }
    }
    (reads.keys())
        .filter_map(|&local| {
            let mut named = Vec::new();
            let mut visited = HashSet::new();
            let is_known = collect_named(local, (&reads, borrowed), &mut visited, &mut named);
            is_known.then_some((local, named))
        })
        .collect()
}

/// Per borrowed local, what each of its definitions reads: the place a copy
/// or move reads, or `None` for one that says nothing of what it names.
type Reads<'a> = HashMap<Local, Vec<Option<&'a Place>>>;

/// What a definition giving a borrowed local `rvalue` reads: `Some(None)`
/// when it says nothing of what the local names, `None` for a constant,
/// which names nothing.
fn defined_read(rvalue: &Rvalue) -> Option<Option<&Place>> {
    match rvalue {
        Rvalue::Use(Operand::Copy(place) | Operand::Move(place)) => Some(Some(place)),
        Rvalue::Use(Operand::Constant(_)) => None,
        Rvalue::Use(Operand::Function(_))
        | Rvalue::Aggregate(..)
        | Rvalue::Ref(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Cast(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => Some(None),
    }
}

/// Adds to `named` what the borrowed `local` names, by its definitions in
/// `reads`; false when it has none there, or one of them, or of a borrowed
/// local it reads whole, says nothing of what it names. `visited` stops a
/// cycle of borrows.
fn collect_named(
    local: Local,
    (reads, borrowed): (&Reads, &HashMap<Local, Vec<Local>>),
    visited: &mut HashSet<Local>,
    named: &mut Vec<Place>,
) -> bool {
    if !visited.insert(local) {
        return true;
    }
    let Some(definitions) = reads.get(&local) else {
        return false;
    };
    definitions.iter().all(|read| {
        let Some(place) = read else {
            return false;
        };
        named.push((*place).clone());
        let is_whole_borrow = place.projection.is_empty() && borrowed.contains_key(&place.local);
        !is_whole_borrow || collect_named(place.local, (reads, borrowed), visited, named)
    })
}

/// Per local, how often the body names it outside storage markers, and how
/// many times the whole of it is given a value.
fn count_uses(body: &Body) -> (Vec<usize>, Vec<usize>) {
    let mut counter = Mentions {
        counts: vec![0; body.local_decls.len()],
    };
    counter.visit_body(body);
    let mut definitions = vec![0; body.local_decls.len()];
    let statement_writes = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(Statement::written_place);
    let terminator_writes = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .flat_map(Terminator::written_places);
    for place in statement_writes.chain(terminator_writes) {
        if let Some(count) = definitions
            .get_mut(place.local.0)
            .filter(|_| place.projection.is_empty())
        {
            *count += 1;
        }
    }
    (counter.counts, definitions)
}

/// Per local, how many assignments move the whole of it into a place
/// (`dest = move _n`), or into the payload of an optional
/// (`dest = Some(move _n)`).
fn count_whole_moves(body: &Body) -> Vec<usize> {
    let mut moves = vec![0; body.local_decls.len()];
    let moved = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| {
            let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            whole_move_source(rvalue)
        });
    for local in moved {
        if let Some(count) = moves.get_mut(local.0) {
            *count += 1;
        }
    }
    moves
}

/// The local whose whole value `rvalue` moves on, into the place it is
/// stored in or into the payload of the optional it builds.
fn whole_move_source(rvalue: &Rvalue) -> Option<Local> {
    let source = match rvalue {
        Rvalue::Use(Operand::Move(source)) => source,
        Rvalue::Aggregate(AggregateKind::Option(_), operands) => {
            let [Operand::Move(source)] = operands.as_slice() else {
                return None;
            };
            source
        }
        Rvalue::Use(_)
        | Rvalue::Aggregate(..)
        | Rvalue::Ref(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Cast(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => return None,
    };
    source.projection.is_empty().then_some(source.local)
}

struct Mentions {
    counts: Vec<usize>,
}

impl Visitor for Mentions {
    fn visit_local(&mut self, local: Local, context: PlaceContext, _location: BasicBlock) {
        let is_storage = matches!(
            context,
            PlaceContext::StorageLive | PlaceContext::StorageDead
        );
        if let Some(count) = self.counts.get_mut(local.0).filter(|_| !is_storage) {
            *count += 1;
        }
    }
}
