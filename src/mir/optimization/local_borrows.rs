// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Borrowed locals: a managed value read out of a place the body owns or is
//! lent takes no reference while nothing can change or release that place.
//!
//! A local `l = copy p`, where `p` is reached from a root `r` — a local the
//! body owns, or a parameter — through value steps — an element of a list or
//! an array, a field of a struct, a tuple or an optional, an enum's payload —
//! and class fields, reads a value `r` holds. While `r` and everything on the
//! way stays as it was, `r`'s reference keeps that value alive, so `l` can
//! borrow it the way a body borrows a parameter: no retain when it is read, no
//! release when its storage ends. RC insertion funds every way a borrowed value
//! escapes: a copy into a store, a return, an aggregate or a capture is
//! retained, a move out of it is retained, and an owned argument is funded. So
//! what has to be proved is only that the owner outlives the borrow.
//!
//! `l` borrows when all of these hold:
//!
//! - **It reads.** `l` is a managed local the body owns, every definition of it
//!   is a copy RC insertion would retain — of a projected place, or, for a
//!   temporary the compiler made whose type may run a drop hook or that
//!   holds a collection, of a whole local, the way a match names its subject
//!   and a loop the list it walks, or, for a binding the program
//!   wrote of such a type, of a whole candidate that itself borrows (`let z
//!   = y` of a `y` bound to `l[0]`) or of an entry a collection lends (`let
//!   v = m[k]`), whose owners it shares; beside such a
//!   copy, a temporary the compiler made whose type may run a drop hook may
//!   also be given the absent value, which holds no reference (`look(t if c
//!   else None)`) — it holds no device buffer, and it is never rebound,
//!   released by hand, handed to a runtime entry point that keeps it, written
//!   through, passed `out`, or handed by `move` to a position its callee owns:
//!   a move gives the callee the caller's own reference, which a borrow does
//!   not hold.
//! - **It is never asked whether it is shared**, unless its type is a reference
//!   by design — a class, a trait only classes implement, or an optional of
//!   one laid out as its payload's own pointer. A borrowed value's
//!   count is its owner's, so a copy-on-write check on it would answer "not
//!   shared" and write into the owner's element. Every write through `l`, every
//!   uniqueness check on it and every move of it into a call is refused, and so
//!   is every hand-off to a callee, except a whole `l` of a type a write copies
//!   (`type_facts::unsharing`) lent to a function of the program, or to a method
//!   past its receiver: a body writing such a parameter binds a copy of it on
//!   entry (`lowering::written_parameters`), which takes a reference of its
//!   own, so the write copies. A value held as its bytes that holds a resource
//!   is lent the same way to a function value and to a virtual method past its
//!   receiver, and handed on by a copy the call funds: no body of the program
//!   writes what it is lent, and a reference of `l`'s own would be a second
//!   holder of the resource. A method's receiver gets no such copy — a write
//!   through it relies on the caller's copy-on-write, or checks that it arrived
//!   unique (`RECEIVER_UNIQUE`), which a borrowed count would answer yes to.
//!   A call to a quiet function or method of the program (`CallFlags::quiet`)
//!   may be lent `l` by copy at any position, the receiver included: a quiet
//!   callee writes no parameter, so it only reads what it is lent.
//! - **Its root holds a reference.** The root is a counted local the body owns,
//!   or a parameter — lent, taken over, or the receiver — but never an `out`
//!   parameter, a capture or a local whose address is taken; every step from
//!   it to `p` is a value step or a field of a class instance, never a
//!   dereference.
//! - **Its root is not touched while it borrows.** On every path from a
//!   definition of `l` to the end of `l`'s storage, the root is only read
//!   through a projection, or lent by copy to a runtime entry point that only
//!   reads it or to a quiet function or method of the program, or lent by copy
//!   a value read out of it held as a word with no count (`a.val`), which
//!   reaches nothing it holds: never written, moved,
//!   copied whole, passed owned or `out`, released, or ended — though the end
//!   of a lent parameter's binding leaves its caller's reference in place. A
//!   borrow read out of another borrowed local inherits that local's root, so
//!   its root's root must stay as well; the end of the borrowed local's own
//!   storage releases nothing and is no change, since its root's root still
//!   holds what both read (an arm's binding read out of the binding of the
//!   alternative that matched, whose scope ends first). The range runs to the last read of the borrow or of any borrow
//!   read out of it, except for a temporary naming a value whose release may
//!   run a drop hook, whose range runs to its own last read: a match subject
//!   borrows its place up to a write to it, and a payload binding read past
//!   the write takes a reference of its own, so the hook runs at the write.
//!   A path that reaches the end of the body before `l`'s storage ends
//!   is refused. A write into an owner beside every place read out of it on
//!   the way to `l` — parting from each at a field of a struct, a tuple or a
//!   class instance, which keep each field in a slot of its own — leaves
//!   what `l` reads where it was: `h.count = 1` while `l` reads out of
//!   `h.pack`. The value it stores still counts, and for a borrow other code
//!   may reach so does a drop hook the overwritten value may run, unless no
//!   such hook can reach what `l` reads: every owner is reached only through
//!   the places read out of it, and every class instance on the way is a
//!   resource. The hook receives only the released value and what it holds,
//!   and a resource has one owner, the chain `l` reads down, so
//!   `h.other = Token(..)` inside `match h.pack` leaves the subject
//!   borrowing. A call handed owners only by copy, each at a place beside
//!   every place read out of it, and storing its result into none, reaches
//!   them only through those places, so under the same condition it leaves
//!   `l` standing: the copy-on-write check, the copy and the store of
//!   `h.toks[0] = Token(..)`. So does the release of a value no owner roots,
//!   such as the token `h.toks.remove_at(0)` hands back, since its hook too
//!   receives only that value. A class instance that is no resource may be
//!   held by the released value as well, and the hook can write through it.
//!   Asking whether an owner, or a struct inside it, is shared reads only
//!   that value's own count, and a copy built out of a place's own fields
//!   and written straight back into it — how a write copies each shared
//!   struct or tuple on its path first, the owner whole or a field path
//!   into it — leaves every field value where it was, the copy holding its
//!   own reference to each: neither changes what `l` reads inside the
//!   place, so `p.n = 4` inside `match p.pack` on a struct local, and
//!   `o.inner.n = 4` inside `match o.inner.pack`, are judged by the store
//!   alone.
//!   An enum's or
//!   an optional's payload fields may share a slot, so a write parting from
//!   the read there is a change.
//! - **Nothing that may release a value another name holds runs while it
//!   borrows, when other code may reach what it reads.** A value held behind a
//!   class field is reached by every holder of the instance, and a value read
//!   out of a parameter by its caller and whatever else the caller lent the
//!   parameter to, so a method can clear the field, or empty the list, without
//!   naming the root. A lent parameter's whole value is not: the caller holds
//!   it for the whole call, as it does the parameter the body reads after any
//!   call ([`reads_out_of_a_parameter`]). Such a
//!   borrow — and every borrow read out of one — is refused when its range
//!   holds an operation `analysis::heap_effects` finds loud: a store through a
//!   class field or into a shared root, a release that may run a drop hook, a
//!   virtual call, a closure call, a loud runtime call, or a call to a function
//!   of the program not stamped quiet (`CallFlags::quiet`). That rule ignores
//!   which value an operation touches, so an alias of the root changes nothing.
//!   A value only the root's own value holds is reached by nothing else: any
//!   other holder of it holds its own reference and copies before writing.
//!   Where every owner is held by the body alone and every instance on the way
//!   is a resource, one holder each, a release beside the read (the end of a
//!   local, a local rebound whole) runs a hook that receives only what it
//!   releases, and a call reaches only what it is handed: one handed nothing
//!   that leads back to an owner ([`super::linked_locals`]) — the borrow
//!   itself, a value read out of it, a word, a place beside the read, a local
//!   no operation ties to an owner — leaves the borrow standing. A second
//!   name for an owner (`let box = o.box`, then `refill(box)` past `let h =
//!   o.box.h`) ends it, whatever else the call is handed. On the same terms
//!   a store through any other name, and a call whose overwritten slots are
//!   known, leave the borrow standing when the types tell each slot they
//!   overwrite from every slot it is read through
//!   ([`Watch::is_off_read_path`]): a method replaces `self.held` while it
//!   reads `s.node` out of the shelf it is lent.
//! - **An entry a collection lends is no owner on its own.** A runtime getter
//!   that hands back an entry as a borrow
//!   ([`crate::runtime_effects::RuntimeEffect::hands_back_a_borrow`], `m[k]`
//!   on a map) leaves the local it defines holding no reference: the
//!   collection's keeps the entry alive. A borrow read out of such a local
//!   counts the locals holding the collection among its owners — rebinding,
//!   emptying or releasing the map ends it — and is reached by other code,
//!   since whatever else holds the collection can replace it.

use crate::ast::literal::Literal;
use crate::ast::types::{BuiltinCollectionKind, Type, TypeKind};
use crate::mir::analysis::constant_locals::ConstantLocals;
use crate::mir::analysis::header_reach::runs_program_code;
use crate::mir::analysis::heap_effects::{
    borrowed_entries, call_flags, holds_fields_apart, BodyNoise, Phase,
};
use crate::mir::facts::OwnershipFacts;
use crate::mir::optimization::linked_locals::LinkedLocals;
use crate::mir::optimization::rc_insertion::{
    place_declared_type, place_types, RcContext, RcInsertion,
};
use crate::mir::option_layout::{is_nullable_pointer_optional, OptionalLayers};
use crate::mir::place::PlaceContext;
use crate::mir::place_type::PlaceTypes;
use crate::mir::terminator::{arg_mode, ArgMode, Terminator, TerminatorKind};
use crate::mir::type_facts::unsharing::{
    is_copied_on_entry, is_resource_held_as_bytes, rebuilt_place,
};
use crate::mir::type_facts::DropHookReach;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, Body, Local, Operand, Place, PlaceElem, Rvalue, Statement,
    StatementKind,
};
use crate::type_checker::context::{class_is_or_extends, TypeDefinition};
use crate::type_checker::copy_judgement::copy_shares_elements;
use crate::type_checker::reference_sharing::{sharing, Sharing};
use crate::type_checker::utils::ResourceTypes;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A statement's position: its block and its index in the block.
type Site = (usize, usize);

/// Every read a candidate local is defined by, with the place it reads.
type Reads = HashMap<Local, Vec<(Site, Place)>>;

/// Each local holding an entry a collection lends, with the place of every
/// collection it may come from.
type Entries = HashMap<Local, Vec<Place>>;

/// The locals of `body` that borrow, each with every local whose value keeps
/// what it holds alive; see the module documentation.
pub(super) fn infer_local_borrows(
    body: &Body,
    ownership: &OwnershipFacts,
    ctx: &RcContext,
    managed_locals: &HashSet<Local>,
) -> HashMap<Local, Vec<Local>> {
    let hooks = DropHookReach::new(definitions(ctx), &body.resource_types);
    let entries = entry_collections(body);
    let mut reads = borrowing_reads(body, ctx, managed_locals, (&hooks, &entries));
    reads.retain(|&local, _| is_plain_value(body, local));
    let refused = refused_locals(body, ctx, &reads, &hooks);
    reads.retain(|&local, sources| {
        if refused.contains(&local) {
            return false;
        }
        let keeps_its_header = is_collection_alias(body, local)
            && !is_resource_alias(body, local, &hooks)
            && calls_the_program_while_held(body, local, sources.iter().map(|(site, _)| *site));
        !keeps_its_header
    });
    let exposed_sites = retain_rooted_reads(body, ctx, managed_locals, &mut reads);
    let types = place_types(ctx);
    let other_code = (!exposed_sites.is_empty() || !entries.is_empty()).then(|| OtherCode {
        noise: BodyNoise::of(body, ownership, Phase::Lowered, &hooks),
        body,
        types: &types,
        links: RefCell::new(HashMap::new()),
    });
    let aliases = (reads.keys().copied())
        .filter(|&local| is_resource_alias(body, local, &hooks))
        .collect();
    let constants = ConstantLocals::of(body);
    let mut settled = Settled {
        body,
        ownership,
        types: &types,
        constants: &constants,
        reads: &reads,
        aliases: &aliases,
        exposed_sites: &exposed_sites,
        entries: &entries,
        other_code: other_code.as_ref(),
        decided: HashMap::new(),
        decided_order: Vec::new(),
        deciding: HashMap::new(),
        owners: HashMap::new(),
        exposed: HashSet::new(),
    };
    let mut candidates: Vec<Local> = reads.keys().copied().collect();
    candidates.sort_unstable_by_key(|local| local.0);
    for local in candidates {
        settled.borrows(local);
    }
    settled.owners
}

