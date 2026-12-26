// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that no local is read or released after it gave up the value it
//! held — a `move` handed its reference on, a release gave it up, or its
//! storage ended — until something re-binds it.
//!
//! [`Operand::Move`] means the source's reference transfers to wherever the
//! operand goes, so whatever produced the move has deleted or re-bound the
//! source's own release. Reading the source again reads a value somebody else
//! now owns, and releasing it frees that value a second time. A `DecRef` or
//! `Dealloc` of the whole local gives up the reference it held, so a read
//! after it reads a block the release may have freed, whether what the read
//! gives is a borrow or a value of its own; a slot whose storage ended holds
//! nothing a read may rely on.
//!
//! A `DecRef` or `Dealloc` of a place under a local, `decref x.f`, gives up
//! the reference that place held, so the place is released until a store
//! fills it again: a store into `x.f`, into a place above it (`x`, or `x`
//! re-bound whole), or `x`'s storage starting. Reference counting releases a
//! place under a local only right before the store replacing it, `decref
//! x.f; reassign x.f = v`, so nothing between the two may read what the
//! release gave up: not `x.f` or a place under it, and not `x` or any place
//! above `x.f` either, since copying or moving a value reads every field it
//! holds. A sibling, `x.g`, is untouched, and a store into `x.f` reads only
//! what it passes through, so `x.f = v` is accepted where a store into
//! `x.f.g` is not. Places are matched exactly, an index by its local: giving
//! the index local a new value makes `x[i]` name another element, so the
//! release no longer applies to it. Two index locals may still hold the same
//! number, so a read going on below another element, `x[j].f` after `decref
//! x[i]`, may read through the block the release gave up and is a finding;
//! a read of `x[j]` itself is accepted, a value the store of `x[i]` reads
//! beside its target. A retain of the same place earlier in the block
//! answers for its release: a store of a field into itself, `x.f = x.f`, is
//! written `incref x.f; decref x.f; reassign x.f = copy x.f`, and the pair
//! leaves `x.f` holding the reference it held.
//!
//! A forward may-dataflow over every host body: a local is gone at a point
//! when some path into the point moves, releases or ends it and no later
//! statement on that path re-binds it, and a place under it is released
//! when some path releases it and no later statement on that path fills it.
//!
//! | MIR event | Effect |
//! |---|---|
//! | `Move(x)` of a whole local, in any operand position | `x` moved, after the statement's reads are checked |
//! | `DecRef(x)`, `Dealloc(x)` of the whole local | `x` released, after the statement's reads are checked |
//! | `DecRef(x.p)`, `Dealloc(x.p)` of a place under `x` | `x.p` released, after the statement's reads are checked |
//! | a store into `x.q`, where `x.q` is `x.p` or above it | `x.p` filled: no longer released |
//! | `IncRef(x.p)`, then `DecRef(x.p)` later in the block with no store filling `x.p` between | the release gives up the retain: `x.p` not released |
//! | a re-binding of `x`, `StorageLive(x)` | every released place under `x` filled |
//! | a re-binding of a local `i` a released `x.p` indexes by | `x.p` filled: it names another element now |
//! | a read or release of `x` or of any place above or under a released `x.p` | a finding naming the release |
//! | a read or release of a place below `x.q`, where `x.q` is `x.p` with some index by another local | a finding naming the release |
//! | a store into a place under a released `x.p` | a finding naming the release |
//! | `StorageDead(x, _)`, any cause | `x` ended |
//! | `Assign`/`Reassign` of the whole of `x`, a call writing its result into `x` | `x` re-bound: no longer gone |
//! | `StorageLive(x)` | `x` started: no longer gone, and holding nothing until something binds it |
//! | any other mention of `x` — a `Copy` or `Move` of `x` or of a place under it, an index by `x`, a store under `x`, `IncRef`, `ReadHeader` | a read: a finding while gone |
//! | `DecRef`/`Dealloc` of `x` or of a place under it | a release: a finding while gone |
//! | `StorageDead(x, moved)` | a finding unless every path into it moved `x` since binding it |
//! | `flag = true` / `flag = false` on a drop flag | the paths take the flag's new value |
//! | the edge a switch on a drop flag leaves along | taken only by the paths whose flag holds the value leading there |
//! | `Move` of a place under `x` | a finding: a move hands on a whole local's reference |
//! | `Move` of a payload out of a box or an enum `x` holds, the next statement writing `None` into its hole | nothing: a take leaves `x` whole |
//! | `Return` | a read of the return slot |
//!
//! The reads of a statement are checked before its moves take effect, so the
//! move in a copy-on-write sequence, `t = cow(move x); x = move t`, is the one
//! read of `x` it makes; a second read before `x = move t` is the finding. A
//! statement moving one local twice, `f(move x, move x)`, hands one reference
//! to two holders, and is a finding of its own. Reference counting releases
//! what a local held right before giving it a new value, `decref x;
//! reassign x = v`: the store re-binds `x`, and a `v` read through `x` itself
//! is the finding.
//!
//! `StorageDead` gives up no reference: reference counting places an explicit
//! `DecRef` for every release, and the release of a `gpu`-resident binding's
//! device buffer is a call of its own, placed after its last use. A
//! departure records the first of these on a path, so a read after a release
//! and the end of storage names the release.
//!
//! A drop flag is followed, never trusted: the gone locals are kept apart
//! for each combination of values the body's drop flags may hold, followed
//! from their constant writes, and the edge a switch on a flag leaves along
//! carries only the paths whose flag leads there. Drop elaboration sets a
//! binding's flag right after it is bound whole and clears it right after
//! its storage ends, so a path that moved a binding and then ended it reaches
//! the release behind its flag only if the flag was never cleared, and the
//! release is the finding. The reference-count verifier holds each write to
//! a flag to where it may sit.
//!
//! A moved end ([`crate::mir::EndCause::Moved`]) says the binding's reference
//! left through a `move`, so reference counting places no release there. It
//! is checked the other way round: some path reaching it with the binding
//! bound and not moved since would keep a reference nothing releases. Each
//! local is followed as held from the entry and from every re-binding until
//! a move, the same way across the drop flags' values.
//!
//! The rule shares nothing with the passes that write a `move`; it reads the
//! body alone. A GPU body is not checked: it holds no counts.

