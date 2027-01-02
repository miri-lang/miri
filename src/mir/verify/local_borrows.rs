// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks every local a body records as borrowing ([`OwnershipFacts::borrowed_locals`])
//! against the body itself, after every reference-counting pass has run.
//!
//! A borrowed local holds no reference of its own: it reads a value out of a
//! place the body owns and relies on that place to keep the value alive. The
//! record is not trusted. Each entry is checked again from the MIR, by an
//! access classification of its own:
//!
//! - the local is one the body owns, holding a counted value and no device
//!   buffer, and every definition of it copies a projected place — or a
//!   whole local, into a temporary the compiler made, or into a binding the
//!   program wrote from a local recorded as borrowing, whose owners it then
//!   shares; beside such a copy a temporary the compiler made may be given
//!   the absent value, which holds no reference; a value whose release runs a
//!   drop hook borrows like any other,
//!   its owner running the hook;
//! - that place is reached from a counted local the body owns, or a counted
//!   parameter other than an `out` one — never a capture or a local whose
//!   address is taken — through value steps and class fields only;
//! - the local is never rebound, released, written into a call's result,
//!   handed to a runtime entry point that keeps it or asks whether it is
//!   shared, passed `out`, handed by `move` to a position its callee owns,
//!   or launched over; and unless its
//!   type is a reference by design (an optional laid out as its payload's own
//!   pointer counting as its payload), never written through nor handed to any
//!   callee but a runtime entry point that only reads it or a function of the
//!   program its caller found harmless ([`super::callee_effects`]), which
//!   writes no parameter, its receiver included — except that a value
//!   a write copies (`type_facts::unsharing`) may be lent whole, by copy, to a
//!   function of the program or to a method past its receiver, since a body
//!   writing such a parameter binds a copy of it on entry. One held as its
//!   bytes that holds a resource may be lent so to a function value and to a
//!   virtual method past its receiver as well, since it has one holder and no
//!   body writes what it is lent. A method's receiver
//!   gets no copy: a write through it relies on the caller's copy-on-write, or
//!   checks that it arrived unique (`RECEIVER_UNIQUE`), and a borrowed value's
//!   count is its owner's;
//! - on every path from a definition to the end of its storage, its owner —
//!   and, for a borrow read out of another borrowed local, that local's owners,
//!   though the end of that local's own storage releases nothing and changes
//!   nothing it reads —
//!   is only read through a projection, retained through one, asked whether
//!   it is shared, or lent by copy
//!   to a runtime entry point that only reads it or to a function of the
//!   program its caller found harmless ([`super::callee_effects`]), which
//!   stores into nothing but its own locals, or lent by copy a value read out
//!   of it held as a word with no count, which reaches nothing it holds; a copy built out of a place's
//!   own fields — an owner whole or a field path into it — and written
//!   straight back into it, the place released between, leaves every field
//!   value where it was ([`writes_back_a_copy`]) when the borrow reads the
//!   owner only strictly inside that place; the end of a lent parameter's
//!   binding leaves its caller's reference in place; a store into or release
//!   of an owner that parts from every place copied out of it on the way at a
//!   field of a tuple, a struct or a class instance ([`parts_at_own_field`])
//!   leaves the value where it was, and is harmful only through a drop hook
//!   the value it releases may run, unless every owner is reached only
//!   through the places read out of it and every class instance on the way
//!   is a resource ([`steps_only_through_resources`]): the hook receives only
//!   the released value, which cannot hold an instance with one owner. Under
//!   that condition a call handed nothing that names an owner's value —
//!   copies of such places, the borrow, a local copied only out of it, a
//!   word, or a local no operation ties to an owner ([`super::owner_paths`]),
//!   its result stored into none ([`hands_over_an_owner`]) — leaves the value
//!   where it was, and a release of a value no owner roots, or a store into a
//!   whole local of the body's own, is harmless. So is a store through any
//!   other name, and a call whose overwritten slots are known
//!   ([`super::receiver_overwrites`]), when the types show that no slot it
//!   overwrites is one the borrow reads through
//!   ([`Range::leaves_read_path`]): a method replacing its own field while it
//!   reads a resource it is lent;
//! - an entry a runtime getter lends out of a collection
//!   ([`RuntimeEffect::hands_back_a_borrow`]) holds no reference of its own: a
//!   borrow read out of one counts the locals holding the collection among
//!   its owners, and other code may reach it; a binding the program wrote may
//!   copy one whole, as it may a borrowed local;
//! - when what it reads is reached through a class field, out of a
//!   parameter (a lent parameter's whole value excepted, which its caller
//!   holds for the whole call) or out of a lent entry — directly or through
//!   a borrowed parent — every operation on such a path is harmless by the verifiers'
//!   own rule ([`super::callee_effects`]), with the calls to the program its
//!   caller found harmless by that rule: never the pass's own answer,
//!   the `CallFlags::quiet` stamp on a call, and with none every such call is taken as harmful;
//! - every owner it shows is recorded, since RC elision keeps the retains of
//!   exactly the recorded owners.
//!
//! What a runtime entry point does to its arguments is read from the record
//! its call carries, the ground truth both this check and the inference use. The
//! type predicates — how a step reaches what it reads and whether a type is
//! a reference by design — are worked out again here
//! ([`super::borrow_reach`]), never asked of the inference, so a defect in
//! one is caught by the other.
//!
//! An entry that passes is a borrow, and the ownership check leaves the local
//! untracked, as it does a borrowed parameter. One that fails is a violation.

use super::borrow_reach::{
    borrowed_slot, instance_fields, is_reference_by_design, may_share_an_instance, parts_from,
    reach_of, steps_only_through_resources, Reach,
};
use super::callee_effects::BodyHarm;
use super::owner_paths::{names_nothing, OwnerPaths};
use super::receiver_overwrites::CreditedCalls;
use super::{local_display_name, VerificationViolation};
use crate::ast::literal::Literal;
use crate::ast::types::{Type, TypeKind};
use crate::mir::facts::OwnershipFacts;
use crate::mir::option_layout::{is_nullable_pointer_optional, OptionalLayers};
use crate::mir::place::{PlaceContext, PlaceElem};
use crate::mir::place_type::PlaceTypes;
use crate::mir::terminator::{arg_mode, ArgMode, Terminator, TerminatorKind};
use crate::mir::type_facts::unsharing::{
    is_copied_on_entry, is_resource_held_as_bytes, rebuilt_place,
};
use crate::mir::type_facts::DropHookReach;
use crate::mir::visitor::Visitor;
use crate::mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, Local, Operand, Place, Rvalue, Statement,
    StatementKind,
};
use crate::runtime_effects::RuntimeEffect;
use crate::type_checker::context::TypeDefinition;
use crate::type_checker::copy_judgement::copy_shares_elements;
use std::collections::{HashMap, HashSet};

/// How a statement or terminator reaches a local.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Read through a projection, or its length taken.
    ProjectedRead,
    /// Copied whole.
    WholeRead,
    /// Moved out of, in an rvalue.
    Moved,
    /// Given a value whole by an assignment.
    Defined,
    /// Rebound whole, releasing what it held.
    Rebound,
    /// Written through a projection.
    WrittenThrough,
    /// Written by a call, as its destination.
    CallResult,
    /// Retained whole.
    Retained,
    /// Retained through a projection.
    ProjectedRetain,
    /// Released or deallocated.
    Released,
    /// Its storage started or ended.
    Storage,
    /// Its address taken.
    AddressTaken,
    /// Handed to a runtime entry point that only reads it
    /// ([`RuntimeEffect::only_reads`]), or called as a closure.
    ReadByCallee,
    /// Lent whole, by copy, to a parameter of a function of the program or of
    /// a method past its receiver: a body writing such a parameter binds a
    /// copy of it on entry when its type is one a write copies.
    LentToEntryCopy,
    /// Lent whole, by copy, to a function value or to a virtual method past
    /// its receiver, a body the call does not name, or handed over by a copy
    /// the call retains first, to any body but a method's as its receiver.
    /// A body of the program binds a copy on entry as
    /// [`Access::LentToEntryCopy`] says.
    HandedToAnyBody,
    /// Handed to any other callee — a method as its receiver, or any callee
    /// by move or owned. A method writes its
    /// receiver in place, by the count its caller hands it
    /// (`RECEIVER_UNIQUE`).
    MayBeWritten,
    /// Copied whole into a container a runtime entry point stores it in,
    /// passed [`ArgMode::Donated`]: the call retains it first, so the
    /// container's reference is its own and the value is only read.
    Stored,
    /// Its count read by a runtime entry point asking whether it is shared
    /// ([`RuntimeEffect::asks_whether_shared`]), and nothing else. A borrow's
    /// count is its owner's, so the answer about a borrow is wrong; an
    /// owner's own count is its own, and the question changes nothing.
    CountAsked,
    /// Handed to a call any other way, or to a kernel launch.
    Handed,
}