/// Keeps the reads in `reads` whose candidate reads, from a root that holds a
/// reference, through steps a borrow can rely on, dropping every candidate
/// with a read that does not. Returns the sites of the reads other code may
/// reach: through a class field, or out of a parameter
/// ([`reads_out_of_a_parameter`]).
fn retain_rooted_reads(
    body: &Body,
    ctx: &RcContext,
    managed_locals: &HashSet<Local>,
    reads: &mut Reads,
) -> HashSet<Site> {
    let roots: HashSet<Local> = reads
        .values()
        .flatten()
        .map(|(_, source)| source.local)
        .collect();
    let address_taken: HashSet<Local> = (crate::mir::analysis::traversal::address_taken(body))
        .into_iter()
        .filter(|local| roots.contains(local))
        .collect();
    let mut exposed_sites = HashSet::new();
    reads.retain(|&local, sources| {
        sources.iter().all(|(site, source)| {
            let is_root = source.local != local
                && is_root(body, source.local, managed_locals)
                && !address_taken.contains(&source.local);
            let reach = is_root
                .then(|| reach_of(source, |p| place_declared_type(p, ctx), definitions(ctx)))
                .flatten();
            if reach == Some(Reach::ThroughField) || reads_out_of_a_parameter(body, source) {
                exposed_sites.insert(*site);
            }
            reach.is_some()
        })
    });
    exposed_sites
}

/// Each local `body` holds an entry in that a call lends out of a collection
/// ([`crate::mir::lent_entry`]), with the place of every collection it reads
/// the entry from. Such a local holds no reference: the collection's does.
fn entry_collections(body: &Body) -> Entries {
    let mut entries = Entries::new();
    for (entry, collection) in borrowed_entries(body) {
        let places = entries.entry(entry).or_default();
        if let Some(place) = collection {
            if !places.contains(place) {
                places.push(place.clone());
            }
        }
    }
    entries
}

/// Decides, parents first, which candidates borrow: a candidate read out of
/// another candidate depends on whether that one borrows, since a borrowed
/// parent's own root must then stay as well.
struct Settled<'b> {
    body: &'b Body,
    ownership: &'b OwnershipFacts,
    /// The declared type of each place, which says whether a store parts
    /// from what a borrow reads at a field of its own.
    types: &'b PlaceTypes<'b>,
    /// The locals holding one constant, which tell two elements apart.
    constants: &'b ConstantLocals,
    reads: &'b Reads,
    /// The candidates that hold a value whose release may run a drop hook
    /// as a second name for it ([`is_resource_alias`]), whose range runs to
    /// their own last read only.
    aliases: &'b HashSet<Local>,
    /// The reads other code may reach what they read through.
    exposed_sites: &'b HashSet<Site>,
    /// Each entry a runtime getter hands back as a borrow, with the
    /// collections it may come from.
    entries: &'b Entries,
    /// What ends a borrow of a value other code may reach; `None` when the
    /// body reads none.
    other_code: Option<&'b OtherCode<'b>>,
    /// Each candidate decided so far; `None` while it is being decided, so a
    /// cycle of reads through candidates is refused, but for a read of a
    /// candidate's own earlier value ([`Self::deciding`]).
    decided: HashMap<Local, Option<bool>>,
    /// The candidates in the order their decisions were made.
    decided_order: Vec<Local>,
    /// Each candidate whose reads out of its own earlier value are being
    /// decided, with the owners and exposure its other definitions found.
    deciding: HashMap<Local, (Vec<Local>, bool)>,
    /// Each candidate that borrows, with the owners of what it holds.
    owners: HashMap<Local, Vec<Local>>,
    /// The borrows other code may reach what they hold through, directly or
    /// through a borrowed parent.
    exposed: HashSet<Local>,
}

impl Settled<'_> {
    /// Whether `local`, a candidate, borrows; `None` when deciding it needs
    /// a candidate still being decided — a cycle of reads — which refuses
    /// every candidate on it.
    ///
    /// A definition reading out of the candidate's own earlier value, around
    /// a loop (`cur = cur.next`, through the match on `cur`), is decided last:
    /// that value is held by the owners the candidate's other definitions
    /// read out of, so the reads on the way take those owners as theirs
    /// ([`Self::owners_of`]). If the candidate turns out not to borrow, every
    /// candidate decided on that assumption is decided again.
    fn borrows(&mut self, local: Local) -> Option<bool> {
        if let Some(decided) = self.decided.get(&local) {
            return *decided;
        }
        let reads = self.reads;
        let (cyclic, acyclic): (Vec<_>, Vec<_>) = (reads.get(&local).into_iter().flatten())
            .partition(|(_, source)| reads_back_to(reads, source.local, local));
        if acyclic.is_empty() && !cyclic.is_empty() {
            return self.borrows_on_a_cycle(local);
        }
        self.decided.insert(local, None);
        let first_decided = self.decided_order.len();
        let mut decision = Decision {
            answer: Some(true),
            owners: Vec::new(),
            exposed: false,
        };
        for definition in acyclic {
            self.check_definition(local, definition, &mut decision);
        }
        if !cyclic.is_empty() {
            if decision.answer == Some(true) && !decision.owners.is_empty() {
                let partial = (decision.owners.clone(), decision.exposed);
                self.deciding.insert(local, partial);
                for definition in cyclic {
                    self.check_definition(local, definition, &mut decision);
                }
                self.deciding.remove(&local);
            } else {
                decision.answer = decision.answer.and(Some(false));
            }
        }
        let borrows = decision.answer == Some(true);
        if borrows {
            self.owners.insert(local, decision.owners);
            if decision.exposed {
                self.exposed.insert(local);
            }
        }
        self.decided.insert(local, Some(borrows));
        if !borrows && self.decided_order.len() > first_decided {
            self.decide_again(first_decided);
        }
        self.decided_order.push(local);
        decision.answer
    }

    /// Whether `local`, a candidate every definition of which reads, around
    /// a loop, out of its own earlier value, borrows: it is decided with the
    /// candidate on the cycle that reads out of something else too, the
    /// cycle's entry, which is decided first unless it is being decided
    /// already. Without one its reads go round the loop with nothing
    /// holding what they read.
    fn borrows_on_a_cycle(&mut self, local: Local) -> Option<bool> {
        let entry = self.cycle_entry(local);
        if let Some(entry) = entry.filter(|entry| !self.decided.contains_key(entry)) {
            self.borrows(entry);
            if let Some(decided) = self.decided.get(&local) {
                return *decided;
            }
        }
        self.decided.insert(local, None);
        let mut decision = Decision {
            answer: entry.map(|_| true),
            owners: Vec::new(),
            exposed: false,
        };
        for definition in self.reads.get(&local).into_iter().flatten() {
            self.check_definition(local, definition, &mut decision);
        }
        let borrows = decision.answer == Some(true);
        if borrows {
            self.owners.insert(local, decision.owners);
            if decision.exposed {
                self.exposed.insert(local);
            }
        }
        self.decided.insert(local, Some(borrows));
        self.decided_order.push(local);
        decision.answer
    }

    /// The candidate on a cycle of reads through `local` that also reads
    /// out of something off the cycle.
    fn cycle_entry(&self, local: Local) -> Option<Local> {
        let reads = self.reads;
        let mut pending: Vec<Local> = (reads.get(&local).into_iter().flatten())
            .map(|(_, source)| source.local)
            .collect();
        let mut seen = HashSet::new();
        while let Some(candidate) = pending.pop() {
            if candidate == local || !seen.insert(candidate) {
                continue;
            }
            let Some(sources) = reads.get(&candidate) else {
                continue;
            };
            let on_cycle = reads_back_to(reads, candidate, local);
            let reads_off_it =
                (sources.iter()).any(|(_, source)| !reads_back_to(reads, source.local, candidate));
            if on_cycle && reads_off_it {
                return Some(candidate);
            }
            pending.extend(sources.iter().map(|(_, source)| source.local));
        }
        None
    }

    /// Checks one definition of `local`, reading `source` at `site`, into
    /// `decision`: whether its owners stay over its range, and who they are.
    /// `local` is never an owner of its own: what it reads of its earlier
    /// value, its other owners hold.
    fn check_definition(
        &mut self,
        local: Local,
        (site, source): &(Site, Place),
        decision: &mut Decision,
    ) {
        if self.names_an_owner(local, source) {
            decision.answer = decision.answer.and(Some(false));
            return;
        }
        let Some(Holders {
            mut owners,
            mut read,
            exposed: parent_exposed,
            mut borrowed,
        }) = self.owners_of(source.local)
        else {
            decision.answer = None;
            return;
        };
        owners.retain(|owner| *owner != local);
        borrowed.retain(|owner| *owner != local);
        read.push(source.clone());
        let read_exposed = parent_exposed || self.exposed_sites.contains(site);
        let read_out_of = reads_out_of(self.reads, local);
        let readers = self.range_readers(local);
        let borrowing_copies = self.borrowing_copies(local, &owners);
        let receivers = self.borrowed_receivers(local, &owners);
        let watch = Watch {
            body: self.body,
            ownership: self.ownership,
            owners: &owners,
            borrowed: &borrowed,
            local,
            read: &read,
            types: self.types,
            constants: self.constants,
            other_code: self.other_code.filter(|_| read_exposed),
            read_out_of: &read_out_of,
            readers: &readers,
            borrowing_copies: &borrowing_copies,
            receivers: &receivers,
        };
        if (read_exposed && self.other_code.is_none()) || !watch.stays(*site) {
            decision.answer = decision.answer.and(Some(false));
        }
        decision.exposed |= read_exposed;
        for owner in owners {
            if !decision.owners.contains(&owner) {
                decision.owners.push(owner);
            }
        }
    }

    /// The resource aliases other than `local` that copy one of `owners`
    /// whole and borrow: a copy into one takes no reference, so it leaves the
    /// owner as it was over `local`'s range (`both(t if c else u, t if d
    /// else u)`, two views of one owner lent to one call). One still being
    /// decided is taken as not borrowing.
    fn borrowing_copies(&mut self, local: Local, owners: &[Local]) -> HashSet<Local> {
        let copies_an_owner = |reads: &Vec<(Site, Place)>| {
            (reads.iter())
                .any(|(_, source)| source.projection.is_empty() && owners.contains(&source.local))
        };
        let mut copies: Vec<Local> = (self.reads.iter())
            .filter(|&(&alias, reads)| {
                alias != local && self.aliases.contains(&alias) && copies_an_owner(reads)
            })
            .map(|(&alias, _)| alias)
            .collect();
        copies.sort_unstable_by_key(|alias| alias.0);
        (copies.into_iter())
            .filter(|&alias| self.borrows(alias) == Some(true))
            .collect()
    }

    /// The borrows other than `local` of one place inside one of `owners` that
    /// some call overwrites fields of as its receiver, each with that place
    /// (`ps[0]`, read into a temporary for `ps[0].into(ps[1].held, out ..)`).
    /// One still being decided is taken as not borrowing.
    fn borrowed_receivers(&mut self, local: Local, owners: &[Local]) -> HashMap<Local, Place> {
        let is_receiver = |alias: Local| {
            let calls = self
                .body
                .basic_blocks
                .iter()
                .filter_map(|data| data.terminator.as_ref());
            (calls.filter(|call| {
                call_flags(call)
                    .overwrites
                    .is_some_and(|fields| !fields.is_empty())
            }))
            .filter_map(called)
            .any(|call| call.args.first().and_then(Operand::bare_local) == Some(alias))
        };
        let mut receivers: Vec<(Local, Place)> = (self.reads.iter())
            .filter_map(|(&alias, reads)| match reads.as_slice() {
                [(_, source)] if alias != local && owners.contains(&source.local) => {
                    Some((alias, source.clone()))
                }
                [..] => None,
            })
            .filter(|(alias, source)| !source.projection.is_empty() && is_receiver(*alias))
            .collect();
        receivers.sort_unstable_by_key(|(alias, _)| alias.0);
        receivers.retain(|(alias, _)| self.borrows(*alias) == Some(true));
        receivers.into_iter().collect()
    }

    /// Decides again every candidate decided since `from` in
    /// [`Self::decided_order`], each decided while a candidate it reads out
    /// of was taken to borrow, which it does not.
    fn decide_again(&mut self, from: usize) {
        let undone: Vec<Local> = self.decided_order.drain(from..).collect();
        for local in &undone {
            self.decided.remove(local);
            self.owners.remove(local);
            self.exposed.remove(local);
        }
        for local in undone {
            self.borrows(local);
        }
    }

    /// Whether `local`, a binding the program wrote, copies `source` whole
    /// while that one neither borrows nor holds an entry a collection lends:
    /// it would hold a value of its own, which a copy of a whole binding
    /// never borrows. A cycle of reads is taken as not borrowing.
    fn names_an_owner(&mut self, local: Local, source: &Place) -> bool {
        let is_whole_copy = source.projection.is_empty()
            && self.body.local_decls[local.0].is_user_variable
            && !is_owner_slot_read(self.body, (local, source))
            && !self.entries.contains_key(&source.local);
        is_whole_copy
            && (!self.reads.contains_key(&source.local) || self.borrows(source.local) != Some(true))
    }

    /// The locals whose reads `local`'s range runs to: `local` and every
    /// candidate read out of it, at any depth, so a borrow ending early never
    /// hands its owners' stricter watch to a borrow read out of it. A
    /// resource alias runs only to its own last read: owning it would give
    /// the value a second holder that keeps it, and its drop hook, past a
    /// write to the place it names. A candidate read out of it and read past
    /// such a write is watched over the alias's owners as well, so it takes a
    /// reference of its own to what it reads, and the hook runs at the write.
    fn range_readers(&self, local: Local) -> HashSet<Local> {
        if self.aliases.contains(&local) {
            HashSet::from([local])
        } else {
            readers_through(self.reads, local)
        }
    }

    /// `root` and, while it is itself a borrowed read, the owners of what it
    /// reads — or, for an entry a collection lends, the locals holding that
    /// collection: every local whose change could release what a borrow out
    /// of `root` holds; with the places read out of them on the way to `root`
    /// and whether other code may reach what `root` holds. An entry is
    /// reached by whatever else holds its collection. `None` on a cycle of
    /// reads.
    fn owners_of(&mut self, root: Local) -> Option<Holders> {
        // `root`'s earlier value, read around a loop while `root` is being
        // decided: held by the owners its other definitions read out of.
        if let Some((owners, exposed)) = self.deciding.get(&root) {
            let mut holders = Holders {
                owners: vec![root],
                read: Vec::new(),
                exposed: *exposed,
                borrowed: vec![root],
            };
            holders
                .owners
                .extend(owners.iter().filter(|owner| **owner != root));
            return Some(holders);
        }
        let mut holders = Holders {
            owners: vec![root],
            read: Vec::new(),
            exposed: false,
            borrowed: Vec::new(),
        };
        if let Some(collections) = self.entries.get(&root) {
            let collections = collections.iter().filter(|place| place.local != root);
            for place in collections {
                if !holders.owners.contains(&place.local) {
                    holders.owners.push(place.local);
                }
                holders.read.push(place.clone());
            }
            holders.exposed = true;
            return Some(holders);
        }
        if !self.reads.contains_key(&root) || !self.borrows(root)? {
            return Some(holders);
        }
        holders.borrowed.push(root);
        let reads = self.reads;
        for (_, source) in reads.get(&root).into_iter().flatten() {
            let parent = self.owners_of(source.local)?;
            for owner in parent.borrowed {
                if !holders.borrowed.contains(&owner) {
                    holders.borrowed.push(owner);
                }
            }
            for owner in parent.owners {
                if !holders.owners.contains(&owner) {
                    holders.owners.push(owner);
                }
            }
            holders.read.extend(parent.read);
            holders.read.push(source.clone());
        }
        holders.exposed = self.exposed.contains(&root);
        Some(holders)
    }
}