use super::drop_flags::{DropFlags, Partitioned};
use super::{local_display_name, VerificationViolation};
use crate::mir::option_layout::{filled_take, is_nullable_pointer_payload};
use crate::mir::place::PlaceContext;
use crate::mir::visitor::Visitor;
use crate::mir::{
    BasicBlock, Body, EndCause, Local, Operand, Place, PlaceElem, Statement, StatementKind,
    TerminatorKind,
};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::fmt;

/// Where in a body a statement or terminator sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Site {
    block: usize,
    /// The statement's index, or `None` for the block's terminator.
    statement: Option<usize>,
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.statement {
            Some(index) => write!(f, "bb{}[{}]", self.block, index),
            None => write!(f, "bb{} terminator", self.block),
        }
    }
}

/// How a local gave up the value it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Leaving {
    /// A `move` handed its reference on.
    Moved,
    /// A `DecRef` or `Dealloc` of the whole local gave its reference up.
    Released,
    /// Its storage ended.
    Ended,
}

/// Where and how a local gave up the value it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Departure {
    site: Site,
    how: Leaving,
}

impl fmt::Display for Departure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.how {
            Leaving::Moved => write!(f, "the `move` at {} handed its reference on", self.site),
            Leaving::Released => write!(f, "the release at {}", self.site),
            Leaving::Ended => write!(f, "its storage ended at {}", self.site),
        }
    }
}

/// What the paths into a point did to each local, indexed by local.
#[derive(Debug, Clone, PartialEq)]
struct Departed {
    /// The least departure, in block order, of the value it held on some
    /// path, so a report names the same site every run.
    departures: Vec<Option<Departure>>,
    /// Whether some path holds it bound and not moved since.
    held: Vec<bool>,
    /// Each place under a local whose release on some path no store has
    /// filled again since, with the least such release.
    released_parts: Vec<(Place, Departure)>,
}

impl Departed {
    /// Every local held and none gone: the state at the body's entry.
    fn at_entry(locals: usize) -> Departed {
        Departed {
            departures: vec![None; locals],
            held: vec![true; locals],
            released_parts: Vec::new(),
        }
    }

    /// Record that `local` left as `how` at `site`, unless it already left
    /// earlier on this path.
    fn depart(&mut self, local: Local, site: Site, how: Leaving) {
        self.departures[local.0].get_or_insert(Departure { site, how });
    }