/// Every local `body` records as borrowing that the body bears out, and a
/// violation for each record it does not. `credited` is what the verifiers'
/// own rules found of the body's calls; `None` takes every call to the
/// program as harmful.
pub(super) fn held_borrows(
    body: &Body,
    ownership: &OwnershipFacts,
    credited: Option<&CreditedCalls>,
) -> (HashSet<Local>, Vec<VerificationViolation>) {
    let mut held = HashSet::new();
    let mut violations = Vec::new();
    if ownership.borrowed_locals.is_empty() {
        return (held, violations);
    }
    let hooks = DropHookReach::new(body.rc_classifier.definitions(), &body.resource_types);
    let mut checker = Checker {
        body,
        ownership,
        harm: BodyHarm::of(body, &hooks, credited.map(|calls| &calls.harmless)),
        overwritten: credited.map(|calls| &calls.overwritten),
        paths: OwnerPaths::of(body),
        entries: entry_collections(body),
        decided: HashMap::new(),
        deciding: HashMap::new(),
    };
    let mut records: Vec<(&Local, &Vec<Local>)> = ownership.borrowed_locals.iter().collect();
    records.sort_unstable_by_key(|(local, _)| local.0);
    for (&local, recorded) in records {
        match checker.refusal(local, recorded) {
            None => {
                held.insert(local);
            }
            Some(reason) => violations.push(VerificationViolation {
                local,
                local_name: local_display_name(body, local),
                message: format!(
                    "recorded as borrowing from {} without its own reference, but {reason}",
                    owner_names(recorded)
                ),
            }),
        }
    }
    (held, violations)
}

/// Every record of a borrowed local in `body` the body does not bear out,
/// with `credited` as for [`held_borrows`].
pub fn verify_local_borrows(
    body: &Body,
    ownership: &OwnershipFacts,
    credited: Option<&CreditedCalls>,
) -> Vec<VerificationViolation> {
    held_borrows(body, ownership, credited).1
}

/// The owners a borrow's value is held by, the places read out of them on
/// the way to it, and whether other code may reach it — through a class
/// field or out of a parameter.
#[derive(Clone)]
struct Owners {
    locals: Vec<Local>,
    /// Each place a definition on the way copies, rooted at one of `locals`,
    /// and the place of each collection an entry on the way is lent from.
    read: Vec<Place>,
    is_exposed: bool,
    /// The owners recorded as borrowing themselves, each checked as a borrow
    /// of its own: the end of its storage releases nothing.
    borrowed: Vec<Local>,
}

/// Checks records, remembering each local decided, so a borrow out of a
/// borrowed local reads that local's owners once.
struct Checker<'b> {
    body: &'b Body,
    ownership: &'b OwnershipFacts,
    /// Which operations are harmless.
    harm: BodyHarm<'b>,
    /// The slots each call overwrites, where they are known.
    overwritten: Option<&'b HashMap<BasicBlock, Vec<Place>>>,
    /// Which locals may name an owner's value.
    paths: OwnerPaths<'b>,
    /// Each local holding an entry a collection lends, with the places of
    /// the collections it is lent from.
    entries: HashMap<Local, Vec<Place>>,
    /// `None` while a local is being decided, so a cycle of reads is refused,
    /// but for a read of a local's own earlier value ([`Self::deciding`]).
    decided: HashMap<Local, Option<Option<Owners>>>,
    /// Each local whose definitions reading out of its own earlier value,
    /// around a loop, are being checked, with the owners its other
    /// definitions show: they hold that value.
    deciding: HashMap<Local, Owners>,
}

impl Checker<'_> {
    /// Why the record that `local` borrows from the `recorded` owners does
    /// not hold, or `None` when it does. Every owner the body shows must be
    /// recorded: RC elision keeps the retains of exactly those.
    fn refusal(&mut self, local: Local, recorded: &[Local]) -> Option<String> {
        if let Some(reason) = self.local_refusal(local) {
            return Some(reason);
        }
        let Some(Owners { locals: owners, .. }) = self.owners(local) else {
            return Some(
                "an owner of what it reads changes while it holds the value, or is not a \
                 counted local or parameter reached through value steps and class fields"
                    .to_string(),
            );
        };
        owners
            .iter()
            .find(|owner| !recorded.contains(owner))
            .map(|owner| format!("its owner {owner} is not recorded"))
    }

    /// Why `local` itself cannot borrow, whatever it reads.
    fn local_refusal(&self, local: Local) -> Option<String> {
        let body = self.body;
        let decl = &body.local_decls[local.0];
        if local.0 <= body.arg_count || body.captures.env_capture_locals.contains(&local) {
            return Some("it is a parameter, a capture or the return slot".to_string());
        }
        if !body.holds_counted_local(local) || decl.device_handle.is_some() {
            return Some("it holds no counted host value".to_string());
        }
        if definitions_of(body, self.ownership, local).is_none() {
            return Some(
                "a definition of it is not a copy of a projected place, or of a whole local into a temporary"
                    .to_string(),
            );
        }
        let writes = written_as(body, &decl.ty);
        credited_accesses_in(body, &self.harm)
            .find(|(accessed, access)| *accessed == local && refuses(*access, writes))
            .map(|(_, access)| format!("the body reaches it as {access:?}"))
    }

    /// The owners whose value `local` holds while it borrows, when every one
    /// of them stays unchanged over its range; `None` when it does not borrow.
    ///
    /// A local's earlier value, read around a loop while the local's own
    /// definitions are checked, is held by the owners its other definitions
    /// show. A local every definition of which reads its own earlier value
    /// is checked after the local on the cycle that reads out of something
    /// else too.
    fn owners(&mut self, local: Local) -> Option<Owners> {
        if let Some(partial) = self.deciding.get(&local) {
            let mut owners = partial.clone();
            owners.locals.insert(0, local);
            owners.borrowed.insert(0, local);
            return Some(owners);
        }
        if let Some(decided) = self.decided.get(&local) {
            return decided.clone().flatten();
        }
        if let Some(entry) = self.unstarted_cycle_entry(local) {
            self.owners(entry);
            if let Some(decided) = self.decided.get(&local) {
                return decided.clone().flatten();
            }
        }
        self.decided.insert(local, None);
        let answer = self.settle(local);
        self.decided.insert(local, Some(answer.clone()));
        answer
    }

    /// For a local every definition of which reads, around a loop, out of
    /// its own earlier value, the local on that cycle reading out of
    /// something else too, when it is not being checked yet.
    fn unstarted_cycle_entry(&self, local: Local) -> Option<Local> {
        let (body, ownership) = (self.body, self.ownership);
        let sources = sources_of(body, ownership, local);
        let all_cyclic = !sources.is_empty()
            && (sources.iter()).all(|source| reads_back_to(body, ownership, *source, local));
        if !all_cyclic {
            return None;
        }
        let mut pending = sources;
        let mut seen = HashSet::new();
        while let Some(candidate) = pending.pop() {
            if candidate == local || !seen.insert(candidate) {
                continue;
            }
            let candidate_sources = sources_of(body, ownership, candidate);
            let on_cycle = reads_back_to(body, ownership, candidate, local);
            let reads_off_it = (candidate_sources.iter())
                .any(|source| !reads_back_to(body, ownership, *source, candidate));
            if on_cycle && reads_off_it {
                return (!self.decided.contains_key(&candidate)).then_some(candidate);
            }
            pending.extend(candidate_sources);
        }
        None
    }

    fn settle(&mut self, local: Local) -> Option<Owners> {
        let (body, ownership) = (self.body, self.ownership);
        let mut all = Owners {
            locals: Vec::new(),
            read: Vec::new(),
            is_exposed: false,
            borrowed: Vec::new(),
        };
        let (cyclic, acyclic): (Vec<_>, Vec<_>) = (definitions_of(body, ownership, local)?)
            .into_iter()
            .partition(|(_, source)| reads_back_to(body, ownership, source.local, local));
        for definition in acyclic.iter().cloned() {
            self.check_definition(local, definition, &mut all)?;
        }
        if cyclic.is_empty() {
            return Some(all);
        }
        let is_entry = !acyclic.is_empty();
        if is_entry {
            self.deciding.insert(local, all.clone());
        }
        let checked = (cyclic.into_iter())
            .try_for_each(|definition| self.check_definition(local, definition, &mut all));
        self.deciding.remove(&local);
        checked.map(|()| all)
    }

    /// Checks one definition of `local`, reading `source` at `site`, into
    /// `all`: whether its owners stay over its range, and who they are.
    /// `local` is never an owner of its own: what it reads of its earlier
    /// value, its other owners hold.
    fn check_definition(
        &mut self,
        local: Local,
        (site, source): ((usize, usize), Place),
        all: &mut Owners,
    ) -> Option<()> {
        let body = self.body;
        if !is_root(body, source.local) {
            return None;
        }
        let reach = reach_of(body, &source)?;
        let mut owners = vec![source.local];
        let mut borrowed = Vec::new();
        let mut read = Vec::new();
        let mut read_exposed =
            reach == Reach::ThroughField || reads_out_of_a_parameter(body, &source);
        if let Some(collections) = self.entries.get(&source.local) {
            owners.extend(collections.iter().map(|place| place.local));
            read.extend(collections.iter().cloned());
            read_exposed = true;
        } else if self.ownership.is_borrowed(source.local) {
            let parents = self.owners(source.local)?;
            borrowed.push(source.local);
            borrowed.extend(parents.borrowed);
            owners.extend(parents.locals);
            read.extend(parents.read);
            read_exposed |= parents.is_exposed;
        }
        read.push(source);
        owners.retain(|owner| *owner != local);
        borrowed.retain(|owner| *owner != local);
        let range = Range {
            local,
            site,
            owners: &owners,
            borrowed: &borrowed,
            read: &read,
        };
        let others = read_exposed.then_some(OtherPaths {
            names: &self.paths,
            overwritten: self.overwritten,
        });
        if !stays_over_range(body, self.ownership, &range, &self.harm, others) {
            return None;
        }
        all.locals.extend(owners);
        all.borrowed.extend(borrowed);
        all.read.extend(read);
        all.is_exposed |= read_exposed;
        Some(())
    }
}