/// The locals whose change could release what a borrow holds, with the
/// places read out of them on the way to it, and whether other code may
/// reach what it holds.
struct Holders {
    owners: Vec<Local>,
    /// Each place a read on the way copies, rooted at one of `owners`, and
    /// the place of each collection an entry on the way is lent from.
    read: Vec<Place>,
    exposed: bool,
    /// The owners that are borrows themselves: each holds no reference, so
    /// the end of its storage releases nothing ([`Watch::borrowed`]).
    borrowed: Vec<Local>,
}

/// What the definitions of one candidate decided so far.
struct Decision {
    answer: Option<bool>,
    owners: Vec<Local>,
    exposed: bool,
}

/// Whether a read out of `start` reads, through the candidates on the way,
/// out of `target`'s own value.
fn reads_back_to(reads: &Reads, start: Local, target: Local) -> bool {
    let mut pending = vec![start];
    let mut seen = HashSet::new();
    while let Some(local) = pending.pop() {
        if local == target {
            return true;
        }
        if seen.insert(local) {
            let sources = reads.get(&local).into_iter().flatten();
            pending.extend(sources.map(|(_, source)| source.local));
        }
    }
    false
}

/// `local` and every candidate read, at any depth, out of it.
fn readers_through(reads: &Reads, local: Local) -> HashSet<Local> {
    let mut readers = HashSet::from([local]);
    let mut grew = true;
    while grew {
        grew = false;
        for (&candidate, sources) in reads {
            let reads_a_reader = sources
                .iter()
                .any(|(_, source)| readers.contains(&source.local));
            if reads_a_reader && readers.insert(candidate) {
                grew = true;
            }
        }
    }
    readers
}

/// The candidates every read of which reads out of `local`.
fn reads_out_of(reads: &Reads, local: Local) -> HashSet<Local> {
    (reads.iter())
        .filter(|(&candidate, sources)| {
            candidate != local && sources.iter().all(|(_, source)| source.local == local)
        })
        .map(|(&candidate, _)| candidate)
        .collect()
}

fn definitions<'a>(ctx: &RcContext<'a>) -> &'a HashMap<String, TypeDefinition> {
    ctx.rc_classifier.definitions()
}

/// Each managed local's copies of a projected place that RC insertion would
/// retain, by the local they define: of a whole local too, for a temporary
/// naming a value whose release may run a drop hook ([`is_resource_alias`]),
/// and for a binding of such a value naming a candidate
/// ([`is_borrow_alias`]), which borrows only when that one does.
fn borrowing_reads(
    body: &Body,
    ctx: &RcContext,
    managed_locals: &HashSet<Local>,
    (hooks, entries): (&DropHookReach, &Entries),
) -> Reads {
    let copies: Vec<(Site, &Place, &Place)> = (body.basic_blocks.iter().enumerate())
        .flat_map(|(block, data)| {
            (data.statements.iter().enumerate()).filter_map(move |(index, statement)| {
                let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                    &statement.kind
                else {
                    return None;
                };
                let source = copied_place(body, rvalue)?;
                let is_counted_copy = dest.projection.is_empty()
                    && managed_locals.contains(&dest.local)
                    && RcInsertion.should_incref_source(ctx, source, dest, managed_locals);
                is_counted_copy.then_some(((block, index), dest, source))
            })
        })
        .collect();
    let mut reads = Reads::new();
    let mut grew = true;
    while grew {
        grew = false;
        for &(site, dest, source) in &copies {
            let is_read = !source.projection.is_empty()
                || is_resource_alias(body, dest.local, hooks)
                || (is_collection_alias(body, dest.local) && !is_parameter(body, source.local))
                || is_borrow_alias(body, (dest.local, source), (&reads, entries), hooks)
                || is_owner_slot_read(body, (dest.local, source));
            let is_new = !(reads.get(&dest.local))
                .is_some_and(|sites| sites.iter().any(|(s, _)| *s == site));
            if is_read && is_new {
                reads
                    .entry(dest.local)
                    .or_default()
                    .push((site, source.clone()));
                grew = true;
            }
        }
    }
    reads
}

/// Whether `local`, a binding the program wrote of a value whose release
/// may run a drop hook, copies `source`, a whole candidate or an entry a
/// collection lends: a second name for what that one reads (`let z = y` of a
/// `y` bound to `l[0]`, `let v = m[k]`). It borrows only when the candidate it
/// names does, or while the entry's collection stays, the owners of what it
/// names counted among its own.
fn is_borrow_alias(
    body: &Body,
    (local, source): (Local, &Place),
    (reads, entries): (&Reads, &Entries),
    hooks: &DropHookReach,
) -> bool {
    let decl = &body.local_decls[local.0];
    source.projection.is_empty()
        && source.local != local
        && (reads.contains_key(&source.local) || entries.contains_key(&source.local))
        && decl.is_user_variable
        && hooks.may_run_drop_hook(&decl.ty)
}

/// The place `rvalue` copies, read as it is or re-spelled at a type whose
/// value is that very pointer: an optional laid out as its payload's own
/// pointer, or a class or trait the instance it reads is seen at
/// ([`is_instance_view`]). Any other cast may build a value of its own.
fn copied_place<'r>(body: &Body, rvalue: &'r Rvalue) -> Option<&'r Place> {
    match rvalue {
        Rvalue::Use(Operand::Copy(source)) => Some(source),
        Rvalue::Cast(operand, ty) => match operand.as_ref() {
            Operand::Copy(source)
                if is_pointer_optional(body, ty) || is_instance_view(body, source, ty) =>
            {
                Some(source)
            }
            Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => {
                None
            }
        },
        Rvalue::Use(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::Ref(_)
        | Rvalue::Aggregate(..)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => None,
    }
}

/// Whether `ty` is an optional laid out as its payload's own pointer.
fn is_pointer_optional(body: &Body, ty: &crate::ast::types::Type) -> bool {
    crate::mir::option_layout::is_nullable_pointer_optional(&ty.kind, body.layout_scope())
}

/// Whether a cast of `source` to `ty` sees a class instance at a class it
/// extends or a trait it implements (`x Shown` lent `a`). A value of a class
/// that is a reference by design is one counted pointer to its instance, and
/// so is a value of any class or trait, so the cast hands on that very
/// pointer.
fn is_instance_view(body: &Body, source: &Place, ty: &Type) -> bool {
    let definitions = body.layout_scope().definitions;
    names_class_or_trait(&ty.kind, definitions)
        && PlaceTypes::of(body)
            .declared(source)
            .is_some_and(|source_ty| sharing(&source_ty.kind, definitions) == Sharing::Reference)
}

/// Whether `kind` names a class or a trait, never a built-in collection.
fn names_class_or_trait(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    let TypeKind::Custom(name, _) = kind else {
        return false;
    };
    kind.as_builtin_collection().is_none()
        && matches!(
            definitions.get(name),
            Some(TypeDefinition::Class(_) | TypeDefinition::Trait(_))
        )
}

/// Whether `local` copies `source` whole out of the slot holding its values
/// of its own ([`crate::mir::LocalDecl::holds_for`]): a variable held by
/// path borrows each of them, the slot owning and releasing it.
fn is_owner_slot_read(body: &Body, (local, source): (Local, &Place)) -> bool {
    source.projection.is_empty() && body.local_decls[source.local.0].holds_for == Some(local)
}

/// Whether `local` is a temporary the compiler made to hold a value whose
/// release may run a drop hook, which a copy of a whole local defines as a
/// second name for it while it is read, the way a match holds its subject.
/// Borrowing keeps the resource's one holder. A binding the program wrote
/// borrows only what it reads out of a place.
fn is_resource_alias(body: &Body, local: Local, hooks: &DropHookReach) -> bool {
    let decl = &body.local_decls[local.0];
    !decl.is_user_variable && hooks.may_run_drop_hook(&decl.ty)
}

/// Whether `local` is a temporary the compiler made to hold a collection,
/// which a copy of a whole local defines as a second name for it, the way a
/// loop holds the list it walks. It borrows that local while the local stays
/// as it was, which also keeps the header a loop reads once before its first
/// pass where it was; a loop that writes the local (`for row in g:
/// g.push(row)`) keeps the reference of its own a copy gives the walked
/// value, so the write copies `g` and the loop walks the list as it began.
/// So does a loop calling a function of the program
/// ([`calls_the_program_while_held`]), unless its elements may run a drop
/// hook, which borrows as a resource's alias does ([`is_resource_alias`]);
/// and so does a copy of a parameter, whose
/// value its caller and whatever else the caller lent it to may reach. Its
/// range runs to the last read of anything read out of it, like any other
/// borrow's.
fn is_collection_alias(body: &Body, local: Local) -> bool {
    let decl = &body.local_decls[local.0];
    !decl.is_user_variable && decl.ty.kind.as_builtin_collection().is_some()
}