    /// Record that the release at `site` gave up what `part` held, unless an
    /// earlier release on this path already did.
    fn release_part(&mut self, part: &Place, site: Site) {
        if !self.released_parts.iter().any(|(held, _)| held == part) {
            let departure = Departure {
                site,
                how: Leaving::Released,
            };
            self.released_parts.push((part.clone(), departure));
        }
    }

    /// Forget every released part a store into `dest` fills.
    fn fill_parts(&mut self, dest: &Place) {
        self.released_parts
            .retain(|(part, _)| !store_fills(dest, part));
    }

    /// The least released part the use of `place` reaches as `reach`.
    fn released_part_reached(&self, place: &Place, reach: Reach) -> Option<&(Place, Departure)> {
        (self.released_parts.iter())
            .filter(|(part, _)| reach.meets(place, part))
            .min_by_key(|(_, departure)| *departure)
    }
}

/// How a statement or terminator touches a local the analysis tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Touch {
    Read,
    Release,
    /// A second move of the local in the statement that first moved it.
    Move,
    /// A move of a place under the local, which no pass may write: a move
    /// hands on a whole local's reference.
    ProjectedMove,
    /// A moved end some path reaches holding the local unmoved.
    UnmovedEnd,
}

/// What one statement or terminator does to the locals it mentions, in the
/// order the analysis applies it: uses are checked, then moves, releases
/// and ends take effect, then re-bindings clear them.
#[derive(Debug, Default)]
struct Effect {
    uses: Vec<Use>,
    moves: Vec<Local>,
    /// The whole locals a `DecRef` or `Dealloc` gives up.
    releases: Vec<Local>,
    /// The places under a local a `DecRef` or `Dealloc` gives up.
    part_releases: Vec<Place>,
    /// The places under a local the statement stores into.
    part_stores: Vec<Place>,
    /// The whole locals whose storage ends, for any cause.
    ends: Vec<Local>,
    rebinds: Vec<Local>,
    /// The locals whose storage starts, holding nothing yet.
    starts: Vec<Local>,
    projected_moves: Vec<Place>,
    /// The locals a moved end ends.
    moved_ends: Vec<Local>,
}

/// Whether a store into `dest` fills the place `part` under a local: it
/// writes `part` or a place above it, or re-binds a local `part` indexes by,
/// which makes `part` name another element.
fn store_fills(dest: &Place, part: &Place) -> bool {
    let names_another = dest.projection.is_empty() && part.index_locals().any(|l| l == dest.local);
    dest.covers(part) || names_another
}

/// How much of the value at a place a use reaches, measured against the
/// places under its local that a release gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// The value at the place, everything under it and everything above
    /// it: a read or a release of `x.f` meets a released `x.f`, a released
    /// `x.f.g`, and a read of `x` meets a released `x.f`, since copying or
    /// moving a value reads every field it holds.
    Overlapping,
    /// Only the places strictly above it, which a store into it passes
    /// through: a store into `x.f.g` meets a released `x.f`, never `x.f.g`.
    Above,
}

impl Reach {
    /// Whether a use of `place` reaching as `self` meets the released `part`.
    fn meets(self, place: &Place, part: &Place) -> bool {
        let leads = |shorter: &Place, longer: &Place| {
            shorter.local == longer.local && longer.projection.starts_with(&shorter.projection)
        };
        match self {
            Reach::Overlapping => {
                leads(place, part) || leads(part, place) || goes_on_from_alias(place, part)
            }
            Reach::Above => part.projection.len() < place.projection.len() && leads(part, place),
        }
    }
}

/// Whether `place` goes on, strictly below, from a place that may be `part`:
/// each step the same, or an index beside an index, since two index locals
/// may hold the same number. A read of `x[j].f` after `decref x[i]` may read
/// through the block the release gave up, while a read of `x[j]` itself is
/// one the store of `x[i]` makes beside its target.
fn goes_on_from_alias(place: &Place, part: &Place) -> bool {
    let may_be_same = |a: &PlaceElem, b: &PlaceElem| {
        a == b || matches!((a, b), (PlaceElem::Index(..), PlaceElem::Index(..)))
    };
    place.local == part.local
        && part.projection.len() < place.projection.len()
        && (part.projection.iter())
            .zip(&place.projection)
            .all(|(a, b)| may_be_same(a, b))
}

/// One mention of a place: how the statement touches its local, and how much
/// of the value at it the mention reaches.
#[derive(Debug)]
struct Use {
    place: Place,
    touch: Touch,
    reach: Reach,
}