/// The locals the definitions of `local`, recorded as borrowing, copy out
/// of; none for any other local.
fn sources_of(body: &Body, ownership: &OwnershipFacts, local: Local) -> Vec<Local> {
    if !ownership.is_borrowed(local) {
        return Vec::new();
    }
    (definitions_of(body, ownership, local).into_iter().flatten())
        .map(|(_, source)| source.local)
        .collect()
}

/// Whether a copy out of `start` reads, through the borrowed locals on the
/// way, out of `target`'s own value.
fn reads_back_to(body: &Body, ownership: &OwnershipFacts, start: Local, target: Local) -> bool {
    let mut pending = vec![start];
    let mut seen = HashSet::new();
    while let Some(local) = pending.pop() {
        if local == target {
            return true;
        }
        if seen.insert(local) {
            pending.extend(sources_of(body, ownership, local));
        }
    }
    false
}

/// Each local `body` holds an entry in that a call lends out of a collection
/// ([`crate::mir::lent_entry`]), with the place of every collection it is
/// read from: the entry holds no reference, so a change to that collection
/// may free it.
fn entry_collections(body: &Body) -> HashMap<Local, Vec<Place>> {
    let mut entries: HashMap<Local, Vec<Place>> = HashMap::new();
    let lent = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .filter_map(|terminator| crate::mir::lent_entry(&terminator.kind));
    for (entry, collection) in lent {
        let places = entries.entry(entry).or_default();
        places.extend(collection.filter(|place| place.local != entry).cloned());
    }
    entries
}

/// The locals `owners` names, as a finding spells them.
fn owner_names(owners: &[Local]) -> String {
    owners
        .iter()
        .map(Local::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// How a write reaches a value of some type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writes {
    /// A reference by design: a write changes what every holder sees, and
    /// asks no count.
    Shared,
    /// A value a write copies first, and a callee writing a parameter of it
    /// copies on entry.
    CopiedOnEntry,
    /// A value held as its bytes that holds a resource: it has one holder,
    /// and no body, named at the call or not, writes one it is lent.
    OneHolder,
    /// Any other value, which a callee may write in place by its count.
    InPlace,
}

/// How a write reaches a value of type `ty` held in `body`. An optional laid
/// out as its payload's own pointer is that very pointer, so it is written as
/// its payload is.
fn written_as(body: &Body, ty: &Type) -> Writes {
    let scope = body.layout_scope();
    let layers = OptionalLayers::of(&ty.kind, scope);
    let kind = if is_nullable_pointer_optional(&ty.kind, scope) {
        layers.value.as_ref()
    } else {
        &ty.kind
    };
    if is_reference_by_design(kind, scope.definitions) {
        Writes::Shared
    } else if is_resource_held_as_bytes(body, ty) {
        Writes::OneHolder
    } else if is_copied_on_entry(body, ty) {
        Writes::CopiedOnEntry
    } else {
        Writes::InPlace
    }
}

/// Whether `access` to a candidate borrow whose value `writes` reach
/// refuses it.
fn refuses(access: Access, writes: Writes) -> bool {
    match access {
        Access::Rebound
        | Access::CallResult
        | Access::Released
        | Access::AddressTaken
        | Access::CountAsked
        | Access::Handed => true,
        Access::WrittenThrough | Access::MayBeWritten => writes != Writes::Shared,
        Access::LentToEntryCopy => writes == Writes::InPlace,
        Access::HandedToAnyBody => matches!(writes, Writes::CopiedOnEntry | Writes::InPlace),
        Access::ProjectedRead
        | Access::WholeRead
        | Access::Moved
        | Access::Defined
        | Access::Retained
        | Access::ProjectedRetain
        | Access::Storage
        | Access::ReadByCallee
        | Access::Stored => false,
    }
}

/// Whether `access` to an owner leaves the value it holds where it was.
fn leaves_owner(access: Access) -> bool {
    match access {
        Access::ProjectedRead
        | Access::ProjectedRetain
        | Access::ReadByCallee
        | Access::CountAsked => true,
        Access::WholeRead
        | Access::Moved
        | Access::Defined
        | Access::Rebound
        | Access::WrittenThrough
        | Access::CallResult
        | Access::Retained
        | Access::Released
        | Access::Storage
        | Access::AddressTaken
        | Access::LentToEntryCopy
        | Access::HandedToAnyBody
        | Access::MayBeWritten
        | Access::Stored
        | Access::Handed => false,
    }
}

/// Each definition of `local` with the place it copies; `None` when one of
/// them is anything but a copy of a projected place, or of a whole local
/// into a temporary the compiler made, or into a binding the program wrote
/// from a local `ownership` records as borrowing, or one holding an entry a
/// collection lends — a second name for what that one reads, whose owners it
/// then shares — or from the slot holding
/// the binding's values of its own ([`crate::mir::LocalDecl::holds_for`]).
/// A rebinding by a copy is a definition like any other. A temporary given
/// the absent value holds nothing there, so that definition reads no place
/// and has no owner to check.
fn definitions_of(
    body: &Body,
    ownership: &OwnershipFacts,
    local: Local,
) -> Option<Vec<((usize, usize), Place)>> {
    let mut reads = Vec::new();
    for (block, data) in body.basic_blocks.iter().enumerate() {
        for (index, statement) in data.statements.iter().enumerate() {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                continue;
            };
            if *dest != Place::new(local) {
                continue;
            }
            let source = match rvalue {
                Rvalue::Use(Operand::Copy(source)) => source,
                Rvalue::Use(Operand::Constant(constant))
                    if constant.literal == Literal::None
                        && matches!(statement.kind, StatementKind::Assign(..))
                        && !body.local_decls[local.0].is_user_variable =>
                {
                    continue
                }
                Rvalue::Cast(operand, ty) => viewed_place(body, operand, ty)?,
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
                | Rvalue::ConstantTable(_) => return None,
            };
            let is_owner_slot = body.local_decls[source.local.0].holds_for == Some(local);
            let names_an_owner = || {
                source.local == local
                    || (!ownership.is_borrowed(source.local)
                        && !is_owner_slot
                        && !holds_lent_entry(body, source.local))
            };
            if source.projection.is_empty()
                && body.local_decls[local.0].is_user_variable
                && names_an_owner()
            {
                return None;
            }
            reads.push(((block, index), source.clone()));
        }
    }
    (!reads.is_empty()).then_some(reads)
}

/// The place a cast of `operand` to `ty` copies: a copy re-spelled at a
/// type whose value is that very pointer. That is an optional laid out as
/// its payload's own pointer, or a class or a trait seen in place of an
/// instance of a class that is a reference by design, which is one counted
/// pointer to its instance as every class or trait value is. Any other cast
/// may build a value of its own.
fn viewed_place<'o>(body: &Body, operand: &'o Operand, ty: &Type) -> Option<&'o Place> {
    let Operand::Copy(source) = operand else {
        return None;
    };
    let scope = body.layout_scope();
    let sees_an_instance = || {
        names_class_or_trait(&ty.kind, scope.definitions)
            && (PlaceTypes::of(body).declared(source))
                .is_some_and(|declared| is_reference_by_design(&declared.kind, scope.definitions))
    };
    (is_nullable_pointer_optional(&ty.kind, scope) || sees_an_instance()).then_some(source)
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

/// Whether every definition of `local` is a call lending it an entry out of a
/// collection ([`crate::mir::lent_entry`]), so it never holds a reference.
fn holds_lent_entry(body: &Body, local: Local) -> bool {
    let is_assigned = (body.basic_blocks.iter().flat_map(|data| &data.statements)).any(|statement| {
        matches!(&statement.kind, StatementKind::Assign(dest, _) | StatementKind::Reassign(dest, _)
            if *dest == Place::new(local))
    });
    let mut calls = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .filter(|terminator| {
            terminator
                .written_places()
                .any(|place| *place == Place::new(local))
        })
        .peekable();
    !is_assigned
        && calls.peek().is_some()
        && calls.all(|terminator| crate::mir::lent_entry(&terminator.kind).is_some())
}

