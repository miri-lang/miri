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
//! A forward may-dataflow over every host body: a local is gone at a point
//! when some path into the point moves, releases or ends it and no later
//! statement on that path re-binds it.
//!
//! | MIR event | Effect |
//! |---|---|
//! | `Move(x)` of a whole local, in any operand position | `x` moved, after the statement's reads are checked |
//! | `DecRef(x)`, `Dealloc(x)` of the whole local | `x` released, after the statement's reads are checked |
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
    BasicBlock, Body, EndCause, Local, Operand, Place, Statement, StatementKind, TerminatorKind,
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
}

impl Departed {
    /// Every local held and none gone: the state at the body's entry.
    fn at_entry(locals: usize) -> Departed {
        Departed {
            departures: vec![None; locals],
            held: vec![true; locals],
        }
    }

    /// Record that `local` left as `how` at `site`, unless it already left
    /// earlier on this path.
    fn depart(&mut self, local: Local, site: Site, how: Leaving) {
        self.departures[local.0].get_or_insert(Departure { site, how });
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
    uses: Vec<(Local, Touch)>,
    moves: Vec<Local>,
    /// The whole locals a `DecRef` or `Dealloc` gives up.
    releases: Vec<Local>,
    /// The whole locals whose storage ends, for any cause.
    ends: Vec<Local>,
    rebinds: Vec<Local>,
    /// The locals whose storage starts, holding nothing yet.
    starts: Vec<Local>,
    projected_moves: Vec<Place>,
    /// The locals a moved end ends.
    moved_ends: Vec<Local>,
}

impl Effect {
    fn read_place(&mut self, place: &Place) {
        self.uses.push((place.local, Touch::Read));
        self.read_index_locals(place);
    }

    fn release_place(&mut self, place: &Place) {
        self.uses.push((place.local, Touch::Release));
        self.read_index_locals(place);
    }

    fn read_index_locals(&mut self, place: &Place) {
        self.uses
            .extend(place.index_locals().map(|local| (local, Touch::Read)));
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
    /// writing under one reads it.
    fn visit_place(&mut self, place: &Place, context: PlaceContext, _location: BasicBlock) {
        match context {
            PlaceContext::MutatingUse if place.projection.is_empty() => {
                self.rebinds.push(place.local)
            }
            PlaceContext::MutatingUse | PlaceContext::NonMutatingUse => self.read_place(place),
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
            effect.uses.push((Local(0), Touch::Read));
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
        .chain(std::iter::once((
            Site {
                block,
                statement: None,
            },
            terminator_effect(body, block),
        )))
        .collect()
}

/// A use of a local that gave its value up, found while applying an
/// effect.
struct Finding {
    local: Local,
    departed: Departure,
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
            used_at: site,
            touch,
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
    }
    for local in &effect.rebinds {
        state.departures[local.0] = None;
        state.held[local.0] = true;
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
    for &(local, touch) in &effect.uses {
        if let Some(departed) = state.departures[local.0] {
            found(Finding {
                local,
                departed,
                used_at: site,
                touch,
            });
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
pub fn verify_moved_out(body: &Body) -> Vec<VerificationViolation> {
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
                finding.used_at, finding.departed
            )
        }
    };
    VerificationViolation {
        local: finding.local,
        local_name: local_display_name(body, finding.local),
        message,
    }
}