/// Whether code of the program ([`runs_program_code`]) runs on a path from a
/// definition of `local` at one of `sites` before its storage ends. A loop's
/// walked list holding a reference of its own keeps the header the loop
/// reads once across such a call ([`crate::mir::analysis::header_reach`]);
/// borrowed, its header would be read again at every access, which costs
/// more than the one retain the borrow saves. Every site is walked from at
/// once, so a block two of them reach is walked once.
fn calls_the_program_while_held(
    body: &Body,
    local: Local,
    sites: impl Iterator<Item = Site>,
) -> bool {
    let mut pending: Vec<Site> = sites.map(|(block, index)| (block, index + 1)).collect();
    let mut entered = HashSet::new();
    while let Some((block, from)) = pending.pop() {
        let Some(data) = body.basic_blocks.get(block) else {
            continue;
        };
        let ends_here = (data.statements.iter().skip(from)).any(|statement| {
            matches!(&statement.kind, StatementKind::StorageDead(place, _) if place.local == local)
        });
        if ends_here {
            continue;
        }
        let Some(terminator) = data.terminator.as_ref() else {
            continue;
        };
        if runs_program_code(terminator) {
            return true;
        }
        let successors = terminator.successors().into_iter().map(|next| next.0);
        pending.extend((successors.filter(|next| entered.insert(*next))).map(|next| (next, 0)));
    }
    false
}

/// Whether `local` holds no device buffer. A value whose release runs a
/// drop hook borrows like any other: its owner keeps the one reference, and
/// the hook runs where the owner lets it go, never where the borrow ends.
fn is_plain_value(body: &Body, local: Local) -> bool {
    body.local_decls[local.0].device_handle.is_none()
}

/// Whether `root` holds a reference a borrow can rely on: a counted local the
/// body owns, or a counted parameter — lent, taken over, or the receiver —
/// but not the return slot, an `out` parameter, a capture, or a local holding
/// a device buffer.
fn is_root(body: &Body, root: Local, managed_locals: &HashSet<Local>) -> bool {
    let is_counted = if is_parameter(body, root) {
        body.holds_counted_local(root)
    } else {
        root.0 > body.arg_count && managed_locals.contains(&root)
    };
    is_counted
        && !body.captures.env_capture_locals.contains(&root)
        && body.local_decls[root.0].device_handle.is_none()
}

/// Whether `local` is a parameter of `body` other than an `out` one.
fn is_parameter(body: &Body, local: Local) -> bool {
    (1..=body.arg_count).contains(&local.0)
        && !body
            .signature
            .out_params
            .get(local.0 - 1)
            .copied()
            .unwrap_or(false)
}

/// Whether `source` reads a value other code may reach through a parameter
/// of `body`: a field or an element of one, which whatever else the caller
/// lent the parameter to may replace, or the whole value of the receiver or
/// of a parameter the body takes over. A lent parameter's whole value is
/// its caller's for the whole call, which nothing the body runs can release,
/// as the body reads the parameter itself after any call.
fn reads_out_of_a_parameter(body: &Body, source: &Place) -> bool {
    is_parameter(body, source.local)
        && (!source.projection.is_empty() || !body.is_lent_param(source.local))
}

/// Whether `statement` ends the binding of a parameter `body` is lent, whose
/// value its caller's reference keeps.
fn ends_lent_parameter(body: &Body, ownership: &OwnershipFacts, statement: &Statement) -> bool {
    matches!(&statement.kind, StatementKind::StorageDead(place, _)
        if place.projection.is_empty()
            && is_parameter(body, place.local)
            && !ownership.is_owned_param(place.local))
}

/// The candidates something in `body` uses in a way a borrow cannot carry:
/// a definition that is not a read, a rebinding, a release by hand, a write
/// through it, a runtime entry point keeping or checking it, an `out`
/// argument, a kernel launch, or — for a value that is not a reference by
/// design — a hand-off to a callee that may write it in place.
fn refused_locals(
    body: &Body,
    ctx: &RcContext,
    reads: &Reads,
    hooks: &DropHookReach,
) -> HashSet<Local> {
    let reads_at: HashSet<(Local, Site)> = reads
        .iter()
        .flat_map(|(&local, sources)| sources.iter().map(move |(site, _)| (local, *site)))
        .collect();
    let is_reference = |local: Local| is_reference_by_design(body, &ctx.local_decls[local.0].ty);
    let entry_copy = |local: Local| EntryCopy::of(body, &ctx.local_decls[local.0].ty);
    let mut refused = HashSet::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        for (index, statement) in data.statements.iter().enumerate() {
            let is_borrowed_value = |local: Local| {
                reads_at.contains(&(local, (block, index)))
                    || (is_absent_value(statement) && is_resource_alias(body, local, hooks))
            };
            refused.extend(
                refused_by_statement(statement, is_borrowed_value)
                    .into_iter()
                    .filter(|local| reads.contains_key(local)),
            );
        }
        if let Some(terminator) = &data.terminator {
            refused.extend(
                refused_by_terminator(terminator, is_reference, entry_copy)
                    .into_iter()
                    .filter(|local| reads.contains_key(local)),
            );
        }
    }
    refused.extend(written_through_values(body, reads, is_reference));
    refused
}

/// Whether a value of `ty` is a reference by design, never copied on write: a
/// class instance, a value of a trait only such classes implement, or an
/// optional of one laid out as its payload's own pointer, which is that very
/// pointer (`n Node?` lent `a`).
fn is_reference_by_design(body: &Body, ty: &Type) -> bool {
    let scope = body.layout_scope();
    let layers = OptionalLayers::of(&ty.kind, scope);
    let kind = if is_nullable_pointer_optional(&ty.kind, scope) {
        layers.value.as_ref()
    } else {
        &ty.kind
    };
    sharing(kind, scope.definitions) == Sharing::Reference
}

/// Whether `statement` gives a local its first value on its path, the absent
/// value: it holds no reference, so a borrow given it owes no release.
fn is_absent_value(statement: &Statement) -> bool {
    matches!(
        &statement.kind,
        StatementKind::Assign(_, Rvalue::Use(Operand::Constant(constant)))
            if constant.literal == Literal::None
    )
}

/// The locals `statement` rebinds, releases by hand, takes the address of,
/// hands to a GPU operation, or defines by a value a borrow cannot hold:
/// `is_borrowed_value` answers whether the local it defines takes no
/// reference with what it is given.
fn refused_by_statement(
    statement: &Statement,
    is_borrowed_value: impl Fn(Local) -> bool,
) -> Vec<Local> {
    match &statement.kind {
        StatementKind::Assign(dest, rvalue) => {
            let mut refused = refused_by_rvalue(rvalue);
            if dest.projection.is_empty() && !is_borrowed_value(dest.local) {
                refused.push(dest.local);
            }
            refused
        }
        // A rebinding by a recorded read defines the borrow afresh; the
        // range of the one before ends there ([`ends_range`]).
        StatementKind::Reassign(dest, rvalue) => {
            let mut refused = refused_by_rvalue(rvalue);
            if dest.projection.is_empty() && !is_borrowed_value(dest.local) {
                refused.push(dest.local);
            }
            refused
        }
        StatementKind::DecRef(place) | StatementKind::Dealloc(place) => vec![place.local],
        StatementKind::StorageLive(_)
        | StatementKind::StorageDead(_, _)
        | StatementKind::IncRef(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => Vec::new(),
    }
}

/// The locals `rvalue` takes the address of or hands to a GPU operation.
fn refused_by_rvalue(rvalue: &Rvalue) -> Vec<Local> {
    match rvalue {
        Rvalue::Ref(place) => vec![place.local],
        Rvalue::GpuIntrinsic(_) | Rvalue::AtomicOp { .. } => {
            let mut mentions = Mentions::default();
            mentions.visit_rvalue(rvalue, BasicBlock(0));
            mentions.locals
        }
        Rvalue::Use(_)
        | Rvalue::BinaryOp(..)
        | Rvalue::UnaryOp(..)
        | Rvalue::Cast(..)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::MathIntrinsic(..)
        | Rvalue::Aggregate(..)
        | Rvalue::ConstantTable(_) => Vec::new(),
    }
}

/// The locals a terminator writes, launches, calls by moving, passes `out`,
/// hands by `move` to a position its callee owns ([`hands_over_by_move`]),
/// hands to a runtime entry point that keeps or checks them, or — unless
/// `is_reference` — hands to any callee not known to only read it, other than
/// one copying it on entry before a write ([`lends_to_entry_copy`], for what
/// `entry_copy` says of the value the local holds). A method's receiver gets
/// no such copy and is written in place by the count its caller hands it, and
/// a borrowed value's count is its owner's — unless the method is quiet
/// ([`lends_to_quiet_callee`]): a quiet callee writes no parameter, its
/// receiver included, so what it is lent by copy is only read.
fn refused_by_terminator(
    terminator: &Terminator,
    is_reference: impl Fn(Local) -> bool,
    entry_copy: impl Fn(Local) -> EntryCopy,
) -> Vec<Local> {
    let (func, args, arg_modes, destination) = match &terminator.kind {
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            destination,
            ..
        } => (Some(func), args, arg_modes, destination),
        TerminatorKind::VirtualCall {
            args,
            arg_modes,
            destination,
            ..
        } => (None, args, arg_modes, destination),
        TerminatorKind::GpuLaunch { .. } => return mentioned_locals(terminator),
        TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return Vec::new(),
    };
    let refused_args = args.iter().enumerate().filter_map(|(position, arg)| {
        let place = arg.place()?;
        if hands_over_by_move(arg, arg_mode(arg_modes, position)) {
            return Some(place.local);
        }
        // A stored element is read whole and retained for the container by
        // the call itself, so it neither keeps nor writes the borrow.
        if arg_mode(arg_modes, position) == ArgMode::Donated {
            return None;
        }
        let keeps =
            keeps_or_checks(func, position) || arg_mode(arg_modes, position) == ArgMode::Out;
        let copies_on_entry = lends_to_entry_copy(
            (func, position),
            (arg, arg_mode(arg_modes, position)),
            entry_copy(place.local),
        );
        let lent_to_quiet_callee = matches!(arg, Operand::Copy(_))
            && arg_mode(arg_modes, position) == ArgMode::Borrowed
            && lends_to_quiet_callee(terminator);
        let may_write_a_value = !is_reference(place.local)
            && !only_reads(func, position)
            && !copies_on_entry
            && !lent_to_quiet_callee;
        (keeps || may_write_a_value).then_some(place.local)
    });
    let moved_callee = match func {
        Some(Operand::Move(place)) => Some(place.local),
        Some(Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_)) | None => None,
    };
    std::iter::once(destination.local)
        .chain(moved_callee)
        .chain(refused_args)
        .collect()
}

/// Whether `arg`, passed `mode`, hands its callee the caller's own reference
/// to a whole local by `move`: at a position the callee owns, or one whose
/// container keeps it. RC insertion funds only an argument spelled as a copy,
/// so the local moved must hold a reference of its own.
fn hands_over_by_move(arg: &Operand, mode: ArgMode) -> bool {
    let is_whole_move = matches!(arg, Operand::Move(place) if place.projection.is_empty());
    let is_owned = match mode {
        ArgMode::Owned | ArgMode::Donated => true,
        ArgMode::Borrowed | ArgMode::Out => false,
    };
    is_whole_move && is_owned
}

/// Whether `func` is a runtime entry point that only reads the argument at
/// `position` ([`crate::runtime_effects::RuntimeEffect::only_reads`]). Any other callee, a Miri
/// function or method, a closure or a virtual call, may write it.
fn only_reads(func: Option<&Operand>, position: usize) -> bool {
    func.and_then(Operand::called_runtime_effect)
        .is_some_and(|effect| effect.only_reads(position))
}