/// Whether `root` holds a reference a borrow can rely on: a counted local the
/// body owns or a counted parameter other than an `out` one, never a capture,
/// a local holding a device buffer, or one whose address the body takes.
fn is_root(body: &Body, root: Local) -> bool {
    (root.0 > body.arg_count || is_parameter(body, root))
        && !body.captures.env_capture_locals.contains(&root)
        && body.holds_counted_local(root)
        && body.local_decls[root.0].device_handle.is_none()
        && !accesses_in(body)
            .any(|(local, access, _)| local == root && access == Access::AddressTaken)
}

/// Whether `local` is a parameter of `body` other than an `out` one.
fn is_parameter(body: &Body, local: Local) -> bool {
    let is_out = (local.0.checked_sub(1))
        .and_then(|index| body.signature.out_params.get(index))
        .copied()
        .unwrap_or(false);
    (1..=body.arg_count).contains(&local.0) && !is_out
}

/// Whether `source` reads a value other code may reach through a parameter
/// of `body`: a field or an element of one, which whatever else the caller
/// lent the parameter to may replace, or the whole value of the receiver or
/// of a parameter the body takes over. A lent parameter's whole value is its
/// caller's for the whole call, which nothing the body runs can release.
fn reads_out_of_a_parameter(body: &Body, source: &Place) -> bool {
    is_parameter(body, source.local)
        && (!source.projection.is_empty() || !body.is_lent_param(source.local))
}

/// Whether `statement` ends the binding of a parameter the body is lent:
/// its caller's reference still holds the value.
fn ends_lent_parameter(body: &Body, ownership: &OwnershipFacts, statement: &Statement) -> bool {
    matches!(&statement.kind, StatementKind::StorageDead(place, _)
        if place.projection.is_empty()
            && is_parameter(body, place.local)
            && !ownership.is_owned_param(place.local))
}

/// A borrow's range: the borrow, the definition it starts at, and the
/// owners that must stay as they were over it.
struct Range<'r> {
    local: Local,
    site: (usize, usize),
    owners: &'r [Local],
    /// The owners recorded as borrowing themselves, each checked as a borrow
    /// of its own. Ending one releases nothing, and what it reads stays held
    /// by the owners it borrows from, which are among `owners`: the end of
    /// its storage changes nothing the borrow reads, though the borrow is
    /// read past it.
    borrowed: &'r [Local],
    /// Every place copied out of an owner on the way to the borrow.
    read: &'r [Place],
}

impl Range<'_> {
    /// Whether `statement` ends the storage of an owner that borrows what it
    /// holds itself ([`Range::borrowed`]), which releases nothing.
    fn ends_borrowed_owner(&self, statement: &Statement) -> bool {
        matches!(&statement.kind, StatementKind::StorageDead(place, _)
            if place.projection.is_empty() && self.borrowed.contains(&place.local))
    }

    /// Whether overwriting the slot `slot` leaves every place the range reads
    /// as it was: beside them all, when it is rooted at an owner; otherwise
    /// when the last class field on its way is one no place read goes
    /// through, by any name — another field, or a field of a class no
    /// instance of which is one the places go through — and what it held
    /// cannot hold an instance they go through.
    fn leaves_read_path(&self, (body, harm): (&Body, &BodyHarm), slot: &Place) -> bool {
        if self.owners.contains(&slot.local) {
            return is_beside(body, slot, (self.owners, self.read));
        }
        let Some((class, field)) = instance_fields(body, slot).and_then(|mut steps| steps.pop())
        else {
            return false;
        };
        self.read.iter().all(|read| {
            instance_fields(body, read).is_some_and(|steps| {
                steps.iter().all(|(read_class, read_field)| {
                    let is_apart =
                        *read_field != field || !may_share_an_instance(body, read_class, &class);
                    is_apart && !harm.may_hold_instance(slot, read_class)
                })
            })
        })
    }

    /// Whether `statement` stores into a slot rooted at no owner that leaves
    /// every place the range reads as it was, by any name.
    fn is_stored_past(&self, (body, harm): (&Body, &BodyHarm), statement: &Statement) -> bool {
        let (StatementKind::Assign(slot, _) | StatementKind::Reassign(slot, _)) = &statement.kind
        else {
            return false;
        };
        !self.owners.contains(&slot.local)
            && self.is_out_of_hook_reach(body)
            && self.leaves_read_path((body, harm), slot)
    }

    /// Whether no drop hook run beside the places the range reads can reach
    /// them: each owner is reached only through a place read out of it and
    /// is no parameter, whose caller may lend it from a place the hook can
    /// write, unless it is a resource; and every class instance on the way
    /// has no holder but that chain ([`steps_only_through_resources`]). A
    /// hook receives only the value released and what that value holds.
    fn is_out_of_hook_reach(&self, body: &Body) -> bool {
        let has_no_other_holder = |owner: &Local| {
            !(1..=body.arg_count).contains(&owner.0)
                || (body.local_decls.get(owner.0))
                    .is_some_and(|decl| body.resource_types.holds_at_every_instance(&decl.ty.kind))
        };
        (self.owners.iter()).all(|owner| self.read.iter().any(|place| place.local == *owner))
            && self.owners.iter().all(has_no_other_holder)
            && (self.read.iter()).all(|place| steps_only_through_resources(body, place))
    }
}

/// Whether, on every path from the definition of the range's local at its
/// site to its last read, or to the end of its storage when that comes
/// first, each of its owners is reached only in
/// ways that leave it as it was, and — when other code may reach the value,
/// through the locals `others` finds — every operation that runs is harmless
/// by `harm`. A path reaching the body's end first does not end the range.
fn stays_over_range(
    body: &Body,
    ownership: &OwnershipFacts,
    range: &Range,
    harm: &BodyHarm,
    others: Option<OtherPaths>,
) -> bool {
    let Range {
        local,
        site,
        owners,
        ..
    } = *range;
    let loud = others.as_ref().map(|_| harm);
    let ahead = ReadAhead::of(body, local);
    let mut pending = vec![(site.0, site.1 + 1)];
    let mut visited = HashSet::new();
    'blocks: while let Some((block, from)) = pending.pop() {
        let data = &body.basic_blocks[block];
        for (index, statement) in data.statements.iter().enumerate().skip(from) {
            if ends_local(statement, local) || !ahead.is_read_from(block, index) {
                continue 'blocks;
            }
            if writes_back_a_copy(body, (&data.statements, index), range)
                || takes_its_own_back(body, statement, range)
            {
                continue;
            }
            if statement_breaks_range(body, ownership, statement, range, loud) {
                return false;
            }
        }
        if !ahead.is_read_from(block, data.statements.len()) {
            continue 'blocks;
        }
        let Some(terminator) = &data.terminator else {
            return false;
        };
        let at = BasicBlock(block);
        let is_loud = loud.is_some_and(|harm| !harm.is_harmless_terminator(at, terminator));
        let leaves_range =
            || call_leaves_range((body, ownership, harm), (at, terminator), range, &others);
        if matches!(terminator.kind, TerminatorKind::Return)
            || ((is_loud
                || (changes_owner(
                    credited_accesses(
                        body,
                        terminator,
                        harm.calls_harmless_program(at, terminator),
                    ),
                    (owners, range.borrowed),
                )) && !makes_an_owner_its_own(body, terminator, range))
                && !leaves_range())
        {
            return false;
        }
        pending.extend(
            (body.successors_while_live(terminator, local).into_iter())
                .filter(|successor| visited.insert(successor.0))
                .map(|successor| (successor.0, 0)),
        );
    }
    true
}

/// The ways code may reach a value a borrow reads that the body's own names
/// for its owners do not show.
struct OtherPaths<'p> {
    /// Which locals may name an owner's value.
    names: &'p OwnerPaths<'p>,
    /// The slots each call overwrites, where they are known.
    overwritten: Option<&'p HashMap<BasicBlock, Vec<Place>>>,
}

/// Whether the call `terminator` ending block `at` leaves what the range
/// reads as it was: the call lies beside every owner, or, when other code may
/// reach the value through the locals `others` finds, no hook it runs reaches
/// the read places, and it overwrites none of them or is handed no owner.
fn call_leaves_range(
    (body, ownership, harm): (&Body, &OwnershipFacts, &BodyHarm),
    (at, terminator): (BasicBlock, &Terminator),
    range: &Range,
    others: &Option<OtherPaths>,
) -> bool {
    let Some(paths) = others else {
        return is_call_beside(body, terminator, (range.owners, range.read));
    };
    range.is_out_of_hook_reach(body)
        && (overwrites_off_read_path((body, ownership, harm), (at, terminator), range, paths)
            || !hands_over_an_owner(body, ownership, (at, terminator), (range, paths.names)))
}