impl Effect {
    fn read_place(&mut self, place: &Place) {
        self.mention(place, Touch::Read, Reach::Overlapping);
    }

    fn release_place(&mut self, place: &Place) {
        self.mention(place, Touch::Release, Reach::Overlapping);
    }

    fn store_under(&mut self, place: &Place) {
        self.mention(place, Touch::Read, Reach::Above);
        self.part_stores.push(place.clone());
    }

    fn mention(&mut self, place: &Place, touch: Touch, reach: Reach) {
        let place_use = Use {
            place: place.clone(),
            touch,
            reach,
        };
        self.uses.push(place_use);
        self.read_index_locals(place);
    }

    /// Whether a store or a re-binding of this effect fills `part`.
    fn fills(&self, part: &Place) -> bool {
        let wholes = self.rebinds.iter().chain(&self.starts);
        wholes
            .map(|&local| Place::new(local))
            .any(|dest| store_fills(&dest, part))
            || self.part_stores.iter().any(|dest| store_fills(dest, part))
    }

    fn read_index_locals(&mut self, place: &Place) {
        self.uses.extend(place.index_locals().map(|local| Use {
            place: Place::new(local),
            touch: Touch::Read,
            reach: Reach::Overlapping,
        }));
    }
}

impl Visitor for Effect {
    fn visit_operand(&mut self, operand: &Operand, _location: BasicBlock) {
        match operand {
            Operand::Move(place) => {
                self.read_place(place);
                if place.projection.is_empty() {
                    self.moves.push(place.local);
                } else {
                    self.projected_moves.push(place.clone());
                }
            }
            Operand::Copy(place) => self.read_place(place),
            Operand::Constant(_) | Operand::Function(_) => {}
        }
    }

    /// Reached for a place an rvalue or a terminator names outside an
    /// operand, and for a destination: writing a whole local re-binds it,
    /// writing under one reads it and fills what it writes.
    fn visit_place(&mut self, place: &Place, context: PlaceContext, _location: BasicBlock) {
        match context {
            PlaceContext::MutatingUse if place.projection.is_empty() => {
                self.rebinds.push(place.local)
            }
            PlaceContext::MutatingUse => self.store_under(place),
            PlaceContext::NonMutatingUse => self.read_place(place),
            PlaceContext::StorageLive => self.starts.push(place.local),
            PlaceContext::StorageDead => {}
        }
    }
}

/// What `kind`, a statement of block `here`, does to the locals it mentions.
fn statement_effect(body: &Body, kind: &StatementKind, here: BasicBlock) -> Effect {
    let mut effect = Effect::default();
    match kind {
        StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
            effect.visit_rvalue(rvalue, here);
            effect.visit_place(dest, PlaceContext::MutatingUse, here);
        }
        StatementKind::StorageLive(place) => effect.starts.push(place.local),
        StatementKind::IncRef(place) => effect.read_place(place),
        StatementKind::ReadHeader(read) => effect.read_place(&read.collection),
        StatementKind::DecRef(place) | StatementKind::Dealloc(place) => {
            effect.release_place(place);
            if place.projection.is_empty() {
                effect.releases.push(place.local);
            } else {
                effect.part_releases.push(place.clone());
            }
        }
        StatementKind::StorageDead(place, cause) if place.projection.is_empty() => {
            if *cause == EndCause::Moved {
                effect.moved_ends.push(place.local);
            }
            effect.ends.push(place.local);
        }
        StatementKind::StorageDead(_, _) | StatementKind::Nop => {}
    }
    credit_payload_moves(body, &mut effect);
    effect
}

/// Counts each projected move in `effect` of the payload of an optional
/// held as its payload's own pointer as a move of the optional: that
/// payload is the optional's only reference, so moving it hands the
/// optional's on, in an assignment or a call alike.
fn credit_payload_moves(body: &Body, effect: &mut Effect) {
    let (whole, projected) = (effect.projected_moves.drain(..))
        .partition(|place| is_nullable_pointer_payload(place, body));
    effect.projected_moves = projected;
    effect
        .moves
        .extend(whole.into_iter().map(|place: Place| place.local));
}

/// What the terminator of `block` does to the locals it mentions; a return
/// reads the return slot.
fn terminator_effect(body: &Body, block: usize) -> Effect {
    let mut effect = Effect::default();
    if let Some(terminator) = &body.basic_blocks[block].terminator {
        effect.visit_terminator(BasicBlock(block), terminator);
        if matches!(terminator.kind, TerminatorKind::Return) {
            effect.read_place(&Place::new(Local(0)));
        }
    }
    credit_payload_moves(body, &mut effect);
    effect
}