/// Whether `func` is a runtime entry point that reads only the count of the
/// argument at `position`, to ask whether it is shared
/// ([`crate::runtime_effects::RuntimeEffect::asks_whether_shared`]). An
/// owner's count is its own: the question changes nothing a borrow reads
/// out of it, and the write it guards is judged on its own.
fn asks_whether_shared(func: Option<&Operand>, position: usize) -> bool {
    position == 0
        && func
            .and_then(Operand::called_runtime_effect)
            .is_some_and(|effect| effect.asks_whether_shared())
}

/// Which callees bind a copy on entry of a parameter holding some value
/// before writing it ([`crate::mir::lowering`]'s written parameters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryCopy {
    /// None: a write goes through the count the caller hands over.
    Never,
    /// A function or a method named at the call.
    NamedCallee,
    /// Any body of the program, one reached through a function value or a
    /// virtual call included. The value is held as its bytes and holds a
    /// resource: no body writes one it is lent, and a reference of the
    /// caller's own would be a second holder of the resource.
    AnyBody,
}

impl EntryCopy {
    /// The callees copying a parameter of type `ty`, held in `body`.
    fn of(body: &Body, ty: &Type) -> Self {
        if is_resource_held_as_bytes(body, ty) {
            EntryCopy::AnyBody
        } else if is_copied_on_entry(body, ty) {
            EntryCopy::NamedCallee
        } else {
            EntryCopy::Never
        }
    }
}

/// Whether the call to `func` hands `arg`, a whole local by copy and `mode`
/// borrowed — or owned, for a value any body copies — to a parameter its
/// callee binds a copy of on entry before writing it, `entry_copy` saying
/// which callees do: any parameter of a function of the program or of a
/// function value, and any of a method's past its receiver, a virtual one's
/// (`func` is `None`) included. Every other symbol is not known to.
fn lends_to_entry_copy(
    (func, position): (Option<&Operand>, usize),
    (arg, mode): (&Operand, ArgMode),
    entry_copy: EntryCopy,
) -> bool {
    let is_whole_copy = matches!(arg, Operand::Copy(place) if place.projection.is_empty());
    let named = func
        .and_then(Operand::called_symbol)
        .map(|symbol| symbol.is_plain_function() || (symbol.is_method() && position > 0));
    let copies_parameter = match (entry_copy, named) {
        (EntryCopy::Never, _) | (EntryCopy::NamedCallee, None) => false,
        (EntryCopy::NamedCallee | EntryCopy::AnyBody, Some(copies)) => copies,
        (EntryCopy::AnyBody, None) => match func {
            Some(Operand::Copy(_) | Operand::Move(_)) => true,
            Some(Operand::Function(_) | Operand::Constant(_)) => false,
            None => position > 0,
        },
    };
    // A copy handed over is funded at the call, so what the callee owns is a
    // reference beside the borrowed one.
    let is_lent_or_funded = match mode {
        ArgMode::Borrowed => true,
        ArgMode::Owned => entry_copy == EntryCopy::AnyBody,
        ArgMode::Donated | ArgMode::Out => false,
    };
    is_whole_copy && is_lent_or_funded && copies_parameter
}

/// Whether the call to `func` keeps the argument at `position`, or asks
/// whether it is shared.
fn keeps_or_checks(func: Option<&Operand>, position: usize) -> bool {
    func.and_then(Operand::called_runtime_effect)
        .is_some_and(|effect| {
            effect.is_copy_on_write()
                || effect.reads_count
                || effect.handed_over_positions().contains(&position)
        })
}

/// The candidates that are not references by design and are written through
/// a projection: such a write follows a uniqueness check on the candidate.
fn written_through_values(
    body: &Body,
    reads: &Reads,
    is_reference: impl Fn(Local) -> bool,
) -> Vec<Local> {
    body.basic_blocks
        .iter()
        .flat_map(|data| &data.statements)
        .filter_map(Statement::written_place)
        .filter(|place| !place.projection.is_empty() && reads.contains_key(&place.local))
        .map(|place| place.local)
        .filter(|&local| !is_reference(local))
        .collect()
}

/// What a block holds of a borrow's range, from a statement on.
enum Segment {
    /// The range ends in the block: the borrow's storage ends or it is
    /// defined again.
    Ended,
    /// Something in the block changes an owner, or may release a value
    /// another name holds where the borrow's value is one other code reaches.
    Changed,
    /// Nothing ends the range or changes anything; it carries on into the
    /// block's successors.
    Continues(Vec<BasicBlock>),
}

/// What code other than the body's own reads and writes of an owner may do
/// to a value a borrow reads.
struct OtherCode<'b> {
    /// The rule finding each operation that may release a value another name
    /// holds.
    noise: BodyNoise<'b>,
    body: &'b Body,
    types: &'b PlaceTypes<'b>,
    /// The locals a call's arguments may lead to, by the block the call ends,
    /// each worked out when that call is first judged.
    links: RefCell<HashMap<BasicBlock, Rc<LinkedLocals>>>,
}

impl OtherCode<'_> {
    /// Which locals may lead to one another before the call ending `block`.
    fn links_before(&self, block: BasicBlock) -> Rc<LinkedLocals> {
        Rc::clone(
            (self.links.borrow_mut())
                .entry(block)
                .or_insert_with(|| Rc::new(LinkedLocals::of(self.body, self.types, block))),
        )
    }
}

/// What a borrow's range must leave as it was.
struct Watch<'w> {
    body: &'w Body,
    ownership: &'w OwnershipFacts,
    /// The borrow itself.
    local: Local,
    owners: &'w [Local],
    /// The owners that borrow what they hold themselves. Ending one releases
    /// nothing, and what it reads stays held by the owners it borrows from,
    /// which are among `owners`; so the end of its storage changes nothing
    /// the borrow reads, though the borrow is read past it.
    borrowed: &'w [Local],
    /// Every place read out of an owner on the way to the borrow: a store
    /// into an owner beside each of them leaves the borrow's value where it
    /// was.
    read: &'w [Place],
    types: &'w PlaceTypes<'w>,
    constants: &'w ConstantLocals,
    /// Given for a borrow other code may reach what it holds through: each
    /// operation it finds loud ends the borrow.
    other_code: Option<&'w OtherCode<'w>>,
    /// The candidates read only out of the borrow itself. Ending one
    /// releases at most a reference to a value the borrow's owner still
    /// holds, so it runs no drop hook and changes nothing the borrow reads.
    read_out_of: &'w HashSet<Local>,
    /// The locals the range runs to the last read of
    /// ([`Settled::range_readers`]).
    readers: &'w HashSet<Local>,
    /// The other borrows a copy of a whole owner defines
    /// ([`Settled::borrowing_copies`]), which leaves the owner as it was.
    borrowing_copies: &'w HashSet<Local>,
    /// The other borrows a method overwriting fields is called on, with the
    /// place inside an owner each reads ([`Settled::borrowed_receivers`]).
    receivers: &'w HashMap<Local, Place>,
}