/// Whether the call `terminator` ending block `at` overwrites only slots off
/// every place the range reads ([`Range::leaves_read_path`]), takes no owner
/// by move and writes its results into none but beside what the range reads.
fn overwrites_off_read_path(
    (body, ownership, harm): (&Body, &OwnershipFacts, &BodyHarm),
    (at, terminator): (BasicBlock, &Terminator),
    range: &Range,
    paths: &OtherPaths,
) -> bool {
    let TerminatorKind::Call { args, .. } = &terminator.kind else {
        return false;
    };
    let takes_an_owner = args
        .iter()
        .any(|arg| matches!(arg, Operand::Move(place) if range.owners.contains(&place.local)));
    let writes_an_owner = (terminator.written_places()).any(|place| {
        range.owners.contains(&place.local) && !is_beside(body, place, (range.owners, range.read))
    });
    let slots = paths.overwritten.and_then(|calls| calls.get(&at));
    !takes_an_owner
        && !writes_an_owner
        && slots.is_some_and(|slots| {
            (slots.iter()).all(|slot| {
                range.leaves_read_path((body, harm), slot)
                    || borrowed_slot(body, ownership, slot)
                        .is_some_and(|slot| range.leaves_read_path((body, harm), &slot))
            })
        })
}

/// Whether the statement at `index` of `statements` writes back into a
/// place rooted at an owner of `range` — the owner whole or a field path
/// into it — a copy of it built out of its own fields
/// ([`copy_written_back`]), or releases that place directly before such a
/// write-back. This is how a write copies each shared struct or tuple on its
/// path first. The copy holds a reference of its own to every field value
/// the place held, so releasing the place frees none of them and runs no
/// drop hook, and the place then holds those same values again: what the
/// range reads through a field of it stays where it was.
fn writes_back_a_copy(
    body: &Body,
    (statements, index): (&[Statement], usize),
    range: &Range,
) -> bool {
    match &statements[index].kind {
        StatementKind::Reassign(..) => copy_written_back(body, statements, index, range).is_some(),
        StatementKind::DecRef(released) => {
            copy_written_back(body, statements, index + 1, range).as_ref() == Some(released)
        }
        StatementKind::Assign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => false,
    }
}

/// The place, an owner of `range` or a field path into one, that the
/// statement at `index` of `statements` rebinds by moving into it a copy
/// defined directly before — or before the place's own release — as a
/// struct or tuple of the place's type whose every field copies the same
/// field of the place, or as the copy a write makes of the shared collection
/// there ([`is_unshared_copy_of`]); `None` for any other statement, and when
/// the range reads the owner other than strictly inside the place ([`is_inside`]).
fn copy_written_back(
    body: &Body,
    statements: &[Statement],
    index: usize,
    range: &Range,
) -> Option<Place> {
    let StatementKind::Reassign(rebound, Rvalue::Use(Operand::Move(copy))) =
        &statements.get(index)?.kind
    else {
        return None;
    };
    let is_field_path = (rebound.projection.iter()).all(|elem| matches!(elem, PlaceElem::Field(_)));
    let mut read_out_of_owner = (range.read.iter())
        .filter(|read| read.local == rebound.local)
        .peekable();
    let is_read_through = read_out_of_owner.peek().is_some()
        && read_out_of_owner.all(|read| is_inside(read, rebound));
    if !is_field_path
        || !copy.projection.is_empty()
        || !range.owners.contains(&rebound.local)
        || !is_read_through
    {
        return None;
    }
    if is_unshared_copy_of(body, copy.local, rebound) {
        return Some(rebound.clone());
    }
    let before = index.checked_sub(1)?;
    let releases_rebound =
        matches!(&statements[before].kind, StatementKind::DecRef(released) if released == rebound);
    let definition = if releases_rebound {
        before.checked_sub(1)?
    } else {
        before
    };
    copies_fields_of(body, &statements[definition], (copy.local, rebound)).then(|| rebound.clone())
}

/// Whether the call `terminator` hands a whole owner of `range`, which the
/// range reads only strictly inside of, to its collection's copy-on-write
/// entry point, and the block it returns to first moves the result back into
/// that owner, as a loop does once before its first pass. The entry point
/// hands back the collection itself, or, while a second name holds it, a copy
/// sharing every element ([`copy_keeps_elements`]): either way none ends.
fn makes_an_owner_its_own(body: &Body, terminator: &Terminator, range: &Range) -> bool {
    let TerminatorKind::Call {
        func,
        args,
        destination,
        target: Some(target),
        ..
    } = &terminator.kind
    else {
        return false;
    };
    let [Operand::Move(owner)] = args.as_slice() else {
        return false;
    };
    let mut read_out_of_owner = (range.read.iter())
        .filter(|read| read.local == owner.local)
        .peekable();
    let is_taken_back = (body.basic_blocks.get(target.0))
        .and_then(|data| data.statements.first())
        .is_some_and(|first| moved_whole(first) == Some((owner, destination)));
    func.called_runtime_effect()
        .is_some_and(RuntimeEffect::is_copy_on_write)
        && owner.projection.is_empty()
        && destination.projection.is_empty()
        && is_taken_back
        && copy_keeps_elements(body, owner)
        && range.owners.contains(&owner.local)
        && !range.owners.contains(&destination.local)
        && read_out_of_owner.peek().is_some()
        && read_out_of_owner.all(|read| is_inside(read, owner))
}

/// Whether `statement` moves back into an owner of `range` what the
/// copy-on-write entry point it was handed to gave back
/// ([`makes_an_owner_its_own`]).
fn takes_its_own_back(body: &Body, statement: &Statement, range: &Range) -> bool {
    let Some((owner, back)) = moved_whole(statement) else {
        return false;
    };
    defining_call(body, back.local).is_some_and(|call| {
        makes_an_owner_its_own(body, call, range)
            && matches!(&call.kind, TerminatorKind::Call { args, .. }
                if matches!(args.as_slice(), [Operand::Move(handed)] if handed == owner))
    })
}

/// The place `statement` stores into and the one it moves there; `None` for
/// any other statement.
fn moved_whole(statement: &Statement) -> Option<(&Place, &Place)> {
    match &statement.kind {
        StatementKind::Assign(into, Rvalue::Use(Operand::Move(from)))
        | StatementKind::Reassign(into, Rvalue::Use(Operand::Move(from))) => Some((into, from)),
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => None,
    }
}

/// Whether the one definition of `copy` is a call marked as the copy a write
/// makes of the collection at `place`: it runs only while a second name holds
/// that collection, and shares every element ([`copy_keeps_elements`]), so
/// the release of the one `place` held ends none.
fn is_unshared_copy_of(body: &Body, copy: Local, place: &Place) -> bool {
    let copies_place = |call: &Terminator| {
        matches!(
            &call.kind,
            TerminatorKind::Call { args, flags, .. }
                if flags.unshares
                    && matches!(args.as_slice(), [Operand::Copy(source)] if source == place)
        )
    };
    defining_call(body, copy).is_some_and(copies_place) && copy_keeps_elements(body, place)
}

/// Whether a copy of the collection at `place` retains each element rather
/// than store one the element's own `clone` makes. The old element would then
/// live only for as long as the other name holding the old collection.
fn copy_keeps_elements(body: &Body, place: &Place) -> bool {
    PlaceTypes::of(body)
        .declared(place)
        .is_some_and(|ty| copy_shares_elements(&ty.kind, body.rc_classifier.definitions()))
}

/// The call that defines `local`, when nothing else in `body` writes it.
fn defining_call(body: &Body, local: Local) -> Option<&Terminator> {
    let is_written = |place: &Place| place.local == local;
    let assigned = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(Statement::written_place)
        .any(is_written);
    let mut calls = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .filter(|terminator| terminator.written_places().any(is_written));
    match (assigned, calls.next(), calls.next()) {
        (false, call, None) => call,
        (true, ..) | (false, _, Some(_)) => None,
    }
}

/// Whether `read` reaches a value strictly inside `place`: the same local,
/// and `place`'s projection followed by at least one more step.
fn is_inside(read: &Place, place: &Place) -> bool {
    read.local == place.local
        && read.projection.len() > place.projection.len()
        && read.projection.starts_with(&place.projection)
}