/// Counts a projected move in `effect`, the effect of `kind`, as no move at
/// all when it is a take: `kind` moves a payload out of a box or an enum its
/// local holds, and `next`, the statement after it, writes `None` into the
/// hole the move leaves ([`filled_take`]). The local holds a whole value
/// again before anything else can read it, and holds nothing the move handed
/// on.
fn credit_take(body: &Body, kind: &StatementKind, next: Option<&Statement>, effect: &mut Effect) {
    let taken = next.and_then(|next| filled_take(body, kind, &next.kind));
    if let Some(taken) = taken {
        effect.projected_moves.retain(|place| place != taken);
    }
}

/// Every effect of `block`, each at its site, the terminator last.
fn block_effects(body: &Body, block: usize) -> Vec<(Site, Effect)> {
    let statements = &body.basic_blocks[block].statements;
    let mut effects = statement_effects(body, block);
    credit_retained_releases(statements, &mut effects);
    effects.push((
        Site {
            block,
            statement: None,
        },
        terminator_effect(body, block),
    ));
    effects
}

/// The effect of each statement of `block`, at its site.
fn statement_effects(body: &Body, block: usize) -> Vec<(Site, Effect)> {
    let statements = &body.basic_blocks[block].statements;
    statements
        .iter()
        .enumerate()
        .map(|(index, statement)| {
            let site = Site {
                block,
                statement: Some(index),
            };
            let mut effect = statement_effect(body, &statement.kind, BasicBlock(block));
            credit_take(
                body,
                &statement.kind,
                statements.get(index + 1),
                &mut effect,
            );
            (site, effect)
        })
        .collect()
}

/// Counts a release of a place under a local as no release at all when a
/// retain of that same place comes before it in the block, with no store
/// filling the place between: the pair leaves the count where it was, and
/// the place still holds the reference it held. Reference counting writes
/// the pair for a store of a place into itself, `x.f = x.f`, retaining the
/// value it copies before releasing the one it replaces, so the store copies
/// a value the release did not free. A `Dealloc` frees whatever the count
/// says, so a retain never answers for one.
fn credit_retained_releases(statements: &[Statement], effects: &mut [(Site, Effect)]) {
    let mut retained: Vec<&Place> = Vec::new();
    for (statement, (_, effect)) in statements.iter().zip(effects.iter_mut()) {
        match &statement.kind {
            StatementKind::IncRef(place) if !place.projection.is_empty() => retained.push(place),
            StatementKind::DecRef(place) => {
                if let Some(at) = retained.iter().position(|held| *held == place) {
                    retained.swap_remove(at);
                    effect.part_releases.retain(|part| part != place);
                }
            }
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::IncRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::ReadHeader(_)
            | StatementKind::Nop => {}
        }
        retained.retain(|held| !effect.fills(held));
    }
}

/// A use of a local that gave its value up, found while applying an
/// effect.
struct Finding {
    local: Local,
    departed: Departure,
    /// The place under `local` whose release `departed` is, when the
    /// release gave up a part of the local rather than the whole.
    part: Option<Place>,
    used_at: Site,
    touch: Touch,
}

impl Finding {
    /// A finding about a move at `site` alone: a second move of `local` in
    /// the statement moving it, a move through a projection, or an end
    /// written as moved.
    fn here(local: Local, site: Site, touch: Touch) -> Finding {
        let departed = Departure {
            site,
            how: Leaving::Moved,
        };
        Finding {
            local,
            departed,
            part: None,
            used_at: site,
            touch,
        }
    }

    /// What the use of `local` comes after, in a sentence's words.
    fn departure_text(&self) -> String {
        match &self.part {
            Some(part) => format!("the release of `{part}` at {}", self.departed.site),
            None => self.departed.to_string(),
        }
    }
}

/// Apply `effect` at `site` to `state`, handing each use of a local that
/// gave its value up to `found`.
fn apply(effect: &Effect, site: Site, state: &mut Departed, found: &mut impl FnMut(Finding)) {
    report_uses(effect, site, state, found);
    take_departures(effect, site, state, found);
    for local in &effect.starts {
        state.departures[local.0] = None;
        state.held[local.0] = false;
        state.fill_parts(&Place::new(*local));
    }
    for local in &effect.rebinds {
        state.departures[local.0] = None;
        state.held[local.0] = true;
        state.fill_parts(&Place::new(*local));
    }
    for dest in &effect.part_stores {
        state.fill_parts(dest);
    }
}