impl Watch<'_> {
    /// Whether nothing changes on any path from the definition of the borrow at
    /// `site` to its last read, or to the end of its storage when that comes
    /// first. Past its last read nothing reads what the borrow holds, so a
    /// change to its owner there releases nothing it needs.
    fn stays(&self, site: Site) -> bool {
        let reads = LaterReads::of(self.body, (self.local, self.readers));
        let mut pending = vec![(site.0, site.1 + 1)];
        let mut entered = HashSet::new();
        while let Some((block, from)) = pending.pop() {
            match self.segment(block, &reads, from) {
                Segment::Changed => return false,
                Segment::Ended => {}
                Segment::Continues(successors) => pending.extend(
                    successors
                        .into_iter()
                        .filter(|successor| entered.insert(successor.0))
                        .map(|successor| (successor.0, 0)),
                ),
            }
        }
        true
    }

    /// How block `block`, from statement `from` on, extends the range of the
    /// borrow, which `reads` says where it is read again.
    fn segment(&self, block: usize, reads: &LaterReads, from: usize) -> Segment {
        let data = &self.body.basic_blocks[block];
        for (index, statement) in data.statements.iter().enumerate().skip(from) {
            if ends_range(statement, self.local) || !reads.is_read_from(block, index) {
                return Segment::Ended;
            }
            let previous = index.checked_sub(1).map(|at| &data.statements[at].kind);
            if self.is_changed_by(statement, previous) {
                return Segment::Changed;
            }
        }
        if !reads.is_read_from(block, data.statements.len()) {
            return Segment::Ended;
        }
        match data.terminator.as_ref() {
            Some(terminator) if !self.is_changed_by_terminator(BasicBlock(block), terminator) => {
                match &terminator.kind {
                    TerminatorKind::Return => Segment::Changed,
                    TerminatorKind::Goto { .. }
                    | TerminatorKind::SwitchInt { .. }
                    | TerminatorKind::Unreachable
                    | TerminatorKind::Call { .. }
                    | TerminatorKind::VirtualCall { .. }
                    | TerminatorKind::GpuLaunch { .. } => {
                        Segment::Continues(self.body.successors_while_live(terminator, self.local))
                    }
                }
            }
            Some(_) | None => Segment::Changed,
        }
    }

    /// Whether `statement`, run directly after `previous`, changes what the
    /// borrow reads.
    fn is_changed_by(&self, statement: &Statement, previous: Option<&StatementKind>) -> bool {
        if ends_lent_parameter(self.body, self.ownership, statement) || self.leaves_read(statement)
        {
            return false;
        }
        if let StatementKind::StorageDead(place, _) = &statement.kind {
            let ended = place.local;
            let releases_nothing =
                self.read_out_of.contains(&ended) || self.borrowed.contains(&ended);
            if place.projection.is_empty() && releases_nothing {
                return false;
            }
        }
        if self.writes_back_a_copy(statement, previous) {
            return false;
        }
        if let Some(beside) = self.write_beside(statement) {
            return self.is_changed_by_write_beside(&beside);
        }
        if self.copies_owner_into_a_borrow(statement) || self.captures_a_resource_owner(statement) {
            return false;
        }
        statement_changes(statement, self.owners)
            || (self.other_code).is_some_and(|other| {
                (other.noise).is_loud_statement_after(previous, &statement.kind)
                    && !self.releases_out_of_hook_reach(statement)
                    && !self.stores_off_read_path(statement, other)
            })
    }

    /// Whether `statement` stores into a slot the borrow's read path does not
    /// pass through ([`Watch::is_off_read_path`]), whatever name it is reached
    /// by: a method replacing a field of its receiver while the borrow reads a
    /// resource the method is lent.
    fn stores_off_read_path(&self, statement: &Statement, other: &OtherCode) -> bool {
        (statement.written_place()).is_some_and(|slot| {
            !self.owners.contains(&slot.local)
                && self.is_out_of_hook_reach()
                && self.is_off_read_path(slot, other)
        })
    }

    /// Whether overwriting the slot `slot` leaves what the borrow reads where
    /// it was. Rooted at an owner, it lies beside every place read out of that
    /// owner. Rooted elsewhere it may name a value the borrow reads through,
    /// unless the types say otherwise: the last class field on its way is not
    /// one the read path takes — two classes neither of which extends the
    /// other, or two fields of one class — and the value it held cannot hold
    /// an instance the path goes through, whose own hook could replace what
    /// the path reads.
    ///
    /// A path through no class instance stays inside the owner's own value,
    /// which its caller holds for the whole call in a place of its own.
    // TODO: a method reading the field it overwrites out of a lent instance
    // of its own class (`fn absorb(other Probe)` reading `other.held` past
    // `self.held = ..`) keeps a count, since `ps[i].absorb(ps[j])` may hand
    // it one instance twice.
    fn is_off_read_path(&self, slot: &Place, other: &OtherCode) -> bool {
        if self.owners.contains(&slot.local) {
            return self.is_beside(slot);
        }
        let declared = |place: &Place| self.types.declared(place);
        if reach_of(slot, declared, self.types.definitions).is_none() {
            return false;
        }
        let Some((holder, field)) = class_fields(slot, self.types).pop() else {
            return false;
        };
        let definitions = self.types.definitions;
        let is_one_slot = |(class, read_field): &(String, usize)| {
            let is_related = class_is_or_extends(class, &holder, definitions)
                || class_is_or_extends(&holder, class, definitions);
            is_related && *read_field == field
        };
        (self.read.iter())
            .flat_map(|read| class_fields(read, self.types))
            .all(|step| !is_one_slot(&step) && !other.noise.may_hold_instance(slot, &step.0))
    }

    /// Whether `terminator` is a call that overwrites only slots the borrow's
    /// read path does not pass through ([`Watch::is_off_read_path`]), is lent
    /// each owner it is handed, and writes its results into none but beside
    /// what the borrow reads.
    fn overwrites_off_read_path(&self, terminator: &Terminator, other: &OtherCode) -> bool {
        let Some(Called { args, .. }) = called(terminator) else {
            return false;
        };
        let Some(overwritten) = other.noise.overwritten_by_call(terminator) else {
            return false;
        };
        let gives_up_an_owner = |arg: &Operand| matches!(arg, Operand::Move(place) if self.owners.contains(&place.local));
        !args.iter().any(gives_up_an_owner)
            && !(terminator.written_places())
                .any(|place| self.owners.contains(&place.local) && !self.is_beside(place))
            && (overwritten.iter()).all(|slot| {
                self.is_off_read_path(slot, other)
                    || (self.borrowed_slot(slot))
                        .is_some_and(|slot| self.is_off_read_path(&slot, other))
            })
    }

    /// `slot` spelled from the owner's place its root borrows
    /// ([`Self::receivers`]), which nothing changes while the borrow is read:
    /// `_2[_6].0` for `_7.0` where `_7` borrows `_2[_6]`.
    fn borrowed_slot(&self, slot: &Place) -> Option<Place> {
        let mut spelled = self.receivers.get(&slot.local)?.clone();
        spelled.projection.extend(slot.projection.iter().cloned());
        Some(spelled)
    }

    /// Whether `statement` copies one of the owners whole into another
    /// borrow ([`Self::borrowing_copies`]), which takes no reference of its
    /// own.
    fn copies_owner_into_a_borrow(&self, statement: &Statement) -> bool {
        let StatementKind::Assign(dest, rvalue) = &statement.kind else {
            return false;
        };
        let copies_an_owner = copied_place(self.body, rvalue).is_some_and(|source| {
            source.projection.is_empty() && self.owners.contains(&source.local)
        });
        dest.projection.is_empty() && self.borrowing_copies.contains(&dest.local) && copies_an_owner
    }

    /// Whether `statement` builds a closure copying owners whole, each of them
    /// a resource: the closure takes a reference beside the owner's, and no
    /// write copies a resource first, so the owner's value stays where it was.
    /// What calling the closure writes is the call's
    /// ([`overwritten_places`](crate::mir::analysis::heap_effects::overwritten_places)).
    fn captures_a_resource_owner(&self, statement: &Statement) -> bool {
        let StatementKind::Assign(dest, Rvalue::Aggregate(AggregateKind::Closure(..), captured)) =
            &statement.kind
        else {
            return false;
        };
        let is_resource = |owner: Local| {
            (self.body.local_decls.get(owner.0)).is_some_and(|decl| {
                self.body
                    .resource_types
                    .holds_at_every_instance(&decl.ty.kind)
            })
        };
        let leaves_it = |operand: &Operand| match operand {
            Operand::Copy(place) if self.owners.contains(&place.local) => is_resource(place.local),
            Operand::Move(place) => !self.owners.contains(&place.local),
            Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => true,
        };
        !self.owners.contains(&dest.local) && captured.iter().all(leaves_it)
    }

    /// Whether `statement` rebinds a place rooted at an owner, the owner
    /// itself or a field path into it, by moving into it the copy `previous`
    /// builds of it: a struct or tuple of the place's type whose every field
    /// copies the place's field at the same position, while every place the
    /// borrow reads out of that owner runs on through the rebound place
    /// ([`runs_through`]). Lowering writes
    /// a copy of each shared struct or tuple on a write's path back this way
    /// before the write — `o`, then `o.inner`, for `o.inner.n = 4`;
    /// reference counting later retains each field for the copy and releases
    /// the place's old value, which therefore frees no field value and runs
    /// no drop hook, and the place then holds the same field values again. A
    /// shared collection is copied by a runtime call in a block before
    /// ([`Self::is_unshared_copy_of`]), its copy holding every element too.
    fn writes_back_a_copy(&self, statement: &Statement, previous: Option<&StatementKind>) -> bool {
        let StatementKind::Reassign(rebound, Rvalue::Use(Operand::Move(copy))) = &statement.kind
        else {
            return false;
        };
        let is_field_path =
            (rebound.projection.iter()).all(|elem| matches!(elem, PlaceElem::Field(_)));
        let mut read_out_of_owner = (self.read.iter())
            .filter(|read| read.local == rebound.local)
            .peekable();
        let is_read_through = read_out_of_owner.peek().is_some()
            && read_out_of_owner.all(|read| runs_through(read, rebound));
        is_field_path
            && copy.projection.is_empty()
            && self.owners.contains(&rebound.local)
            && is_read_through
            && (previous.is_some_and(|built| self.builds_copy_of(built, (copy.local, rebound)))
                || self.is_unshared_copy_of(copy.local, rebound))
    }

    /// Whether `copy` is defined once, as the copy a write makes of the shared
    /// collection at `rebound` ([`CallFlags::unshares`](crate::mir::CallFlags::unshares)).
    /// It runs only when another name holds the collection, and shares every
    /// element ([`copy_shares_elements`]), so releasing the one `rebound` held
    /// ends none.
    fn is_unshared_copy_of(&self, copy: Local, rebound: &Place) -> bool {
        let mut definitions = (self.body.basic_blocks.iter())
            .filter_map(|data| data.terminator.as_ref())
            .filter(|terminator| (terminator.written_places()).any(|place| place.local == copy));
        let (Some(definition), None) = (definitions.next(), definitions.next()) else {
            return false;
        };
        let assigned = (self.body.basic_blocks.iter())
            .flat_map(|data| &data.statements)
            .any(|statement| statement.written_place().is_some_and(|p| p.local == copy));
        let copies_rebound = called(definition)
            .is_some_and(|call| matches!(call.args, [Operand::Copy(source)] if source == rebound));
        let shares_elements = || {
            (self.types.declared(rebound))
                .is_some_and(|ty| copy_shares_elements(&ty.kind, self.types.definitions))
        };
        !assigned && call_flags(definition).unshares && copies_rebound && shares_elements()
    }

    /// Whether `built` defines `copy` whole as a rebuild of `rebound` from
    /// copies of its own parts ([`rebuilt_place`]): a struct or tuple of the
    /// type `rebound` declares, or the variant `rebound` holds.
    fn builds_copy_of(&self, built: &StatementKind, (copy, rebound): (Local, &Place)) -> bool {
        let StatementKind::Assign(defined, Rvalue::Aggregate(kind, fields)) = built else {
            return false;
        };
        let is_rebound_type = match kind {
            AggregateKind::Struct(ty) | AggregateKind::Tuple(ty) => {
                (self.types.declared(rebound)).is_some_and(|rebound_ty| rebound_ty.kind == ty.kind)
            }
            // [`rebuilt_place`] checks the tag, the variant and that
            // `rebound` holds the enum the variant belongs to.
            AggregateKind::Enum(..) => true,
            AggregateKind::Array
            | AggregateKind::Class(..)
            | AggregateKind::List
            | AggregateKind::FormattedString
            | AggregateKind::Map
            | AggregateKind::Set
            | AggregateKind::Option(_)
            | AggregateKind::Closure(..) => false,
        };
        let copies_only = !fields.iter().any(|field| matches!(field, Operand::Move(_)));
        defined.local == copy
            && defined.projection.is_empty()
            && copy != rebound.local
            && is_rebound_type
            && copies_only
            && rebuilt_place(self.body, kind, fields).as_ref() == Some(rebound)
    }

    /// Whether `statement` releases a value no owner roots — the end of a
    /// local's storage, a local of the body's own rebound, a release or a
    /// deallocation — whose drop hook, the only way such a release reaches
    /// another name's value, cannot reach what the borrow reads
    /// ([`Watch::is_out_of_hook_reach`]): a value a call took out of a place
    /// beside the borrow and handed back, say.
    fn releases_out_of_hook_reach(&self, statement: &Statement) -> bool {
        let released = match &statement.kind {
            StatementKind::StorageDead(place, _)
            | StatementKind::DecRef(place)
            | StatementKind::Dealloc(place) => place,
            StatementKind::Reassign(place, _) if is_whole_own_local(self.body, place) => place,
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::StorageLive(_)
            | StatementKind::IncRef(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => return false,
        };
        !self.owners.contains(&released.local) && self.is_out_of_hook_reach()
    }

    /// Whether `statement` starts the storage of an owner that borrows what
    /// it holds itself, or binds it whole to a value read without changing
    /// any owner: it holds no reference, so binding it afresh releases
    /// nothing, and what the borrow reads stays held by the owners it
    /// borrows from, which are among `owners`.
    fn leaves_read(&self, statement: &Statement) -> bool {
        let is_borrowed =
            |place: &Place| place.projection.is_empty() && self.borrowed.contains(&place.local);
        match &statement.kind {
            StatementKind::StorageLive(place) => is_borrowed(place),
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
                is_borrowed(place) && !rvalue_changes(rvalue, self.owners)
            }
            StatementKind::StorageDead(..)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => false,
        }
    }

    /// `statement` as a write into an owner beside every place the borrow
    /// reads out of it ([`parts_at_own_field`]), or `None` for any other
    /// statement.
    fn write_beside<'s>(&self, statement: &'s Statement) -> Option<WriteBeside<'s>> {
        let (place, write) = match &statement.kind {
            StatementKind::Assign(dest, rvalue) => (dest, WriteBeside::Store(rvalue)),
            StatementKind::Reassign(dest, rvalue) => (dest, WriteBeside::Replace(dest, rvalue)),
            StatementKind::DecRef(place) => (place, WriteBeside::Release(place)),
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::IncRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => return None,
        };
        self.is_beside(place).then_some(write)
    }

    /// Whether `place`, rooted at an owner, is apart from every place the
    /// borrow reads out of that owner ([`parts_from`]).
    fn is_beside(&self, place: &Place) -> bool {
        let mut read_out_of_root = (self.read.iter())
            .filter(|read| read.local == place.local)
            .peekable();
        self.owners.contains(&place.local)
            && read_out_of_root.peek().is_some()
            && read_out_of_root.all(|read| {
                let known = (self.types, self.constants);
                parts_from(place, read, known, &self.body.resource_types)
            })
    }

    /// Whether `terminator` is a call handed owners only by copy, each at a
    /// place beside what the borrow reads ([`Watch::is_beside`]), storing its
    /// result into no owner. The callee reaches an owner only through the
    /// places it is handed, so it can change the borrow's value only through
    /// a value it releases out of them.
    fn is_call_beside(&self, terminator: &Terminator) -> bool {
        let Some(Called {
            func,
            args,
            destination,
            ..
        }) = called(terminator)
        else {
            return false;
        };
        let names_owner = |operand: &Operand| {
            (operand.place()).is_some_and(|place| self.owners.contains(&place.local))
        };
        let is_handed_beside = |operand: &Operand| match operand {
            Operand::Copy(place) => self.is_beside(place),
            Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => false,
        };
        !self.owners.contains(&destination.local)
            && !func.is_some_and(names_owner)
            && args.iter().any(names_owner)
            && (args.iter())
                .filter(|arg| names_owner(arg))
                .all(is_handed_beside)
    }

    /// Whether a write beside what the borrow reads changes it: the value it
    /// stores moves or copies an owner whole, or — for a borrow other code
    /// may reach — the value it overwrites or releases may run a drop hook
    /// that can reach what the borrow reads.
    fn is_changed_by_write_beside(&self, write: &WriteBeside) -> bool {
        let (released, stored) = match *write {
            WriteBeside::Store(rvalue) => (None, Some(rvalue)),
            WriteBeside::Replace(place, rvalue) => (Some(place), Some(rvalue)),
            WriteBeside::Release(place) => (Some(place), None),
        };
        stored.is_some_and(|rvalue| rvalue_changes(rvalue, self.owners))
            || released.is_some_and(|place| {
                (self.other_code).is_some_and(|other| other.noise.release_may_run_drop_hook(place))
                    && !self.is_out_of_hook_reach()
            })
    }

    /// Whether no drop hook a release beside the borrow's read path runs can
    /// reach what the borrow reads: every owner is reached only through the
    /// places read out of it and held by the body alone, and every class
    /// instance on the way is a resource
    /// ([`ResourceTypes::holds_at_every_instance`]). The hook receives only
    /// the released value and what it holds. A resource has one owner, the
    /// chain the borrow reads down, so that value cannot hold it; any other
    /// value it shares a block with is copied before a write and keeps its
    /// own count. A class instance that is no resource may be held by the
    /// released value too, which the hook can write through; so may the
    /// place a caller lends a parameter from, unless the parameter is a
    /// resource.
    fn is_out_of_hook_reach(&self) -> bool {
        let resources = &self.body.resource_types;
        let is_held_by_body_alone = |owner: &Local| {
            !(1..=self.body.arg_count).contains(&owner.0)
                || (self.body.local_decls.get(owner.0))
                    .is_some_and(|decl| resources.holds_at_every_instance(&decl.ty.kind))
        };
        (self.owners.iter()).all(|owner| self.read.iter().any(|read| read.local == *owner))
            && self.owners.iter().all(is_held_by_body_alone)
            && (self.read.iter()).all(|read| reads_through_resources(read, self.types, resources))
    }

    /// Whether `terminator` changes what the borrow reads. A call handed
    /// owners only beside what the borrow reads ([`Watch::is_call_beside`])
    /// changes it only through a value it releases, and so only — for a
    /// borrow other code may reach — when a drop hook can reach what the
    /// borrow reads ([`Watch::is_out_of_hook_reach`]).
    fn is_changed_by_terminator(&self, block: BasicBlock, terminator: &Terminator) -> bool {
        let switches_on_borrowed_owner = matches!(&terminator.kind,
            TerminatorKind::SwitchInt { discr: Operand::Copy(place), .. }
                if place.projection.is_empty() && self.borrowed.contains(&place.local));
        let hands_a_word = |arg: &Operand| hands_a_word(self.body, self.types, arg);
        let changes = (!switches_on_borrowed_owner
            && terminator_changes(terminator, self.owners, hands_a_word))
            || (self.other_code).is_some_and(|other| other.noise.is_loud_terminator(terminator));
        changes && !self.is_call_out_of_reach(block, terminator)
    }

    /// Whether `terminator` is a call that cannot change what the borrow
    /// reads. Where the owners' own values hold it, one handed them only
    /// beside what the borrow reads is ([`Watch::is_call_beside`]). Where other
    /// code may reach it, so is one handed nothing that leads back to it
    /// ([`Watch::hands_a_way_back`]), if no hook the call runs can reach it
    /// either ([`Watch::is_out_of_hook_reach`]).
    fn is_call_out_of_reach(&self, block: BasicBlock, terminator: &Terminator) -> bool {
        match self.other_code {
            None => self.is_call_beside(terminator),
            Some(other) => {
                self.is_out_of_hook_reach()
                    && (self.overwrites_off_read_path(terminator, other)
                        || !self.hands_a_way_back(terminator, &other.links_before(block)))
            }
        }
    }

    /// Whether the call `terminator` makes is handed, or writes its result
    /// into, anything that may lead to what the borrow reads; true of any
    /// other terminator. `links` says which locals may name the owners'
    /// values before the call runs. An owner itself leads there but for a place beside what the
    /// borrow reads. The borrow does not, nor does a value read out of it: a
    /// resource has one owner, so what an owner holds never holds the owner.
    /// A place the callee assigns (`out`) is judged by what it is part of,
    /// whatever its own value is.
    fn hands_a_way_back(&self, terminator: &Terminator, links: &LinkedLocals) -> bool {
        let Some(Called {
            func,
            args,
            arg_modes,
            destination,
        }) = called(terminator)
        else {
            return true;
        };
        let leads_back = |place: &Place| links.leads_to_any(place, self.owners, self.types);
        let is_way_back = |(position, operand): (usize, &Operand)| {
            let Some(place) = operand.place() else {
                return false;
            };
            let is_copy = matches!(operand, Operand::Copy(_));
            // TODO: an argument at the place the borrow reads, or below it,
            // reached through its owner (`b.h.rename(3)` past `let h = b.h`)
            // hands only what the borrow itself would, yet ends the borrow
            // here and in the verifier's `hands_over_an_owner`.
            if self.owners.contains(&place.local) {
                return !(is_copy && self.is_beside(place));
            }
            if arg_mode(arg_modes, position) == ArgMode::Out {
                return leads_back(&Place::new(place.local));
            }
            let is_below_borrow =
                place.local == self.local || self.read_out_of.contains(&place.local);
            !(is_copy && is_below_borrow) && leads_back(place)
        };
        let calls_a_way_back = (func.and_then(Operand::place))
            .is_some_and(|place| self.owners.contains(&place.local) || leads_back(place));
        self.owners.contains(&destination.local)
            || calls_a_way_back
            || args.iter().enumerate().any(is_way_back)
    }
}