/// Whether `statement` defines `copy` whole as a rebuild of `rebound` from
/// copies of its own parts ([`rebuilt_place`]): a struct or tuple of the
/// type `rebound` declares, or the variant `rebound` holds.
fn copies_fields_of(body: &Body, statement: &Statement, (copy, rebound): (Local, &Place)) -> bool {
    let StatementKind::Assign(defined, Rvalue::Aggregate(kind, fields)) = &statement.kind else {
        return false;
    };
    let is_rebound_type = match kind {
        AggregateKind::Struct(ty) | AggregateKind::Tuple(ty) => (PlaceTypes::of(body)
            .declared(rebound))
        .is_some_and(|declared| declared.kind == ty.kind),
        // [`rebuilt_place`] checks the tag, the variant and that `rebound`
        // holds the enum the variant belongs to.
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
    *defined == Place::new(copy)
        && copy != rebound.local
        && is_rebound_type
        && copies_only
        && rebuilt_place(body, kind, fields).as_ref() == Some(rebound)
}

/// Whether `statement`, inside `range`, changes one of its owners, or — when
/// other code may reach the borrowed value (`loud` given) — may release a
/// value another name holds by `loud`'s rule. A write beside every place read
/// out of an owner ([`write_beside`]) changes it only through the value it
/// stores, and is harmless unless what it releases runs a drop hook that can
/// reach the range's places ([`Range::is_out_of_hook_reach`]).
fn statement_breaks_range(
    body: &Body,
    ownership: &OwnershipFacts,
    statement: &Statement,
    range: &Range,
    loud: Option<&BodyHarm>,
) -> bool {
    let beside = write_beside(body, statement, (range.owners, range.read));
    let is_loud = loud.is_some_and(|harm| match &beside {
        Some(write) => !write.is_harmless(harm) && !range.is_out_of_hook_reach(body),
        None => {
            !harm.is_harmless_in_range(&statement.kind)
                && !(releases_off_owners(statement, range.owners)
                    && range.is_out_of_hook_reach(body))
                && !range.is_stored_past((body, harm), statement)
        }
    });
    let accesses = match &beside {
        Some(write) => write.accesses(),
        None => statement_accesses(statement),
    };
    is_loud
        || (!ends_lent_parameter(body, ownership, statement)
            && !range.ends_borrowed_owner(statement)
            && !copies_owner_into_a_borrow(body, ownership, statement, range.owners)
            && !captures_a_resource(body, statement, range.owners)
            && changes_owner(accesses, (range.owners, range.borrowed)))
}

/// Whether `statement` copies one of `owners` whole into a local `ownership`
/// records as borrowing: a second view of the owner, which takes no
/// reference of its own and so leaves the owner as it was (two branch
/// values of one call reading the same binding).
fn copies_owner_into_a_borrow(
    body: &Body,
    ownership: &OwnershipFacts,
    statement: &Statement,
    owners: &[Local],
) -> bool {
    let StatementKind::Assign(dest, rvalue) = &statement.kind else {
        return false;
    };
    let source = match rvalue {
        Rvalue::Use(Operand::Copy(source)) => Some(source),
        Rvalue::Cast(operand, ty) => viewed_place(body, operand, ty),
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
    };
    let copies_an_owner =
        source.is_some_and(|source| source.projection.is_empty() && owners.contains(&source.local));
    dest.projection.is_empty() && ownership.is_borrowed(dest.local) && copies_an_owner
}

/// Whether `statement` retains one of `owners`, or builds a closure from
/// copies of some, each a resource. A resource is written in place whatever
/// its count, never copied first, so a second reference leaves it, and all it
/// holds, where it was.
fn captures_a_resource(body: &Body, statement: &Statement, owners: &[Local]) -> bool {
    let is_resource = |place: &Place| {
        let owner = body.local_decls.get(place.local.0);
        owner.is_some_and(|decl| body.resource_types.holds_at_every_instance(&decl.ty.kind))
    };
    match &statement.kind {
        StatementKind::IncRef(place) => {
            owners.contains(&place.local) && place.projection.is_empty() && is_resource(place)
        }
        StatementKind::Assign(closure, Rvalue::Aggregate(AggregateKind::Closure(..), captured)) => {
            !owners.contains(&closure.local)
                && (captured.iter()).all(|operand| match operand {
                    Operand::Copy(place) => !owners.contains(&place.local) || is_resource(place),
                    Operand::Move(place) => !owners.contains(&place.local),
                    Operand::Constant(_) | Operand::Function(_) => true,
                })
        }
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::DecRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => false,
    }
}

/// Whether one of `accesses` reaches one of `owners` in a way that does not
/// leave it as it was. An owner recorded as borrowing itself (`borrowed`)
/// holds no reference: starting its storage, defining it whole and reading
/// it whole leave what the borrow reads held by the owners it borrows from.
fn changes_owner(accesses: Vec<(Local, Access)>, (owners, borrowed): (&[Local], &[Local])) -> bool {
    accesses.into_iter().any(|(accessed, access)| {
        let leaves_borrowed = borrowed.contains(&accessed) && leaves_borrowed_owner(access);
        owners.contains(&accessed) && !leaves_owner(access) && !leaves_borrowed
    })
}

/// Whether `access` to an owner that borrows what it holds itself leaves the
/// value it reads where it was.
fn leaves_borrowed_owner(access: Access) -> bool {
    match access {
        Access::Storage | Access::Defined | Access::WholeRead => true,
        Access::ProjectedRead
        | Access::Moved
        | Access::Rebound
        | Access::WrittenThrough
        | Access::CallResult
        | Access::Retained
        | Access::ProjectedRetain
        | Access::Released
        | Access::AddressTaken
        | Access::ReadByCallee
        | Access::LentToEntryCopy
        | Access::HandedToAnyBody
        | Access::MayBeWritten
        | Access::Stored
        | Access::CountAsked
        | Access::Handed => false,
    }
}

/// A write into an owner that parts, at a field of its own
/// ([`parts_at_own_field`]), from every place copied out of that owner on the
/// way to a borrow: it leaves the borrow's value where it was.
struct WriteBeside<'s> {
    place: &'s Place,
    /// The value it stores, if it stores one.
    stored: Option<&'s Rvalue>,
    /// Whether it releases the value the place held.
    releases: bool,
}

impl WriteBeside<'_> {
    /// Every local it reaches other than the owner it writes into: the
    /// locals indexing its place, and those its stored value reads.
    fn accesses(&self) -> Vec<(Local, Access)> {
        let mut accesses: Vec<(Local, Access)> = (self.place.index_locals())
            .map(|index| (index, Access::ProjectedRead))
            .collect();
        if let Some(rvalue) = self.stored {
            rvalue_accesses(rvalue, &mut accesses);
        }
        accesses
    }

    /// Whether it is harmless by `harm`: the value it releases, if any, runs
    /// no drop hook.
    fn is_harmless(&self, harm: &BodyHarm) -> bool {
        !self.releases || harm.is_harmless_release(self.place)
    }
}

/// `statement` as a write beside what a borrow reads out of `owners` through
/// the places `read`, or `None` when it is anything else.
fn write_beside<'s>(
    body: &Body,
    statement: &'s Statement,
    (owners, read): (&[Local], &[Place]),
) -> Option<WriteBeside<'s>> {
    let write = match &statement.kind {
        StatementKind::Assign(place, rvalue) => WriteBeside {
            place,
            stored: Some(rvalue),
            releases: false,
        },
        StatementKind::Reassign(place, rvalue) => WriteBeside {
            place,
            stored: Some(rvalue),
            releases: true,
        },
        StatementKind::DecRef(place) => WriteBeside {
            place,
            stored: None,
            releases: true,
        },
        StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::Dealloc(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => return None,
    };
    is_beside(body, write.place, (owners, read)).then_some(write)
}

/// Whether `place`, rooted at one of `owners`, is apart ([`parts_from`]) from
/// every place in `read` copied out of that owner.
fn is_beside(body: &Body, place: &Place, (owners, read): (&[Local], &[Place])) -> bool {
    let root = place.local;
    let mut read_out_of_root = read.iter().filter(|read| read.local == root).peekable();
    owners.contains(&root)
        && read_out_of_root.peek().is_some()
        && read_out_of_root.all(|read| parts_from(body, place, read))
}

/// Whether `terminator` is a call whose callee is no owner, whose result
/// goes into no owner, and whose arguments reach `owners` only by copy of a
/// place beside every place in `read` ([`is_beside`]). The callee reaches an
/// owner only through what it is handed, so it can change what the range
/// reads only through a drop hook run by a value it releases out of those
/// places.
fn is_call_beside(
    body: &Body,
    terminator: &Terminator,
    (owners, read): (&[Local], &[Place]),
) -> bool {
    let (func, args, destination) = match &terminator.kind {
        TerminatorKind::Call {
            func,
            args,
            destination,
            ..
        } => (Some(func), args, destination),
        TerminatorKind::VirtualCall {
            args, destination, ..
        } => (None, args, destination),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return false,
    };
    let reaches_owner =
        |operand: &Operand| (operand.place()).is_some_and(|place| owners.contains(&place.local));
    let handed_beside = |operand: &Operand| match operand {
        Operand::Copy(place) => is_beside(body, place, (owners, read)),
        Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => false,
    };
    let mut handed = args.iter().filter(|arg| reaches_owner(arg)).peekable();
    !owners.contains(&destination.local)
        && !func.is_some_and(reaches_owner)
        && handed.peek().is_some()
        && handed.all(handed_beside)
}

/// Whether the call `terminator` makes is given a name for what one of the
/// range's owners holds, or is no call: the callee itself, its result's place
/// or an argument. An owner is one unless the argument is a copy of a place
/// beside every place read out of it ([`is_beside`]); any other local is one
/// when `paths` ties it to an owner and what is handed could name a value at
/// all, before the call runs. The borrow itself and a local copied only out of it are none: an
/// owner's value is never held by what it holds. An `out` argument is written
/// in place, so what counts is the local it is part of.
fn hands_over_an_owner(
    body: &Body,
    ownership: &OwnershipFacts,
    (at, terminator): (BasicBlock, &Terminator),
    (range, paths): (&Range, &OwnerPaths),
) -> bool {
    let (func, args, modes, destination) = match &terminator.kind {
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
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return true,
    };
    let naming = paths.locals_naming(range.owners, at);
    let names_owner = |place: &Place| naming.contains(&place.local) && !names_nothing(body, place);
    let argument_names_owner = |position: usize, arg: &Operand| match arg {
        Operand::Constant(_) | Operand::Function(_) => false,
        Operand::Copy(place) if range.owners.contains(&place.local) => {
            !is_beside(body, place, (range.owners, range.read))
        }
        Operand::Move(place) if range.owners.contains(&place.local) => true,
        Operand::Copy(place) | Operand::Move(place)
            if arg_mode(modes, position) == ArgMode::Out =>
        {
            names_owner(&Place::new(place.local))
        }
        Operand::Copy(place) => {
            names_owner(place)
                && place.local != range.local
                && !is_copied_only_out_of(body, ownership, place.local, range.local)
        }
        Operand::Move(place) => names_owner(place),
    };
    let callee_names_owner = (func.and_then(Operand::place))
        .is_some_and(|place| range.owners.contains(&place.local) || names_owner(place));
    range.owners.contains(&destination.local)
        || callee_names_owner
        || (args.iter().enumerate()).any(|(position, arg)| argument_names_owner(position, arg))
}