/// Hand `found` every use `effect` makes at `site` that `state` refuses.
fn report_uses(effect: &Effect, site: Site, state: &Departed, found: &mut impl FnMut(Finding)) {
    for place in &effect.projected_moves {
        found(Finding::here(place.local, site, Touch::ProjectedMove));
    }
    for &local in &effect.moved_ends {
        if state.held[local.0] {
            found(Finding::here(local, site, Touch::UnmovedEnd));
        }
    }
    for place_use in &effect.uses {
        let local = place_use.place.local;
        let finding = |departed, part| Finding {
            local,
            departed,
            part,
            used_at: site,
            touch: place_use.touch,
        };
        if let Some(departed) = state.departures[local.0] {
            found(finding(departed, None));
        } else if let Some((part, departed)) =
            state.released_part_reached(&place_use.place, place_use.reach)
        {
            found(finding(*departed, Some(part.clone())));
        }
    }
}

/// Record in `state` every local `effect` moves, releases or ends at
/// `site`, handing `found` a local it moves twice.
fn take_departures(
    effect: &Effect,
    site: Site,
    state: &mut Departed,
    found: &mut impl FnMut(Finding),
) {
    for (index, &local) in effect.moves.iter().enumerate() {
        if effect.moves[..index].contains(&local) {
            found(Finding::here(local, site, Touch::Move));
        }
        state.depart(local, site, Leaving::Moved);
        state.held[local.0] = false;
    }
    for &local in &effect.releases {
        state.depart(local, site, Leaving::Released);
    }
    for part in &effect.part_releases {
        state.release_part(part, site);
    }
    for &local in &effect.ends {
        state.depart(local, site, Leaving::Ended);
    }
}

/// Merge `from` into `into`, keeping the least departure of each local and
/// every local some path holds; whether `into` changed.
fn join(into: &mut Departed, from: &Departed) -> bool {
    let mut changed = false;
    for (entry, departure) in into.departures.iter_mut().zip(&from.departures) {
        let Some(departure) = departure else {
            continue;
        };
        if entry.is_none_or(|current| *departure < current) {
            *entry = Some(*departure);
            changed = true;
        }
    }
    for (held, from_held) in into.held.iter_mut().zip(&from.held) {
        changed |= *from_held && !*held;
        *held |= *from_held;
    }
    for (part, departure) in &from.released_parts {
        match into
            .released_parts
            .iter_mut()
            .find(|(held, _)| held == part)
        {
            Some((_, current)) if *departure < *current => *current = *departure,
            Some(_) => continue,
            None => into.released_parts.push((part.clone(), *departure)),
        }
        changed = true;
    }
    changed
}

/// The control flow the analysis walks: each block's successors, and the
/// blocks the entry reaches in reverse postorder.
struct Flow {
    successors: Vec<Vec<usize>>,
    /// Each block's position in reverse postorder; `usize::MAX` when the
    /// entry does not reach it.
    order: Vec<usize>,
}

impl Flow {
    fn of(body: &Body) -> Flow {
        let blocks = body.basic_blocks.len();
        let successors: Vec<Vec<usize>> = (0..blocks)
            .map(|block| successors_of(body, block))
            .collect();
        let mut postorder = Vec::with_capacity(blocks);
        let mut visited = vec![false; blocks];
        let mut stack = vec![(0usize, 0usize)];
        visited[0] = true;
        while let Some((block, next)) = stack.pop() {
            match successors[block].get(next) {
                Some(&successor) => {
                    stack.push((block, next + 1));
                    if !visited[successor] {
                        visited[successor] = true;
                        stack.push((successor, 0));
                    }
                }
                None => postorder.push(block),
            }
        }
        let mut order = vec![usize::MAX; blocks];
        for (position, block) in postorder.into_iter().rev().enumerate() {
            order[block] = position;
        }
        Flow { successors, order }
    }
}

/// The locals gone at one point, kept apart by the values the drop flags
/// hold along the paths reaching it.
type FlowState = Partitioned<Departed>;