/// Whether `place` is a whole local of `body` other than a parameter or a
/// capture, so assigning it writes into no value another name holds.
fn is_whole_own_local(body: &Body, place: &Place) -> bool {
    place.projection.is_empty()
        && place.local.0 > body.arg_count
        && !body.captures.env_capture_locals.contains(&place.local)
}

/// What a call is handed and where its result goes.
struct Called<'t> {
    /// The callee, when the call names one; a virtual call names none.
    func: Option<&'t Operand>,
    args: &'t [Operand],
    arg_modes: &'t [ArgMode],
    destination: &'t Place,
}

/// What the call `terminator` makes is handed; `None` for any other
/// terminator.
fn called(terminator: &Terminator) -> Option<Called<'_>> {
    match &terminator.kind {
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            destination,
            ..
        } => Some(Called {
            func: Some(func),
            args,
            arg_modes,
            destination,
        }),
        TerminatorKind::VirtualCall {
            args,
            arg_modes,
            destination,
            ..
        } => Some(Called {
            func: None,
            args,
            arg_modes,
            destination,
        }),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => None,
    }
}

/// Where a borrow, or a local read out of it, is read again: whether one is
/// live into each block, and where each block reads one or ends the range,
/// the terminator counting as the read after the last statement. A read is
/// any mention but the start or end of a local's storage and a whole
/// redefinition; the borrow's own end or redefinition ends the range, and a
/// read past it reads the value the redefinition gives.
struct LaterReads {
    live_in: Vec<bool>,
    /// Per block, in order, each position that reads one of the locals or
    /// ends the range: a statement's index, or the number of statements for
    /// the terminator.
    touches: Vec<Vec<Touch>>,
    successors: Vec<Vec<BasicBlock>>,
}

/// A position in a block that reads a borrow, or a local read out of it,
/// or that ends the borrow's range without reading it first.
#[derive(Clone, Copy)]
struct Touch {
    at: usize,
    reads: bool,
}

impl LaterReads {
    fn of(body: &Body, (local, readers): (Local, &HashSet<Local>)) -> Self {
        let blocks = &body.basic_blocks;
        let successors: Vec<Vec<BasicBlock>> = (blocks.iter())
            .map(|data| {
                data.terminator
                    .as_ref()
                    .map_or_else(Vec::new, |t| t.successors())
            })
            .collect();
        let touches: Vec<Vec<Touch>> = (blocks.iter())
            .map(|data| block_touches(data, (local, readers)))
            .collect();
        let first = |block: usize| touches[block].first().map(|touch| touch.reads);
        let mut live_in: Vec<bool> = (0..blocks.len()).map(|b| first(b) == Some(true)).collect();
        let mut changed = true;
        while changed {
            changed = false;
            for block in (0..blocks.len()).rev() {
                let passes_through = first(block).is_none();
                let live_out = successors[block].iter().any(|s| live_in[s.0]);
                if passes_through && live_out && !live_in[block] {
                    live_in[block] = true;
                    changed = true;
                }
            }
        }
        Self {
            live_in,
            touches,
            successors,
        }
    }

    /// Whether the local is read at or after position `index` of `block`, a
    /// statement's index or the number of statements for the terminator,
    /// before the range ends: the first touch from there on decides, and
    /// with none a successor the local is live into.
    fn is_read_from(&self, block: usize, index: usize) -> bool {
        match self.touches[block].iter().find(|touch| touch.at >= index) {
            Some(touch) => touch.reads,
            None => self.successors[block].iter().any(|s| self.live_in[s.0]),
        }
    }
}

/// Where block `data` reads one of `readers` or ends `local`'s range — a
/// redefinition or the end of its storage — in order; a statement that
/// reads and ends the range reads first.
fn block_touches(
    data: &crate::mir::BasicBlockData,
    (local, readers): (Local, &HashSet<Local>),
) -> Vec<Touch> {
    let mut touches: Vec<Touch> = (data.statements.iter().enumerate())
        .filter_map(|(at, statement)| {
            let reads = (readers.iter()).any(|&reader| statement_reads(statement, reader));
            (reads || ends_range(statement, local)).then_some(Touch { at, reads })
        })
        .collect();
    let terminator_reads = (data.terminator.as_ref()).is_some_and(|terminator| {
        (mentioned_locals(terminator).iter()).any(|mentioned| readers.contains(mentioned))
    });
    if terminator_reads {
        touches.push(Touch {
            at: data.statements.len(),
            reads: true,
        });
    }
    touches
}

/// Whether `statement` reads `local`: names it anywhere but in the start or
/// end of a storage, or as the whole place it defines.
fn statement_reads(statement: &Statement, local: Local) -> bool {
    let mut mentions = Mentions::default();
    match &statement.kind {
        StatementKind::StorageLive(_) | StatementKind::StorageDead(..) => return false,
        StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue)
            if *place == Place::new(local) =>
        {
            mentions.visit_rvalue(rvalue, BasicBlock(0));
        }
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => mentions.visit_statement(BasicBlock(0), statement),
    }
    mentions.locals.contains(&local)
}

/// Whether `statement` ends the storage of `local` or defines it again.
fn ends_range(statement: &Statement, local: Local) -> bool {
    match &statement.kind {
        StatementKind::StorageDead(place, _)
        | StatementKind::Assign(place, _)
        | StatementKind::Reassign(place, _) => *place == Place::new(local),
        StatementKind::StorageLive(_)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => false,
    }
}

/// A write into an owner beside every place a borrow reads out of it.
enum WriteBeside<'s> {
    /// A first store into the place.
    Store(&'s Rvalue),
    /// A store over the value the place holds, which it releases.
    Replace(&'s Place, &'s Rvalue),
    /// A release of the value the place holds.
    Release(&'s Place),
}

/// Whether `written` and `read`, rooted at one local, part at a field of a
/// value that holds each field in a slot of its own — a struct, a tuple or
/// an instance of a class — so a write into `written` leaves `read` as it
/// was. Two payload fields of an enum, or an optional's, may share a slot
/// between variants; a place inside the other, or a step this rule cannot
/// type, parts at no field.
pub(super) fn parts_at_own_field(written: &Place, read: &Place, types: &PlaceTypes) -> bool {
    let shared = (written.projection.iter())
        .zip(&read.projection)
        .take_while(|(w, r)| w == r)
        .count();
    let parts_at_field = matches!(
        (written.projection.get(shared), read.projection.get(shared)),
        (Some(PlaceElem::Field(_)), Some(PlaceElem::Field(_)))
    );
    let container = Place {
        local: written.local,
        projection: written.projection[..shared].to_vec(),
    };
    parts_at_field
        && (types.declared(&container))
            .is_some_and(|ty| holds_fields_apart(&ty.kind, types.definitions))
}

/// Whether `written` and `read` are two places for certain, so a write into
/// `written` leaves `read` as it was: they part at a field of their own
/// ([`parts_at_own_field`]), or, where every instance `read` steps through is
/// a resource no other name holds, they part once indexes that may be equal
/// are taken for the same one: at such a field, or at two different constant
/// indexes into a list or an array ([`ConstantLocals`]).
pub(super) fn parts_from(
    written: &Place,
    read: &Place,
    (types, constants): (&PlaceTypes, &ConstantLocals),
    resources: &ResourceTypes,
) -> bool {
    if written.local != read.local {
        return false;
    }
    if parts_at_own_field(written, read, types) {
        return true;
    }
    if !reads_through_resources(read, types, resources) {
        return false;
    }
    let steps = written.projection.iter().zip(&read.projection);
    let parting = (steps.enumerate()).find(|(_, steps)| match steps {
        (PlaceElem::Index(one, _), PlaceElem::Index(other, _)) => constants.differ(*one, *other),
        (one, other) => one != other,
    });
    let Some((depth, steps)) = parting else {
        return false;
    };
    let container = Place {
        local: read.local,
        projection: read.projection[..depth].to_vec(),
    };
    (types.declared(&container)).is_some_and(|ty| match steps {
        (PlaceElem::Field(_), PlaceElem::Field(_)) => {
            holds_fields_apart(&ty.kind, types.definitions)
        }
        (PlaceElem::Index(..), PlaceElem::Index(..)) => holds_elements_apart(&ty.kind),
        (
            PlaceElem::Field(_)
            | PlaceElem::Index(..)
            | PlaceElem::VariantField { .. }
            | PlaceElem::Deref,
            _,
        ) => false,
    })
}

/// Whether a value of `kind` holds the elements at two different indexes in
/// two slots: a list or an array.
fn holds_elements_apart(kind: &TypeKind) -> bool {
    match kind.as_builtin_collection() {
        Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array) => true,
        Some(BuiltinCollectionKind::Map | BuiltinCollectionKind::Set) | None => false,
    }
}