/// Whether `local` is only ever given copies of places read out of `source`.
fn is_copied_only_out_of(
    body: &Body,
    ownership: &OwnershipFacts,
    local: Local,
    source: Local,
) -> bool {
    let is_written_by_a_call = (body.basic_blocks.iter())
        .filter_map(|data| data.terminator.as_ref())
        .flat_map(Terminator::written_places)
        .any(|place| place.local == local);
    !is_written_by_a_call
        && definitions_of(body, ownership, local)
            .is_some_and(|reads| reads.iter().all(|(_, read)| read.local == source))
}

/// Whether `statement` releases a value rooted at none of `owners`: a
/// release or a deallocation, harmful to a range only through a drop hook.
fn releases_off_owners(statement: &Statement, owners: &[Local]) -> bool {
    match &statement.kind {
        StatementKind::DecRef(place) | StatementKind::Dealloc(place) => {
            !owners.contains(&place.local)
        }
        StatementKind::Assign(..)
        | StatementKind::Reassign(..)
        | StatementKind::StorageLive(_)
        | StatementKind::StorageDead(..)
        | StatementKind::IncRef(_)
        | StatementKind::Nop
        | StatementKind::ReadHeader(_) => false,
    }
}

/// Where a local is read again, by this check's own access classification:
/// each block's accesses to it other than the start or end of its storage,
/// each a read or its end (its storage ends or it is defined whole), the
/// terminator counting as the position after the last statement; and
/// whether a read follows each block before the local is defined again or
/// its storage ends. A read past a redefinition reads the value it gives.
struct ReadAhead {
    touches: Vec<Vec<(usize, Touch)>>,
    read_after: Vec<bool>,
}

/// What a block does to a local at a position: reads it, or ends it (its
/// storage ends or it is defined whole) without reading it first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Touch {
    Read,
    Ended,
}

impl ReadAhead {
    fn of(body: &Body, local: Local) -> Self {
        let touches: Vec<Vec<(usize, Touch)>> = (body.basic_blocks.iter())
            .map(|data| touches(body, data, local))
            .collect();
        let successors: Vec<Vec<BasicBlock>> = (body.basic_blocks.iter())
            .map(|data| {
                data.terminator
                    .as_ref()
                    .map_or_else(Vec::new, |t| t.successors())
            })
            .collect();
        let first_touch = |block: usize| touches[block].first().map(|&(_, touch)| touch);
        let mut read_on_entry: Vec<bool> = (0..touches.len())
            .map(|block| first_touch(block) == Some(Touch::Read))
            .collect();
        let mut grew = true;
        while grew {
            grew = false;
            for block in 0..successors.len() {
                let untouched = first_touch(block).is_none();
                if untouched
                    && !read_on_entry[block]
                    && successors[block].iter().any(|s| read_on_entry[s.0])
                {
                    read_on_entry[block] = true;
                    grew = true;
                }
            }
        }
        let read_after = (successors.iter())
            .map(|next| next.iter().any(|s| read_on_entry[s.0]))
            .collect();
        Self {
            touches,
            read_after,
        }
    }

    /// Whether the local is read at or after position `index` of `block`
    /// before it is defined again or its storage ends.
    fn is_read_from(&self, block: usize, index: usize) -> bool {
        match self.touches[block].iter().find(|&&(at, _)| at >= index) {
            Some(&(_, touch)) => touch == Touch::Read,
            None => self.read_after[block],
        }
    }
}

/// Whether `statement` ends `local`'s storage or defines it whole.
fn ends_local(statement: &Statement, local: Local) -> bool {
    matches!(&statement.kind,
        StatementKind::StorageDead(p, _) | StatementKind::Assign(p, _) | StatementKind::Reassign(p, _)
            if *p == Place::new(local))
}

/// Each position in block `data` that reads `local` or ends it, in order;
/// a statement that reads it and ends it reads first.
fn touches(body: &Body, data: &BasicBlockData, local: Local) -> Vec<(usize, Touch)> {
    let reads = |accesses: Vec<(Local, Access)>| {
        (accesses.into_iter()).any(|(accessed, access)| {
            accessed == local && !matches!(access, Access::Storage | Access::Defined)
        })
    };
    let mut touched: Vec<(usize, Touch)> = (data.statements.iter().enumerate())
        .filter_map(|(at, statement)| {
            if reads(statement_accesses(statement)) {
                Some((at, Touch::Read))
            } else {
                ends_local(statement, local).then_some((at, Touch::Ended))
            }
        })
        .collect();
    if (data.terminator.as_ref())
        .is_some_and(|terminator| reads(terminator_accesses(body, terminator)))
    {
        touched.push((data.statements.len(), Touch::Read));
    }
    touched
}

/// Every access in `body`, with the block it is in.
fn accesses_in(body: &Body) -> impl Iterator<Item = (Local, Access, usize)> + '_ {
    body.basic_blocks
        .iter()
        .enumerate()
        .flat_map(|(block, data)| {
            let statements = data.statements.iter().flat_map(statement_accesses);
            let terminator = (data.terminator.iter())
                .flat_map(|terminator| terminator_accesses(body, terminator));
            statements
                .chain(terminator)
                .map(move |(local, access)| (local, access, block))
        })
}

/// Every access in `body`, with what a call to a function of the program
/// found harmless by `harm` is lent credited as only read
/// ([`credited_accesses`]).
fn credited_accesses_in<'a>(
    body: &'a Body,
    harm: &'a BodyHarm,
) -> impl Iterator<Item = (Local, Access)> + 'a {
    body.basic_blocks
        .iter()
        .enumerate()
        .flat_map(move |(block, data)| {
            let statements = data.statements.iter().flat_map(statement_accesses);
            let terminator = data.terminator.iter().flat_map(move |terminator| {
                let at = BasicBlock(block);
                credited_accesses(
                    body,
                    terminator,
                    harm.calls_harmless_program(at, terminator),
                )
            });
            statements.chain(terminator)
        })
}

/// How `statement` reaches each local it names.
fn statement_accesses(statement: &Statement) -> Vec<(Local, Access)> {
    let mut accesses = Vec::new();
    match &statement.kind {
        StatementKind::Assign(dest, rvalue) => {
            push_place(&mut accesses, dest, Access::Defined, Access::WrittenThrough);
            rvalue_accesses(rvalue, &mut accesses);
        }
        // A rebinding by a copy defines the local afresh, as a first
        // binding does: what it held is released, if it held anything, by a
        // release of its own.
        StatementKind::Reassign(dest, rvalue @ Rvalue::Use(Operand::Copy(_))) => {
            push_place(&mut accesses, dest, Access::Defined, Access::WrittenThrough);
            rvalue_accesses(rvalue, &mut accesses);
        }
        StatementKind::Reassign(dest, rvalue) => {
            push_place(&mut accesses, dest, Access::Rebound, Access::WrittenThrough);
            rvalue_accesses(rvalue, &mut accesses);
        }
        StatementKind::StorageLive(place) | StatementKind::StorageDead(place, _) => {
            push_place(&mut accesses, place, Access::Storage, Access::Storage);
        }
        StatementKind::IncRef(place) => {
            push_place(
                &mut accesses,
                place,
                Access::Retained,
                Access::ProjectedRetain,
            );
        }
        StatementKind::DecRef(place) | StatementKind::Dealloc(place) => {
            push_place(&mut accesses, place, Access::Released, Access::Released);
        }
        StatementKind::Nop | StatementKind::ReadHeader(_) => {}
    }
    accesses
}

/// Records `place`'s root as reached `whole` when it has no projection and
/// `projected` otherwise, and each local indexing it as read.
fn push_place(
    accesses: &mut Vec<(Local, Access)>,
    place: &Place,
    whole: Access,
    projected: Access,
) {
    let access = if place.projection.is_empty() {
        whole
    } else {
        projected
    };
    accesses.push((place.local, access));
    accesses.extend(
        place
            .index_locals()
            .map(|index| (index, Access::ProjectedRead)),
    );
}

fn operand_accesses(operand: &Operand, accesses: &mut Vec<(Local, Access)>) {
    match operand {
        Operand::Copy(place) => {
            push_place(accesses, place, Access::WholeRead, Access::ProjectedRead)
        }
        Operand::Move(place) => push_place(accesses, place, Access::Moved, Access::Moved),
        Operand::Constant(_) | Operand::Function(_) => {}
    }
}