/// Apply the effects of `block`, each at its site, to `state`, handing each
/// finding to `found`; a write to a drop flag moves each set of paths to the
/// flag's new value.
fn run_block(
    body: &Body,
    flags: &DropFlags,
    effects: &[(Site, Effect)],
    state: &mut FlowState,
    found: &mut impl FnMut(Finding),
) {
    for (site, effect) in effects {
        for departed in state.states_mut() {
            apply(effect, *site, departed, found);
        }
        let statement =
            (site.statement).and_then(|index| body.basic_blocks[site.block].statements.get(index));
        if let Some((flag, value)) = statement.and_then(|s| flags.write_of(&s.kind)) {
            state.write(flag, value, join);
        }
    }
}

/// The locals gone on entry to every block reachable from the entry block.
fn entry_states(
    body: &Body,
    flags: &DropFlags,
    effects: &[Vec<(Site, Effect)>],
    flow: &Flow,
) -> Vec<Option<FlowState>> {
    let blocks = body.basic_blocks.len();
    let mut entries: Vec<Option<FlowState>> = vec![None; blocks];
    entries[0] = Some(Partitioned::single(
        flags.on_entry(),
        Departed::at_entry(body.local_decls.len()),
    ));
    let mut queued = vec![false; blocks];
    let mut work = BinaryHeap::from([Reverse((flow.order[0], 0usize))]);
    queued[0] = true;
    while let Some(Reverse((_, block))) = work.pop() {
        queued[block] = false;
        let mut state = entries[block]
            .clone()
            .unwrap_or_else(Partitioned::unreached);
        run_block(body, flags, &effects[block], &mut state, &mut |_| {});
        for &successor in &flow.successors[block] {
            let arriving = match &body.basic_blocks[block].terminator {
                Some(terminator) => state.along_edge(flags, &terminator.kind, successor),
                None => state.clone(),
            };
            let changed = match &mut entries[successor] {
                Some(entry) => entry.join(&arriving, join),
                slot @ None => {
                    *slot = Some(arriving);
                    true
                }
            };
            if changed && !queued[successor] {
                queued[successor] = true;
                work.push(Reverse((flow.order[successor], successor)));
            }
        }
    }
    entries
}

fn successors_of(body: &Body, block: usize) -> Vec<usize> {
    let terminator = body.basic_blocks[block].terminator.as_ref();
    let successors = terminator.map(|terminator| terminator.successors());
    let successors = successors.unwrap_or_default().into_iter();
    successors
        .map(|successor| successor.0)
        .filter(|successor| *successor < body.basic_blocks.len())
        .collect()
}

/// Every read or release of a local on some path after a `move`, a release
/// or the end of its storage and before a re-binding, one finding for each
/// departure and local, and every move of a place under a local.
pub fn verify_departed_locals(body: &Body) -> Vec<VerificationViolation> {
    if body.is_gpu() || body.basic_blocks.is_empty() {
        return Vec::new();
    }
    let effects: Vec<_> = (0..body.basic_blocks.len())
        .map(|block| block_effects(body, block))
        .collect();
    let flow = Flow::of(body);
    let flags = DropFlags::of(body);
    let mut reported = HashSet::new();
    let mut violations = Vec::new();
    let entries = entry_states(body, &flags, &effects, &flow);
    for (block, entry) in entries.into_iter().enumerate() {
        let Some(mut state) = entry else {
            continue;
        };
        run_block(body, &flags, &effects[block], &mut state, &mut |finding| {
            if reported.insert((finding.local, finding.departed, finding.touch)) {
                violations.push(violation_of(body, &finding));
            }
        });
    }
    violations
}

fn violation_of(body: &Body, finding: &Finding) -> VerificationViolation {
    let message = match finding.touch {
        Touch::UnmovedEnd => format!(
            "ended as moved at {}, where some path holds it bound and not moved since, so \
             nothing releases the reference it holds",
            finding.used_at
        ),
        Touch::ProjectedMove => format!(
            "moved through a projection at {}; a `move` hands on the reference of a whole \
             local, never of a place under one",
            finding.used_at
        ),
        Touch::Read | Touch::Release | Touch::Move => {
            let verb = match finding.touch {
                Touch::Read => "read",
                Touch::Release => "released",
                Touch::Move | Touch::ProjectedMove | Touch::UnmovedEnd => "moved again",
            };
            format!(
                "{verb} at {} after {}, with no re-binding between on some path",
                finding.used_at,
                finding.departure_text()
            )
        }
    };
    VerificationViolation {
        local: finding.local,
        local_name: local_display_name(body, finding.local),
        message,
    }
}