/// Whether `read` reaches a value inside `place`: it starts at the same
/// local and runs on past `place`'s projection.
fn runs_through(read: &Place, place: &Place) -> bool {
    read.local == place.local
        && read.projection.len() > place.projection.len()
        && read.projection.starts_with(&place.projection)
}

/// The class and the field of every step `place` takes through a field of a
/// class instance, outermost first.
fn class_fields(place: &Place, types: &PlaceTypes) -> Vec<(String, usize)> {
    (place.projection.iter().enumerate())
        .filter_map(|(depth, step)| {
            let PlaceElem::Field(field) = step else {
                return None;
            };
            let holder = Place {
                local: place.local,
                projection: place.projection[..depth].to_vec(),
            };
            let kind = types.declared(&holder)?.kind;
            if !is_class_instance(&kind, types.definitions) {
                return None;
            }
            let TypeKind::Custom(class, _) = kind else {
                return None;
            };
            Some((class, *field))
        })
        .collect()
}

/// Whether every class instance `place` steps through a field of, on its
/// way from its root, is a resource, which no other name holds. A step this
/// rule cannot type is taken through an instance others may hold.
pub(super) fn reads_through_resources(
    place: &Place,
    types: &PlaceTypes,
    resources: &ResourceTypes,
) -> bool {
    (0..place.projection.len()).all(|depth| {
        let container = Place {
            local: place.local,
            projection: place.projection[..depth].to_vec(),
        };
        let Some(ty) = types.declared(&container) else {
            return false;
        };
        let is_class_field = matches!(place.projection[depth], PlaceElem::Field(_))
            && is_class_instance(&ty.kind, types.definitions);
        !is_class_field || resources.holds_at_every_instance(&ty.kind)
    })
}

/// Whether `statement` changes one of `owners`: writes, ends, releases or
/// retains it whole, or reads it other than through a projection.
fn statement_changes(statement: &Statement, owners: &[Local]) -> bool {
    match &statement.kind {
        StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
            owners.contains(&dest.local) || rvalue_changes(rvalue, owners)
        }
        StatementKind::StorageLive(place)
        | StatementKind::StorageDead(place, _)
        | StatementKind::DecRef(place)
        | StatementKind::Dealloc(place) => owners.contains(&place.local),
        StatementKind::IncRef(place) => {
            owners.contains(&place.local) && place.projection.is_empty()
        }
        StatementKind::Nop | StatementKind::ReadHeader(_) => false,
    }
}

/// Whether `rvalue` moves, copies whole or takes the address of one of
/// `owners`. A read through a projection and a length leave it as it was.
fn rvalue_changes(rvalue: &Rvalue, owners: &[Local]) -> bool {
    let operand_changes = |operand: &Operand| operand_changes(operand, owners);
    match rvalue {
        Rvalue::Use(operand) => operand_changes(operand),
        Rvalue::UnaryOp(_, operand) | Rvalue::Cast(operand, _) => operand_changes(operand),
        Rvalue::BinaryOp(_, left, right) => operand_changes(left) || operand_changes(right),
        Rvalue::Aggregate(_, operands) | Rvalue::MathIntrinsic(_, operands) => {
            operands.iter().any(operand_changes)
        }
        Rvalue::Ref(place) => owners.contains(&place.local),
        Rvalue::Len(_) | Rvalue::SameClass(..) | Rvalue::ConstantTable(_) => false,
        Rvalue::GpuIntrinsic(_) | Rvalue::AtomicOp { .. } => {
            let mut mentions = Mentions::default();
            mentions.visit_rvalue(rvalue, BasicBlock(0));
            mentions.locals.iter().any(|local| owners.contains(local))
        }
    }
}

/// Whether `operand` moves one of `owners`, or copies one whole.
fn operand_changes(operand: &Operand, owners: &[Local]) -> bool {
    match operand {
        Operand::Copy(place) => owners.contains(&place.local) && place.projection.is_empty(),
        Operand::Move(place) => owners.contains(&place.local),
        Operand::Constant(_) | Operand::Function(_) => false,
    }
}

/// Whether `terminator` changes one of `owners`: writes it, launches a kernel
/// over it, or hands it to a call other than lent by copy to a runtime entry
/// point that only reads it or only asks whether it is shared
/// ([`asks_whether_shared`]), or to a quiet function or method of the program
/// ([`lends_to_quiet_callee`]). Any other method may write its receiver in
/// place, by the count its caller hands it (`RECEIVER_UNIQUE`), and so free
/// what a borrow reads; any other callee may reach the owner another way.
fn terminator_changes(
    terminator: &Terminator,
    owners: &[Local],
    hands_a_word: impl Fn(&Operand) -> bool,
) -> bool {
    let (func, args, arg_modes, destination) = match &terminator.kind {
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            destination,
            ..
        } => (Some(func), args, arg_modes, destination),
        TerminatorKind::VirtualCall {
            args,
            arg_modes,
            destination,
            ..
        } => (None, args, arg_modes, destination),
        TerminatorKind::SwitchInt { discr, .. } => return operand_changes(discr, owners),
        TerminatorKind::GpuLaunch { .. } => {
            return mentioned_locals(terminator)
                .iter()
                .any(|local| owners.contains(local))
        }
        TerminatorKind::Goto { .. } | TerminatorKind::Return | TerminatorKind::Unreachable => {
            return false
        }
    };
    let names_owner =
        |operand: &Operand| operand.place().is_some_and(|p| owners.contains(&p.local));
    let lends = |position: usize, arg: &Operand| {
        matches!(arg, Operand::Copy(_))
            && arg_mode(arg_modes, position) == ArgMode::Borrowed
            && (only_reads(func, position)
                || asks_whether_shared(func, position)
                || lends_to_quiet_callee(terminator)
                || hands_a_word(arg))
    };
    owners.contains(&destination.local)
        || func.is_some_and(names_owner)
        || args
            .iter()
            .enumerate()
            .any(|(position, arg)| names_owner(arg) && !lends(position, arg))
}

/// Whether `arg` reads, through a projection, a value held as a word with no
/// count (`a.val`): lent by copy, it hands its callee that word, which
/// reaches nothing the place it was read out of holds.
fn hands_a_word(body: &Body, types: &PlaceTypes, arg: &Operand) -> bool {
    let Operand::Copy(place) = arg else {
        return false;
    };
    !place.projection.is_empty()
        && types
            .declared(place)
            .is_some_and(|ty| !body.is_block(&ty.kind) && body.value_layout(&ty.kind).is_none())
}

/// Whether `terminator` is a direct call to a function or method of the
/// program stamped quiet (`CallFlags::quiet`). A quiet callee stores nothing
/// rooted at a parameter, hands none to a runtime entry point writing counted
/// contents in place, and calls nothing that does
/// ([`crate::mir::analysis::heap_effects`]), so every argument it is lent —
/// its receiver or any other — is only read: what a borrow reads out of it
/// stays alive.
fn lends_to_quiet_callee(terminator: &Terminator) -> bool {
    let TerminatorKind::Call { func, flags, .. } = &terminator.kind else {
        return false;
    };
    let is_program_symbol = func
        .called_symbol()
        .is_some_and(|symbol| !symbol.is_runtime());
    is_program_symbol && flags.quiet
}

/// Every local `terminator` names.
fn mentioned_locals(terminator: &Terminator) -> Vec<Local> {
    let mut mentions = Mentions::default();
    mentions.visit_terminator(BasicBlock(0), terminator);
    mentions.locals
}

/// Collects every local a MIR fragment names.
#[derive(Default)]
struct Mentions {
    locals: Vec<Local>,
}

impl Visitor for Mentions {
    fn visit_local(&mut self, local: Local, _context: PlaceContext, _location: BasicBlock) {
        self.locals.push(local);
    }
}

/// Where a place read out of a root is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// In the root's own value: every step is a value step.
    InValue,
    /// Behind a field of a class instance on the way, which every holder of
    /// the instance reaches and may replace.
    ThroughField,
}

/// How `place` is reached from its root, through value steps — an element of
/// a list or an array, a field of a struct, a tuple, an optional or an enum —
/// and fields of class instances, the root itself being inside its own value;
/// `None` for a place with a dereference or a field of a value whose holder
/// is not known. `declared`
/// gives the declared type of each place on the way.
pub(crate) fn reach_of(
    place: &Place,
    declared: impl Fn(&Place) -> Option<Type>,
    definitions: &HashMap<String, TypeDefinition>,
) -> Option<Reach> {
    place
        .projection
        .iter()
        .enumerate()
        .try_fold(Reach::InValue, |reach, (depth, step)| {
            let container = Place {
                local: place.local,
                projection: place.projection[..depth].to_vec(),
            };
            let ty = declared(&container)?;
            if is_value_step(&ty.kind, step, definitions) {
                Some(reach)
            } else {
                let is_class_field =
                    matches!(step, PlaceElem::Field(_)) && is_class_instance(&ty.kind, definitions);
                is_class_field.then_some(Reach::ThroughField)
            }
        })
}

/// Whether a value of `kind` is an instance of a class of the program, other
/// than a built-in collection.
fn is_class_instance(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    let TypeKind::Custom(name, _) = kind else {
        return false;
    };
    kind.as_builtin_collection().is_none()
        && matches!(definitions.get(name), Some(TypeDefinition::Class(_)))
}

/// Whether `step` out of a value of `container` reaches a part of that value
/// rather than something it refers to.
fn is_value_step(
    container: &TypeKind,
    step: &PlaceElem,
    definitions: &HashMap<String, TypeDefinition>,
) -> bool {
    match step {
        // A tuple's element picked by a run-time index is one of its fields.
        PlaceElem::Index(_, _) => {
            matches!(container, TypeKind::Tuple(_))
                || matches!(
                    container.as_builtin_collection(),
                    Some(BuiltinCollectionKind::List | BuiltinCollectionKind::Array)
                )
        }
        PlaceElem::Field(_) | PlaceElem::VariantField { .. } => {
            holds_fields_by_value(container, definitions)
        }
        PlaceElem::Deref => false,
    }
}

/// Whether a field of a value of `kind` is part of that value: an optional's
/// payload, a tuple's element, a struct's field or an enum's payload.
fn holds_fields_by_value(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    match kind {
        TypeKind::Option(_) | TypeKind::Tuple(_) => true,
        TypeKind::Custom(name, _) => {
            kind.as_builtin_collection().is_none()
                && match definitions.get(name) {
                    Some(TypeDefinition::Struct(_) | TypeDefinition::Enum(_)) => true,
                    Some(
                        TypeDefinition::Class(_)
                        | TypeDefinition::Trait(_)
                        | TypeDefinition::Generic(_)
                        | TypeDefinition::Alias(_),
                    )
                    | None => false,
                }
        }
        TypeKind::Int
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::I128
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::U128
        | TypeKind::Float
        | TypeKind::F16
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::String
        | TypeKind::Boolean
        | TypeKind::Identifier
        | TypeKind::RawPtr
        | TypeKind::List(_)
        | TypeKind::Array(_, _)
        | TypeKind::Map(_, _)
        | TypeKind::Set(_)
        | TypeKind::Result(_, _)
        | TypeKind::Future(_)
        | TypeKind::Function(_)
        | TypeKind::Generic(_, _)
        | TypeKind::Meta(_)
        | TypeKind::Void
        | TypeKind::Error
        | TypeKind::Linear(_)
        | TypeKind::OneOf(_) => false,
    }
}