fn rvalue_accesses(rvalue: &Rvalue, accesses: &mut Vec<(Local, Access)>) {
    match rvalue {
        Rvalue::Use(operand) => operand_accesses(operand, accesses),
        Rvalue::UnaryOp(_, operand) | Rvalue::Cast(operand, _) => {
            operand_accesses(operand, accesses)
        }
        Rvalue::BinaryOp(_, left, right) => {
            operand_accesses(left, accesses);
            operand_accesses(right, accesses);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::MathIntrinsic(_, operands) => {
            operands
                .iter()
                .for_each(|operand| operand_accesses(operand, accesses));
        }
        Rvalue::Ref(place) => {
            push_place(accesses, place, Access::AddressTaken, Access::AddressTaken)
        }
        Rvalue::Len(place) => push_place(
            accesses,
            place,
            Access::ProjectedRead,
            Access::ProjectedRead,
        ),
        Rvalue::SameClass(left, right) => {
            for place in [left, right] {
                push_place(
                    accesses,
                    place,
                    Access::ProjectedRead,
                    Access::ProjectedRead,
                );
            }
        }
        Rvalue::GpuIntrinsic(_) | Rvalue::AtomicOp { .. } => {
            let mut mentioned = Mentioned::default();
            mentioned.visit_rvalue(rvalue, BasicBlock(0));
            accesses.extend(
                mentioned
                    .locals
                    .into_iter()
                    .map(|local| (local, Access::Handed)),
            );
        }
        // A constant table reads no local.
        Rvalue::ConstantTable(_) => {}
    }
}

/// How `terminator` reaches each local it names, crediting a call to a
/// harmless function of the program (`calls_harmless`): such a callee stores
/// into nothing but its own locals — a copy it binds on entry of a parameter
/// it writes among them — so what it is lent by copy, at any position and its
/// receiver included, is only read. An owner a borrow relies on stays as it
/// was, and a borrow lent so is never written through by the count its owner
/// holds.
fn credited_accesses(
    body: &Body,
    terminator: &Terminator,
    calls_harmless: bool,
) -> Vec<(Local, Access)> {
    let mut accesses = terminator_accesses(body, terminator);
    if calls_harmless {
        for (_, access) in &mut accesses {
            if matches!(
                access,
                Access::MayBeWritten | Access::LentToEntryCopy | Access::HandedToAnyBody
            ) {
                *access = Access::ReadByCallee;
            }
        }
    }
    accesses
}

/// How `terminator`, in `body`, reaches each local it names.
fn terminator_accesses(body: &Body, terminator: &Terminator) -> Vec<(Local, Access)> {
    let mut accesses = Vec::new();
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
        TerminatorKind::SwitchInt { discr, .. } => {
            operand_accesses(discr, &mut accesses);
            return accesses;
        }
        TerminatorKind::GpuLaunch { .. } => {
            let mut mentioned = Mentioned::default();
            mentioned.visit_terminator(BasicBlock(0), terminator);
            return mentioned
                .locals
                .into_iter()
                .map(|local| (local, Access::Handed))
                .collect();
        }
        TerminatorKind::Goto { .. } | TerminatorKind::Return | TerminatorKind::Unreachable => {
            return accesses;
        }
    };
    push_place(
        &mut accesses,
        destination,
        Access::CallResult,
        Access::CallResult,
    );
    match func {
        Some(Operand::Copy(place)) => push_place(
            &mut accesses,
            place,
            Access::ReadByCallee,
            Access::ReadByCallee,
        ),
        Some(Operand::Move(place)) => {
            push_place(&mut accesses, place, Access::Handed, Access::Handed)
        }
        Some(Operand::Constant(_) | Operand::Function(_)) | None => {}
    }
    let runtime = func.and_then(Operand::called_runtime_effect);
    for (position, arg) in args.iter().enumerate() {
        let Some(place) = arg.place() else {
            continue;
        };
        let mode = arg_mode(arg_modes, position);
        let access = if gives_its_reference(arg, mode) {
            Access::Handed
        } else if is_lent_to_entry_copy(func, position, arg, mode) {
            Access::LentToEntryCopy
        } else if is_handed_to_any_body(func, position, arg, mode) {
            Access::HandedToAnyBody
        } else if lends_a_word(body, arg, mode) {
            Access::ProjectedRead
        } else {
            argument_access(runtime, position, mode)
        };
        push_place(&mut accesses, place, access, access);
    }
    accesses
}

/// Whether `arg`, passed `mode`, is lent by copy and reads, through a
/// projection, a value held as a word with no count (`a.val`): the callee is
/// handed that word, which reaches nothing the place it is read out of holds,
/// so the place is only read.
fn lends_a_word(body: &Body, arg: &Operand, mode: ArgMode) -> bool {
    let Operand::Copy(place) = arg else {
        return false;
    };
    let is_word = |ty: Type| !body.is_block(&ty.kind) && body.value_layout(&ty.kind).is_none();
    mode == ArgMode::Borrowed
        && !place.projection.is_empty()
        && PlaceTypes::of(body).declared(place).is_some_and(is_word)
}

/// Whether `arg`, passed `mode`, gives the callee the caller's own reference
/// to a whole local: a `move` to a position the callee owns or whose
/// container keeps the value. Only a copy is funded by a retain, so a borrow,
/// which holds no reference, cannot be handed over this way.
fn gives_its_reference(arg: &Operand, mode: ArgMode) -> bool {
    let Operand::Move(place) = arg else {
        return false;
    };
    let takes_a_reference = match mode {
        ArgMode::Owned | ArgMode::Donated => true,
        ArgMode::Borrowed | ArgMode::Out => false,
    };
    place.projection.is_empty() && takes_a_reference
}

/// Whether a call to `func` lends `arg`, at `position` and passed `mode`, as
/// a whole local by copy to a parameter its callee copies on entry before a
/// write: one of a function of the program, or of a method past its
/// receiver.
fn is_lent_to_entry_copy(
    func: Option<&Operand>,
    position: usize,
    arg: &Operand,
    mode: ArgMode,
) -> bool {
    let Operand::Copy(place) = arg else {
        return false;
    };
    let Some(symbol) = func.and_then(Operand::called_symbol) else {
        return false;
    };
    let is_copying_parameter = symbol.is_plain_function() || (symbol.is_method() && position > 0);
    place.projection.is_empty() && mode == ArgMode::Borrowed && is_copying_parameter
}

/// Whether a call to `func` hands `arg`, at `position` and passed `mode`, as
/// a whole local by copy to a body it does not name — one a function value
/// holds, or the one a virtual call (`func` is `None`) finds, past its
/// receiver — or to one it names and that owns the copy the call retains.
fn is_handed_to_any_body(
    func: Option<&Operand>,
    position: usize,
    arg: &Operand,
    mode: ArgMode,
) -> bool {
    let Operand::Copy(place) = arg else {
        return false;
    };
    let is_body_of_the_program = match func {
        Some(Operand::Copy(_) | Operand::Move(_)) => true,
        Some(Operand::Function(function)) => {
            mode == ArgMode::Owned
                && (function.symbol.is_plain_function()
                    || (function.symbol.is_method() && position > 0))
        }
        Some(Operand::Constant(_)) => false,
        None => position > 0,
    };
    let is_lent_or_funded = match mode {
        ArgMode::Borrowed | ArgMode::Owned => true,
        ArgMode::Donated | ArgMode::Out => false,
    };
    place.projection.is_empty() && is_lent_or_funded && is_body_of_the_program
}

/// How a call reaches its argument at `position`, passed `mode`, when its
/// callee is a runtime entry point doing `runtime` (`None` for any other).
fn argument_access(runtime: Option<&RuntimeEffect>, position: usize, mode: ArgMode) -> Access {
    let checked_or_kept = runtime.is_some_and(|effect| {
        effect.is_copy_on_write()
            || effect.reads_count
            || effect.handed_over_positions().contains(&position)
    });
    // Whether the argument is spelled as a copy or a move changes nothing:
    // the entry point's declaration alone says it only reads it.
    let only_read = runtime.is_some_and(|effect| effect.only_reads(position));
    let asks_count = position == 0 && runtime.is_some_and(RuntimeEffect::asks_whether_shared);
    match mode {
        ArgMode::Borrowed if asks_count => Access::CountAsked,
        ArgMode::Borrowed | ArgMode::Owned | ArgMode::Out if checked_or_kept => Access::Handed,
        ArgMode::Borrowed if only_read => Access::ReadByCallee,
        ArgMode::Borrowed | ArgMode::Owned => Access::MayBeWritten,
        ArgMode::Out => Access::Handed,
        ArgMode::Donated => Access::Stored,
    }
}

/// Collects every local a MIR fragment names.
#[derive(Default)]
struct Mentioned {
    locals: Vec<Local>,
}

impl Visitor for Mentioned {
    fn visit_local(&mut self, local: Local, _context: PlaceContext, _location: BasicBlock) {
        self.locals.push(local);
    }
}
