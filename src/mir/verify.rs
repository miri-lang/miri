// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Path-sensitive reference-counting verifier for MIR.
//!
//! Runs after RC insertion and RC elision. For every managed local the pass
//! tracks an *ownership delta* — how many references this function owns for that
//! local — at each program point, along each control-flow path. A reference
//! counting bug shows up as a delta that disagrees with itself: driven below zero
//! (released twice), still positive where the local dies (leaked), or holding two
//! different values on two edges into the same block (released on one path and
//! stranded on the other).
//!
//! The last of those is why the pass is path-sensitive. Counting RC events across
//! the whole body, as the previous verifier did, cannot see a release present on
//! the fall-through path and missing on the `return` path: the totals still
//! balance.
//!
//! # Transfer functions
//!
//! Derived from the MIR the pipeline actually emits. Where that disagrees with the
//! reference-counting rules stated in the abstract, the emitted form wins and the
//! reasoning is recorded here.
//!
//! | MIR event | Effect on the delta |
//! |---|---|
//! | `StorageLive(x)` | `d(x) := unwritten` |
//! | `StorageDead(x, _)`, where `x`'s scope ends or where it is consumed | leak if `d(x) > 0`; then `d(x) := ⊥` |
//! | `flag = true` / `flag = false` on a drop flag | the paths take the flag's new value; see below |
//! | the edge a switch on a drop flag leaves along | taken only by the paths whose flag holds the value leading there |
//! | `IncRef(p)` | `d(p) += 1`, unless something downstream claims it — see below |
//! | `DecRef(p)` | `d(p) -= 1`; double-release below zero, no-op while unwritten |
//! | `Dealloc(p)` | `d(p)` must be exactly 1, then `d(p) -= 1`; over-specialization error otherwise |
//! | `Assign(x, rv)` / `Reassign(x, rv)` with an owning rvalue | `d(x) += 1` |
//! | a bare-local `Move(p)` inside a `Use`, or a bare local `p` a `Cast` reads | `d(p) -= 1`; double-release if `p` owns none |
//! | a bare-local `Move(p)` operand of an aggregate holding references | `d(p) -= 1`; a retain before it pays for `p` itself |
//! | call destination | `d(dest) += 1`, unless the callee hands back a borrow |
//! | an argument the callee takes ownership of — a runtime entry point's taken position, or one passed `ArgMode::Owned` to a function of the program | `d(p) -= 1` |
//! | entry to a body | each parameter it takes over (`OwnershipFacts::owned_params`) owns 1; every other parameter is the caller's and untracked |
//! | a call that never returns | the path stops; nothing is carried into its successor |
//! | `Return` | every tracked local must own nothing |
//!
//! **A retain pays for whoever claims what it retained, and is credited where that
//! claim happens.** Aliasing lowers to `IncRef(source)` followed by
//! `Assign(dest, Copy(source))`, and the increment exists to pay for `dest`'s
//! reference: crediting `source` leaves `dest` at zero, so `dest`'s release reads as
//! a double-release while `source` reads as a leak. The claim need not be the next
//! statement — rebinding releases the old value in between — and crediting at the
//! retain rather than at the read would let that release consume the reference meant
//! for the new binding.
//!
//! **A retain feeding a slot of a value is claimed by no local.** Building an
//! aggregate, or storing through a projection, hands the reference to the value
//! being written, which releases it when it dies. The store itself consumes
//! nothing: one made without a retain is copying values the builder still owns and
//! still releases.
//!
//! **A `Copy` of a whole local with no funding retain is a borrow** and moves no
//! ownership. Reading a field or an element out is not — that produces a value of
//! its own, which its destination owns.
//!
//! **What a call does to its arguments and its result is a property of the callee**,
//! recorded on the callee ([`Operand::called_runtime_effect`]). A container insertion keeps
//! what it is handed; a copy-on-write entry point takes its receiver over; a failure
//! reporter never returns; map indexing hands back a borrow of an entry the map
//! still owns. An [`Operand::Move`] hands the place's reference on: whatever
//! wrote it deleted or re-bound the source's own release in the same rewrite,
//! and `departed_locals` refuses any read or release of the source until
//! something re-binds it. This verifier credits the hand-off to the destination of a
//! plain use; an operator or an aggregate builds a value of its own from its
//! operands, and is counted by the rules for what it builds.
//!
//! **A drop flag is followed, not trusted.** The state is kept apart for
//! each combination of values the body's drop flags may hold, followed from
//! their constant writes ([`drop_flags`]), and an edge a switch on a flag
//! leaves along carries only the states whose flag leads there; a flag whose
//! value is not known sends every state both ways. Every write to a flag is
//! held to where it may sit: set right after its binding is bound whole,
//! cleared right after its storage ends or on entry, and only ever with a
//! constant.
//!
//! **A `Cast` re-spells a type without touching the value**, so it carries across
//! whatever the read it wraps produced, and a local that keeps holding that value
//! past the cast needs a retain to pay for it.
//!
//! # Domain
//!
//! `⊥` (untracked or out of scope), `unwritten` for a local that is live but null,
//! a concrete `0..=8`, `Unbounded` for a count that grew past the cap, and
//! `Suppressed` once a finding has been reported against a local, so one defect does
//! not cascade into every block downstream. Capping is what bounds the lattice
//! height and makes the fixpoint terminate; a count that reaches the cap is a
//! reference acquired on every turn of a loop, which is itself the finding.
//!
//! Edges that disagree at a merge keep the larger count rather than collapsing, and
//! the disagreement is reported by comparing the incoming edges directly. Collapsing
//! at the merge would swallow exactly the loop case above. An edge that never wrote
//! the local disagrees with nobody: it reads null, so a release downstream frees
//! what the other edge owns and does nothing here.
//!
//! # Enabling
//!
//! `MIRI_VERIFY_MIR=warn` reports and continues; any other non-empty value, or the
//! `--verify-mir` flag, makes findings fatal.

use crate::ast::literal::Literal;
use crate::ast::type_arguments::TypeArgKind;
use crate::ast::types::BuiltinCollectionKind;
use crate::mir::body::DeviceHandleId;
use crate::mir::facts::{OwnershipFacts, ProgramFacts};
use crate::mir::lowering::constructors::compute_elem_size_from_type;
use crate::mir::operand::Operand;
use crate::mir::place::Place;
use crate::mir::residency::{self, HandleCarriers, Mirror};
use crate::mir::rvalue::{AggregateKind, Rvalue};
use crate::mir::statement::StatementKind;
use crate::mir::symbol::Symbol;
use crate::mir::terminator::Discriminant;
use crate::mir::terminator::TerminatorKind;
use crate::mir::terminator::{arg_mode, ArgMode};
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, ExecutionModel, FunctionConstant, Local, Statement};
use crate::runtime_effects::ElementRole;
use drop_flags::{DropFlags, Partitioned, Valuation};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;

mod abi_translation;
mod absent_values;
mod body_types;
mod borrow_reach;
mod bound_names;
mod callee_effects;
mod class_equality_checks;
mod closure_captures;
mod collection_types;
mod containment;
mod departed_locals;
mod device_releases;
mod drop_flags;
mod exit_live_resources;
mod in_bounds;
mod kernel_in_bounds;
mod launch_aliasing;
mod lending_parameters;
mod lent_arguments;
mod lent_captures;
mod lent_copies;
mod lent_entries;
mod lent_results;
mod local_borrows;
mod member_stores;
mod optional_representation;
mod optional_slots;
mod optional_spelling;
mod out_places;
mod own_parameters;
mod owned_copies;
mod owner_paths;
mod parameter_writes;
mod program;
mod reached_agreement;
mod receiver_overwrites;
mod resolved_self;
mod resource_retains;
mod resource_transfers;
mod retained_copies;
mod same_class;
mod slot_conventions;
mod stable_collections;
mod unshared_writes;
mod value_arguments;
mod value_calls;
mod value_representation;
mod vtable_slots;
mod walked_places;

pub use abi_translation::verify_abi_translation;
pub use absent_values::verify_absent_values;
pub use bound_names::verify_bound_names;
pub use callee_effects::HarmlessCallees;
pub use class_equality_checks::{verify_class_equality_checks, EqualityParameters};
pub use closure_captures::{verify_closure_captures, verify_function_projections};
pub use collection_types::verify_collection_types;
pub use containment::verify_containment;
pub use departed_locals::verify_departed_locals;
pub use device_releases::verify_device_releases;
pub use exit_live_resources::verify_exit_live_resources;
pub use in_bounds::verify_in_bounds;
pub use kernel_in_bounds::verify_kernel_fitting;
pub use launch_aliasing::verify_launch_aliasing;
pub use lending_parameters::SlotBodies;
pub use lent_arguments::verify_lent_arguments;
pub use lent_captures::verify_lent_captures;
pub use lent_entries::verify_lent_entries;
pub use lent_results::verify_lent_results;
pub use local_borrows::verify_local_borrows;
pub use member_stores::verify_member_stores;
pub use optional_representation::{verify_optional_call_layouts, verify_optional_representation};
pub use optional_slots::verify_optional_slots;
pub use optional_spelling::verify_optional_spelling;
pub use out_places::verify_out_places;
pub use own_parameters::verify_own_parameter_instances;
pub use owned_copies::verify_owned_copies;
pub use parameter_writes::verify_parameter_writes;
pub use program::{verify_backend_bodies, verify_program, ProgramReport};
pub use reached_agreement::{
    verify_reached_agreement, AgreementGap, ReachedInstance, ReachedOrigin,
};
pub use receiver_overwrites::CreditedCalls;
pub use resolved_self::verify_resolved_self;
pub use resource_retains::verify_resource_retains;
pub use resource_transfers::verify_resource_transfers;
pub use retained_copies::verify_retained_copies;
pub use same_class::verify_same_class;
pub use slot_conventions::{verify_slot_conventions, SlotSpecification};
pub use stable_collections::verify_stable_collections;
pub use unshared_writes::verify_unshared_writes;
pub use value_arguments::verify_value_arguments;
pub use value_calls::verify_value_calls;
pub use value_representation::{verify_value_call_classes, verify_value_representation};
pub use vtable_slots::{verify_vtable_slots, SlotViolation};
pub use walked_places::verify_walked_places;

/// Largest delta the domain represents; past it a local is reported rather than
/// followed, which keeps the lattice finite.
const DELTA_CAP: i32 = 8;

/// A single violation detected during MIR verification.
#[derive(Debug, Clone)]
pub struct VerificationViolation {
    /// The local involved in the violation.
    pub local: Local,
    /// Human-readable name of the local (variable name or `_N` for temporaries).
    pub local_name: String,
    /// Description of the violation.
    pub message: String,
}

impl fmt::Display for VerificationViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.local, self.local_name, self.message)
    }
}

/// References owned for one local on one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Delta {
    /// Out of scope, or not yet reached on this path.
    Bottom,
    /// Out of scope after its storage ended on this path. Its slot is not
    /// cleared, so it still reads what it held.
    Ended,
    /// Live but never written on this path, so the local reads as null. Releasing
    /// one is a no-op: the release path checks for null before touching anything,
    /// which is what makes rebinding a declared-but-unassigned variable work.
    Uninit,
    /// Live but never written since its storage started again after ending on
    /// this path, around a loop: the slot still reads the value an earlier pass
    /// released, so releasing it frees that value a second time.
    Stale,
    Owned(i32),
    /// The count grew past [`DELTA_CAP`] — a reference acquired on every turn of a
    /// loop and never released. Reported rather than followed, which is also what
    /// bounds the lattice and makes the fixpoint terminate.
    Unbounded,
    /// A finding was already reported against this local; further ones would be
    /// consequences of it rather than separate defects.
    Suppressed,
}

impl Delta {
    fn shift(self, by: i32) -> Delta {
        match self {
            Delta::Bottom | Delta::Ended => Delta::Owned(by.max(0)),
            Delta::Uninit | Delta::Stale if by > 0 => Delta::Owned(by),
            Delta::Uninit => Delta::Uninit,
            Delta::Stale => Delta::Stale,
            Delta::Owned(n) if (0..=DELTA_CAP).contains(&(n + by)) => Delta::Owned(n + by),
            Delta::Owned(_) => Delta::Unbounded,
            Delta::Unbounded => Delta::Unbounded,
            Delta::Suppressed => Delta::Suppressed,
        }
    }

    /// `⊥` is the identity: the local is simply not live on that edge.
    ///
    /// Edges that disagree keep the larger count rather than collapsing to `⊤`.
    /// The disagreement is itself reported, by comparing the incoming edges
    /// directly, and a concrete value keeps the blocks downstream analysable —
    /// collapsing here would swallow a reference that grows around a loop, since
    /// every later state would already be `⊤`.
    fn join(self, other: Delta) -> Delta {
        match (self, other) {
            (Delta::Bottom, other) => other,
            (owned, Delta::Bottom) => owned,
            (Delta::Ended, other) => other,
            (owned, Delta::Ended) => owned,
            (Delta::Stale, Delta::Uninit) | (Delta::Uninit, Delta::Stale) => Delta::Stale,
            (Delta::Uninit | Delta::Stale, other) => other,
            (owned, Delta::Uninit | Delta::Stale) => owned,
            (Delta::Owned(left), Delta::Owned(right)) => Delta::Owned(left.max(right)),
            (Delta::Suppressed, _) | (_, Delta::Suppressed) => Delta::Suppressed,
            (Delta::Unbounded, _) | (_, Delta::Unbounded) => Delta::Unbounded,
        }
    }

    /// Whether two edges arrive holding the same number of references.
    ///
    /// `⊥` disagrees with nobody: the local is not live on that edge. Neither does
    /// an unwritten one — it reads null, so a release downstream frees the value the
    /// other edge owns and does nothing on this one. Both paths stay correct, which
    /// is what a merge exists to establish. The divergence worth reporting is
    /// between edges that both wrote the local and disagree on how many references
    /// they left holding. An edge that ended the local, its storage started again
    /// since or not, is not null: the slot still reads what was released, and a
    /// release downstream frees it a second time, so the edge disagrees with one
    /// owning a reference.
    fn owns_as_much_as(self, other: Delta) -> bool {
        match (self, other) {
            (Delta::Bottom, _) | (_, Delta::Bottom) => true,
            (Delta::Ended | Delta::Stale, Delta::Owned(owned))
            | (Delta::Owned(owned), Delta::Ended | Delta::Stale) => owned == 0,
            (Delta::Ended, _) | (_, Delta::Ended) => true,
            (Delta::Uninit | Delta::Stale, _) | (_, Delta::Uninit | Delta::Stale) => true,
            (left, right) => left == right,
        }
    }

    fn is_settled(self) -> bool {
        matches!(
            self,
            Delta::Bottom | Delta::Ended | Delta::Uninit | Delta::Stale | Delta::Owned(0)
        )
    }
}

impl fmt::Display for Delta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Delta::Bottom | Delta::Ended => write!(f, "out of scope"),
            Delta::Uninit => write!(f, "unwritten"),
            Delta::Stale => write!(f, "unwritten since its storage started again"),
            Delta::Owned(n) => write!(f, "{}", n),
            Delta::Unbounded => write!(f, "more than {}", DELTA_CAP),
            Delta::Suppressed => write!(f, "indeterminate"),
        }
    }
}

/// Ownership deltas for every tracked local at one program point.
type PathState = HashMap<Local, Delta>;

fn delta_of(state: &PathState, local: Local) -> Delta {
    state.get(&local).copied().unwrap_or(Delta::Bottom)
}

fn join_states(into: &mut PathState, from: &PathState) {
    for (local, delta) in from {
        let merged = delta_of(into, *local).join(*delta);
        into.insert(*local, merged);
    }
}

/// Verify the invariants a MIR body must hold after RC insertion and RC
/// elision: that its reference counts balance, and that every element it hands a
/// collection fills the slot it goes into.
///
/// Returns a (possibly empty) list of violations. A non-empty list indicates a bug
/// in lowering or in one of the RC passes, not in the program being compiled.
///
/// A body that runs on a GPU has no ownership account to check. Reference
/// counting is a property of the host heap; a kernel's values live in registers
/// and in buffers the host owns and releases, and the shader backends discard
/// every RC operation. Reading such a body through the host's rules reports a
/// leak for each value the kernel holds.
///
/// With nothing found of its calls, every call to a function of the
/// program is taken as harmful; see [`verify_body_with_credited_calls`].
pub fn verify_body(body: &Body, ownership: &OwnershipFacts) -> Vec<VerificationViolation> {
    verify_body_with_credited_calls(body, ownership, None)
}

/// [`verify_body`], judging the borrowed locals the body records against
/// `credited`: which of its calls to the program are harmless, and what the
/// others overwrite, by the verifiers' own rules ([`HarmlessCallees`]), never
/// by the pass's analysis; `None` takes every such call as harmful.
pub fn verify_body_with_credited_calls(
    body: &Body,
    ownership: &OwnershipFacts,
    credited: Option<&CreditedCalls>,
) -> Vec<VerificationViolation> {
    let mut violations = verify_callees(body);
    if matches!(
        body.execution_model,
        ExecutionModel::GpuKernel | ExecutionModel::GpuDevice
    ) {
        return violations;
    }

    let env_captures: HashSet<Local> = body.captures.env_capture_locals.iter().copied().collect();
    let (borrows, borrow_violations) = local_borrows::held_borrows(body, ownership, credited);
    violations.extend(borrow_violations);
    let tracked = collect_tracked_locals(body, ownership, &env_captures, &borrows);
    let managed_params = collect_managed_param_locals(body);
    let reachable = reachable_block_indices(body);

    violations.extend(verify_collection_element_width(body));
    violations.extend(own_parameters::verify_own_parameter_instances(body));
    violations.extend(parameter_writes::verify_parameter_writes(body, ownership));
    flag_decref_on_params(body, ownership, &managed_params, &mut violations);

    violations.extend(drop_flags::flag_write_violations(body));
    let walk = Walk {
        body,
        tracked: &tracked,
        borrows: &borrows,
        flags: DropFlags::of(body),
    };
    let fixpoint = run_to_fixpoint(&walk, ownership, &reachable);
    report_path_findings(&walk, &reachable, &fixpoint.entries, &mut violations);
    report_join_divergences(&walk, &reachable, &fixpoint.exits, &mut violations);
    violations
}

/// Every call whose argument modes disagree with the parameters its callee
/// takes over or keeps, paired with the function making it.
///
/// A runtime entry point keeps exactly the positions its declaration stores
/// ([`crate::runtime_effects::RuntimeEffect::stores`]); a call passes those
/// [`ArgMode::Donated`] and nothing else so. A copy-on-write or append
/// receiver is taken over and handed back
/// ([`crate::runtime_effects::RuntimeEffect::takes_over`]), so a call passes
/// it [`ArgMode::Owned`].
///
/// A parameter's mode is a contract between a body and every call to it: an
/// argument passed [`ArgMode::Owned`] to a parameter the callee only borrows
/// leaks the reference the caller funded, and one lent to a parameter the
/// callee owns is released by both. Neither side's body shows the mismatch on
/// its own, so this is checked across the whole program. A call through a
/// closure follows its value's convention instead
/// ([`value_calls::verify_value_calls`]), and one through a vtable reaches no
/// owned parameter — which is why a function taking a parameter over must
/// also be lowered into one body, named nowhere but as the callee of a call,
/// and called by no GPU body (see [`owner_violations`]).
pub fn verify_owned_argument_modes(
    program: &[(Symbol, Body)],
    facts: &ProgramFacts,
) -> Vec<(Symbol, VerificationViolation)> {
    let owned: HashMap<&Symbol, &[bool]> = (program.iter().zip(facts.iter()))
        .map(|((symbol, _), facts)| (symbol, facts.ownership().owned_params.as_slice()))
        .collect();
    let mut violations: Vec<(Symbol, VerificationViolation)> = program
        .iter()
        .flat_map(|(symbol, body)| {
            body.basic_blocks
                .iter()
                .filter_map(|block| block.terminator.as_ref())
                .filter_map(|terminator| argument_mode_violation(body, &terminator.kind, &owned))
                .map(move |violation| (symbol.clone(), violation))
        })
        .collect();
    violations.extend(owner_violations(program, facts));
    violations
}

/// Every function of `program` taking a parameter over that a runtime thunk
/// calls without a MIR call naming it, listed in `synthesized`. Such a call
/// lends every argument, so the function would release a reference no caller
/// handed it. A vtable slot hands what it owns instead, which
/// `slot_conventions::verify_slot_conventions` checks.
pub fn verify_owners_are_called_directly(
    program: &[(Symbol, Body)],
    facts: &ProgramFacts,
    synthesized: &HashSet<Symbol>,
) -> Vec<(Symbol, VerificationViolation)> {
    (program.iter().zip(facts.iter()))
        .filter(|((symbol, _), facts)| {
            synthesized.contains(symbol) && facts.ownership().owned_params.contains(&true)
        })
        .map(|((symbol, body), _)| {
            let message = "is called through a runtime thunk, which lends every argument, \
                           yet takes a parameter over";
            (symbol.clone(), body_violation(body, message.to_string()))
        })
        .collect()
}

/// Every place `program` reaches a function taking a parameter over other than
/// through a host call whose modes [`argument_mode_violation`] checks: a second
/// body lowered under its symbol, a mention that is not a call's callee, and a
/// call from a GPU body, which funds no reference.
fn owner_violations(
    program: &[(Symbol, Body)],
    facts: &ProgramFacts,
) -> Vec<(Symbol, VerificationViolation)> {
    let owners: HashSet<&Symbol> = (program.iter().zip(facts.iter()))
        .filter(|(_, facts)| facts.ownership().owned_params.contains(&true))
        .map(|((symbol, _), _)| symbol)
        .collect();
    if owners.is_empty() {
        return Vec::new();
    }
    // A closure body is reached through its value, by calls following the
    // value's convention, which `value_calls::verify_value_calls` checks;
    // building the closure is no mention of it.
    let named_owners: HashSet<&Symbol> = (program.iter())
        .filter(|(symbol, body)| owners.contains(symbol) && body.captures.closure.is_none())
        .map(|(symbol, _)| symbol)
        .collect();
    let mut lowered: HashMap<&Symbol, usize> = HashMap::new();
    let mut violations = Vec::new();
    for (symbol, body) in program {
        if owners.contains(symbol) {
            let count = lowered.entry(symbol).or_default();
            *count += 1;
            if *count == 2 {
                let message = "is lowered into more than one body, yet takes a parameter over";
                violations.push((symbol.clone(), body_violation(body, message.to_string())));
            }
        }
        violations.extend(
            mention_violations(body, &named_owners)
                .into_iter()
                .map(|violation| (symbol.clone(), violation)),
        );
    }
    violations
}

/// The violations `body` raises by reaching an owner other than through a host
/// call to it.
fn mention_violations(body: &Body, owners: &HashSet<&Symbol>) -> Vec<VerificationViolation> {
    let mut mentions = OwnerMentions {
        owners,
        counts: HashMap::new(),
    };
    mentions.visit_body(body);
    let mut violations = Vec::new();
    for (owner, named) in mentions.counts {
        let called = direct_calls_to(body, &owner);
        let callee = owner.link_name();
        if named > called {
            let message = format!("names {callee}, which takes a parameter over, as a value");
            violations.push(body_violation(body, message));
        }
        if called > 0 && body.is_gpu() {
            let message = format!("is a GPU body calling {callee}, which takes a parameter over");
            violations.push(body_violation(body, message));
        }
    }
    violations
}

/// How many calls in `body` name `callee` as the function they call.
fn direct_calls_to(body: &Body, callee: &Symbol) -> usize {
    body.basic_blocks
        .iter()
        .filter_map(|block| block.terminator.as_ref())
        .filter(|terminator| match &terminator.kind {
            TerminatorKind::Call { func, .. } => func.called_symbol() == Some(callee),
            TerminatorKind::VirtualCall { .. }
            | TerminatorKind::GpuLaunch { .. }
            | TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => false,
        })
        .count()
}

/// A violation of `body` as a whole, reported against its return slot.
fn body_violation(body: &Body, message: String) -> VerificationViolation {
    VerificationViolation {
        local: Local(0),
        local_name: local_display_name(body, Local(0)),
        message,
    }
}

/// Counts every mention of one of `owners`: each operand naming it, and
/// each closure built over it, which reaches it through no call naming it.
struct OwnerMentions<'o> {
    owners: &'o HashSet<&'o Symbol>,
    counts: HashMap<Symbol, usize>,
}

impl OwnerMentions<'_> {
    fn mention(&mut self, symbol: &Symbol) {
        if self.owners.contains(symbol) {
            *self.counts.entry(symbol.clone()).or_default() += 1;
        }
    }
}

impl Visitor for OwnerMentions<'_> {
    fn visit_assign(&mut self, block: BasicBlock, _place: &Place, rvalue: &Rvalue) {
        if let Rvalue::Aggregate(AggregateKind::Closure(symbol, _), _) = rvalue {
            self.mention(symbol);
        }
        self.visit_rvalue(rvalue, block);
    }

    fn visit_function(&mut self, function: &FunctionConstant, _location: BasicBlock) {
        self.mention(&function.symbol);
    }
}

/// Who holds the reference an argument carries once its call returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    /// The caller: the callee only borrowed it.
    Caller,
    /// The callee, which took the parameter over and releases it.
    Callee,
    /// The container a runtime entry point stored it in.
    Container,
}

impl Holder {
    /// The holder a call passing an argument in `mode` promises.
    fn promised_by(mode: ArgMode) -> Self {
        match mode {
            ArgMode::Borrowed | ArgMode::Out => Holder::Caller,
            ArgMode::Owned => Holder::Callee,
            ArgMode::Donated => Holder::Container,
        }
    }

    /// How a call promising this holder passes the argument.
    fn passing(self) -> &'static str {
        match self {
            Holder::Caller => "lends",
            Holder::Callee => "hands over",
            Holder::Container => "donates",
        }
    }

    /// What a callee whose parameter this holder ends up with does with it.
    fn expected(self) -> &'static str {
        match self {
            Holder::Caller => "only borrows it",
            Holder::Callee => "takes it over",
            Holder::Container => "keeps it",
        }
    }
}

/// The holder the callee `func` leaves the argument at `position` with: the
/// container when a runtime entry point's declaration stores it, the callee
/// when the declaration takes it over and hands one back (a copy-on-write or
/// append receiver) or the program function takes it over, and the caller
/// otherwise.
fn declared_holder(
    func: Option<&Operand>,
    owned_params: Option<&[bool]>,
    position: usize,
) -> Holder {
    let effect = func.and_then(Operand::called_runtime_effect);
    let stores = effect.is_some_and(|effect| effect.stores(position));
    let takes_over = effect.is_some_and(|effect| effect.takes_over(position))
        || owned_params.and_then(|params| params.get(position)) == Some(&true);
    if stores {
        Holder::Container
    } else if takes_over {
        Holder::Callee
    } else {
        Holder::Caller
    }
}

/// The violation a call raises when an argument's mode disagrees with who its
/// callee leaves holding the reference.
fn argument_mode_violation(
    body: &Body,
    kind: &TerminatorKind,
    owned: &HashMap<&Symbol, &[bool]>,
) -> Option<VerificationViolation> {
    let (func, args, modes, destination) = match kind {
        // A call through a function value follows the convention of the
        // value's type, which `value_calls::verify_value_calls` checks, and
        // a call through a vtable slot the slot's, which
        // `slot_conventions::verify_slot_conventions` checks.
        TerminatorKind::Call {
            func: Operand::Copy(_) | Operand::Move(_),
            ..
        }
        | TerminatorKind::VirtualCall { .. } => return None,
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            destination,
            ..
        } => (Some(func), args, arg_modes, destination),
        TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return None,
    };
    let callee = func.and_then(Operand::called_symbol);
    let owned_params = callee.and_then(|symbol| owned.get(symbol)).copied();
    let (position, promised, expected) = (0..args.len()).find_map(|position| {
        let promised = Holder::promised_by(arg_mode(modes, position));
        let expected = declared_holder(func, owned_params, position);
        (promised != expected).then_some((position, promised, expected))
    })?;
    let callee = callee.map_or_else(|| "a dynamic callee".to_string(), Symbol::link_name);
    Some(VerificationViolation {
        local: destination.local,
        local_name: local_display_name(body, destination.local),
        message: format!(
            "the call to {callee} {} argument {position}, but the callee {}",
            promised.passing(),
            expected.expected()
        ),
    })
}

/// Every call and launch whose target names no function: a call's callee is
/// the symbol of the function it calls or a place holding the closure it calls
/// through, and a launch names its kernel's symbol. A constant in either place
/// is a name no later pass can resolve.
pub fn verify_callees(body: &Body) -> Vec<VerificationViolation> {
    body.basic_blocks
        .iter()
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| callee_violation(body, &terminator.kind))
        .collect()
}

/// The violation a terminator's target raises, if it names no function.
fn callee_violation(body: &Body, kind: &TerminatorKind) -> Option<VerificationViolation> {
    let (message, destination) = match kind {
        TerminatorKind::Call {
            func, destination, ..
        } => match func {
            Operand::Constant(constant) => (
                format!("a call's callee is the constant {constant}, not a function's symbol"),
                destination,
            ),
            Operand::Function(_) | Operand::Copy(_) | Operand::Move(_) => return None,
        },
        TerminatorKind::GpuLaunch {
            kernel,
            destination,
            ..
        } => match kernel {
            Operand::Function(_) => return None,
            Operand::Constant(_) | Operand::Copy(_) | Operand::Move(_) => (
                format!("a launch's kernel is {kernel}, not the kernel's symbol"),
                destination,
            ),
        },
        TerminatorKind::VirtualCall { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return None,
    };
    Some(VerificationViolation {
        local: destination.local,
        local_name: local_display_name(body, destination.local),
        message,
    })
}

/// Locals whose ownership this function is responsible for: managed, not the
/// return slot, not a borrowed parameter, not an environment capture — a
/// closure's captures are released by its environment's drop thunk, not by
/// the body that reads them — and not a local borrowing from a place the body
/// owns, which holds no reference of its own. A parameter the body takes over
/// is tracked like a local of its own, holding the one reference its caller
/// funded.
fn collect_tracked_locals(
    body: &Body,
    ownership: &OwnershipFacts,
    env_captures: &HashSet<Local>,
    borrows: &HashSet<Local>,
) -> Vec<Local> {
    (0..body.local_decls.len())
        .map(Local)
        .filter(|&local| {
            (local.0 > body.arg_count || ownership.is_owned_param(local))
                && !env_captures.contains(&local)
                && !borrows.contains(&local)
                && body.holds_counted_local(local)
        })
        .collect()
}

/// Managed parameter locals — caller-owned, must never receive a callee-side DecRef.
fn collect_managed_param_locals(body: &Body) -> HashSet<Local> {
    (1..body.local_decls.len().min(body.arg_count + 1))
        .map(Local)
        .filter(|&local| body.holds_counted_local(local))
        .collect()
}

fn reachable_block_indices(body: &Body) -> Vec<usize> {
    let unreachable: HashSet<usize> = body.find_unreachable_blocks().into_iter().collect();
    (0..body.basic_blocks.len())
        .filter(|index| !unreachable.contains(index))
        .collect()
}

/// IncRef on parameters is legal (a callee-side copy needs its own reference);
/// DecRef on parameters corrupts the caller's reference count and is rejected.
///
/// Only the parameter's own value is the caller's. A DecRef through a projection
/// of it — releasing the value a store into `self.field` replaced — releases
/// what the object owns, and is legal. So is releasing an `out` parameter's
/// value before a new one is assigned to it: the caller handed that reference
/// over, and takes the new value back through its slot.
fn flag_decref_on_params(
    body: &Body,
    ownership: &OwnershipFacts,
    managed_params: &HashSet<Local>,
    violations: &mut Vec<VerificationViolation>,
) {
    let written_back = crate::mir::body::written_back_out_params(body);
    let managed_params: HashSet<Local> = managed_params
        .difference(&written_back)
        .copied()
        .filter(|local| !ownership.is_owned_param(*local))
        .collect();
    let mut seen: Vec<Local> = Vec::new();
    for block in &body.basic_blocks {
        for stmt in &block.statements {
            if let StatementKind::DecRef(place) = &stmt.kind {
                if place.projection.is_empty()
                    && managed_params.contains(&place.local)
                    && !seen.contains(&place.local)
                {
                    seen.push(place.local);
                }
            }
        }
    }
    seen.sort_by_key(|local| local.0);
    for local in seen {
        violations.push(VerificationViolation {
            local,
            local_name: local_display_name(body, local),
            message:
                "DecRef emitted for a parameter local; parameters are caller-owned and must not be RC-managed by the callee"
                    .to_string(),
        });
    }
}

/// What the ownership dataflow walks: the body, the locals it tracks, and the
/// drop flags its states are kept apart by.
struct Walk<'b> {
    body: &'b Body,
    tracked: &'b [Local],
    /// The locals checked to borrow ([`local_borrows::held_borrows`]), which
    /// hold no reference of their own.
    borrows: &'b HashSet<Local>,
    flags: DropFlags,
}

/// Ownership deltas at one program point, kept apart by the values the drop
/// flags hold along the paths reaching it.
type FlowState = Partitioned<PathState>;

impl Walk<'_> {
    /// The state a block nothing reaches is analysed from: one set of paths,
    /// owning nothing.
    fn unentered(&self) -> FlowState {
        Partitioned::single(self.flags.on_entry(), PathState::new())
    }

    /// `state`, the exit of block `from`, as it enters `to`.
    fn on_edge(&self, from: usize, to: usize, state: &FlowState) -> FlowState {
        match &self.body.basic_blocks[from].terminator {
            Some(terminator) => state.along_edge(&self.flags, &terminator.kind, to),
            None => state.clone(),
        }
    }
}

/// Join `from` into `into`; whether `into` changed.
fn join_changed(into: &mut PathState, from: &PathState) -> bool {
    let before = into.clone();
    join_states(into, from);
    *into != before
}

/// The converged ownership dataflow: each reachable block's entry state, and
/// the state that entry leaves at the block's exit.
struct Fixpoint {
    entries: HashMap<usize, FlowState>,
    exits: HashMap<usize, FlowState>,
}

/// Forward dataflow to a fixpoint over the reachable blocks.
///
/// Findings are not raised here: a block is re-analysed whenever a predecessor
/// changes, so reporting mid-iteration would emit the same finding repeatedly and
/// report states that later iterations correct.
///
/// Each block's exit is kept from its last analysis. That analysis ran over the
/// converged entry: a change to an entry always queues its block again, and a
/// queued block reads its entry only when it is dequeued. A reachable block the
/// walk never enters still gets an exit, computed from the empty state.
fn run_to_fixpoint(walk: &Walk, ownership: &OwnershipFacts, reachable: &[usize]) -> Fixpoint {
    let body = walk.body;
    let is_reachable = block_mask(body, reachable);
    let mut entries: HashMap<usize, FlowState> = HashMap::new();
    let mut exits: HashMap<usize, FlowState> = HashMap::new();
    let mut analysed = vec![false; body.basic_blocks.len()];
    let mut queued = vec![false; body.basic_blocks.len()];
    let mut worklist: VecDeque<usize> = VecDeque::new();

    if is_reachable.first().copied().unwrap_or(false) {
        let entry = entry_state(ownership, walk.tracked);
        entries.insert(0, Partitioned::single(walk.flags.on_entry(), entry));
        worklist.push_back(0);
        queued[0] = true;
    }

    while let Some(bb) = worklist.pop_front() {
        queued[bb] = false;
        analysed[bb] = true;
        let mut state = entries
            .get(&bb)
            .cloned()
            .unwrap_or_else(|| walk.unentered());
        run_block(walk, bb, &mut state, &mut Vec::new());

        for successor in followed_successors(body, bb) {
            if !is_reachable[successor] {
                continue;
            }
            let along = walk.on_edge(bb, successor, &state);
            let entry = entries
                .entry(successor)
                .or_insert_with(Partitioned::unreached);
            let changed = entry.join(&along, join_changed);
            if (changed || !analysed[successor]) && !queued[successor] {
                worklist.push_back(successor);
                queued[successor] = true;
            }
        }
        exits.insert(bb, state);
    }

    for bb in reachable {
        if !exits.contains_key(bb) {
            exits.insert(*bb, exit_state_of(walk, *bb, &entries));
        }
    }
    Fixpoint { entries, exits }
}

/// What the body owns on entry: the one reference each parameter it takes over
/// was handed.
fn entry_state(ownership: &OwnershipFacts, tracked: &[Local]) -> PathState {
    tracked
        .iter()
        .filter(|local| ownership.is_owned_param(**local))
        .map(|local| (*local, Delta::Owned(1)))
        .collect()
}

/// A per-block flag, set for each block in `blocks`.
fn block_mask(body: &Body, blocks: &[usize]) -> Vec<bool> {
    let mut mask = vec![false; body.basic_blocks.len()];
    for bb in blocks {
        mask[*bb] = true;
    }
    mask
}

/// Each reachable block's reachable predecessors, in ascending block order and
/// listed once however many edges they send it.
fn reachable_predecessors(body: &Body, reachable: &[usize]) -> HashMap<usize, Vec<usize>> {
    let is_reachable = block_mask(body, reachable);
    let mut predecessors: HashMap<usize, Vec<usize>> = HashMap::new();
    for candidate in reachable {
        for successor in followed_successors(body, *candidate) {
            if !is_reachable[successor] {
                continue;
            }
            let incoming = predecessors.entry(successor).or_default();
            if incoming.last() != Some(candidate) {
                incoming.push(*candidate);
            }
        }
    }
    predecessors
}

/// Blocks the analysis follows out of `bb`.
///
/// A call that never returns has no successor to carry state into, whatever block
/// the terminator names: the path stops at the call, so what the caller was still
/// holding is not a leak. The block itself stays reachable — every one of these
/// sits on a failure branch that some other edge also reaches.
fn followed_successors(body: &Body, bb: usize) -> Vec<usize> {
    let Some(terminator) = body.basic_blocks[bb].terminator.as_ref() else {
        return Vec::new();
    };
    if terminator_diverges(&terminator.kind) {
        return Vec::new();
    }
    terminator
        .successors()
        .into_iter()
        .map(|block| block.0)
        .collect()
}

/// Whether a terminator hands control to a callee that never gives it back.
fn terminator_diverges(kind: &TerminatorKind) -> bool {
    match kind {
        TerminatorKind::Call { func, .. } => func
            .called_runtime_effect()
            .is_some_and(|effect| effect.diverges.is_some()),
        TerminatorKind::VirtualCall { .. }
        | TerminatorKind::GpuLaunch { .. }
        | TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => false,
    }
}

/// Exit state of a block, recomputed from its converged entry state.
fn exit_state_of(walk: &Walk, bb: usize, entries: &HashMap<usize, FlowState>) -> FlowState {
    let mut state = entries
        .get(&bb)
        .cloned()
        .unwrap_or_else(|| walk.unentered());
    run_block(walk, bb, &mut state, &mut Vec::new());
    state
}

/// Re-run each block over its converged entry state, this time raising findings.
fn report_path_findings(
    walk: &Walk,
    reachable: &[usize],
    entries: &HashMap<usize, FlowState>,
    violations: &mut Vec<VerificationViolation>,
) {
    for bb in reachable {
        let mut state = entries.get(bb).cloned().unwrap_or_else(|| walk.unentered());
        run_block(walk, *bb, &mut state, violations);

        let returns = walk.body.basic_blocks[*bb]
            .terminator
            .as_ref()
            .is_some_and(|terminator| matches!(terminator.kind, TerminatorKind::Return));
        if !returns {
            continue;
        }
        let mut found = Vec::new();
        for paths in state.states() {
            report_leaks_at_return(walk, *bb, paths, &mut found);
        }
        push_unique(violations, found);
    }
}

/// Every tracked local still owning a reference at the return ending `bb`.
fn report_leaks_at_return(
    walk: &Walk,
    bb: usize,
    state: &PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    for local in walk.tracked {
        let delta = delta_of(state, *local);
        if delta.is_settled() || delta == Delta::Suppressed {
            continue;
        }
        violations.push(VerificationViolation {
            local: *local,
            local_name: local_display_name(walk.body, *local),
            message: format!(
                "still owns {} reference(s) at the return in bb{}; the release is missing on this path",
                delta, bb
            ),
        });
    }
}

/// Add each of `found` to `violations` but those already found among it: two
/// sets of paths kept apart by their drop flags report one defect once.
fn push_unique(violations: &mut Vec<VerificationViolation>, found: Vec<VerificationViolation>) {
    let mut seen: Vec<(Local, String)> = Vec::new();
    for violation in found {
        let key = (violation.local, violation.message.clone());
        if !seen.contains(&key) {
            seen.push(key);
            violations.push(violation);
        }
    }
}

/// A local reaching a merge with different deltas on two edges was released on one
/// path and stranded on the other — the shape every reference-counting seam bug
/// takes, and the reason this analysis is path-sensitive.
fn report_join_divergences(
    walk: &Walk,
    reachable: &[usize],
    exits: &HashMap<usize, FlowState>,
    violations: &mut Vec<VerificationViolation>,
) {
    let body = walk.body;
    let predecessors = reachable_predecessors(body, reachable);
    for bb in reachable {
        let Some(incoming) = predecessors.get(bb) else {
            continue;
        };
        if incoming.len() < 2 {
            continue;
        }

        let edge_states: Vec<(usize, FlowState)> = incoming
            .iter()
            .filter_map(|pred| Some((*pred, walk.on_edge(*pred, *bb, exits.get(pred)?))))
            .collect();
        // Paths whose drop flags disagree never merge: a release behind a
        // flag tells them apart, so only edges arriving with one valuation
        // of the flags are compared.
        let mut incoming_exits: BTreeMap<&Valuation, Vec<(usize, &PathState)>> = BTreeMap::new();
        for (pred, state) in &edge_states {
            for (valuation, paths) in state.valued_states() {
                incoming_exits
                    .entry(valuation)
                    .or_default()
                    .push((*pred, paths));
            }
        }

        for local in walk.tracked {
            let divergence =
                (incoming_exits.values()).find_map(|exits| first_divergence(exits, *local));
            if let Some(divergence) = divergence {
                let (base_bb, base, other_bb, other) = divergence;
                violations.push(VerificationViolation {
                    local: *local,
                    local_name: local_display_name(body, *local),
                    message: format!(
                        "ownership diverges entering bb{}: bb{} owns {}, bb{} owns {}",
                        bb, base_bb, base, other_bb, other
                    ),
                });
            }
        }
    }
}

/// The first pair of in-edges that disagree about how many references they own.
///
/// Edges are compared by what they own, not by which state says so: a local that
/// was never written and one that was written and released both own nothing, and
/// arriving at a merge by either route is the same thing.
fn first_divergence(
    exits: &[(usize, &PathState)],
    local: Local,
) -> Option<(usize, Delta, usize, Delta)> {
    let counted = |(bb, state): &(usize, &PathState)| (*bb, delta_of(state, local));
    let comparable = |(_, delta): &(usize, Delta)| !matches!(delta, Delta::Suppressed);

    let (base_bb, base) = exits.iter().map(counted).find(comparable)?;
    exits
        .iter()
        .map(counted)
        .find(|(_, delta)| comparable(&(0, *delta)) && !delta.owns_as_much_as(base))
        .map(|(other_bb, other)| (base_bb, base, other_bb, other))
}

/// Apply every statement and then the terminator of one block to `state`,
/// each set of paths on its own; a write to a drop flag moves each set to
/// the flag's new value.
fn run_block(
    walk: &Walk,
    bb: usize,
    state: &mut FlowState,
    violations: &mut Vec<VerificationViolation>,
) {
    let (body, tracked) = (walk.body, walk.tracked);
    let block = &body.basic_blocks[bb];
    let credits = retain_credits((body, walk.borrows), &block.statements);
    let mut found = Vec::new();

    for (index, stmt) in block.statements.iter().enumerate() {
        if credits.absorbed.contains(&index) {
            continue;
        }
        for paths in state.states_mut() {
            apply_statement((body, walk.borrows), stmt, tracked, paths, &mut found);
            if let Some(funded) = credits.funded_reads.get(&index) {
                adjust(paths, tracked, *funded, 1);
            }
        }
        if let Some((flag, value)) = walk.flags.write_of(&stmt.kind) {
            state.write(flag, value, join_changed);
        }
    }

    if let Some(terminator) = &block.terminator {
        for paths in state.states_mut() {
            apply_terminator(body, &terminator.kind, tracked, paths, &mut found);
        }
    }
    if state.len() > 1 {
        push_unique(violations, found);
    } else {
        violations.extend(found);
    }
}

/// Where the reference an `IncRef` pays for lands.
#[derive(Debug, Default)]
struct RetainCredits {
    /// Statement indices of retains whose reference is claimed elsewhere, so the
    /// retain itself moves no delta.
    absorbed: HashSet<usize>,
    /// Statement index of a read, and the local its retain pays for. The credit is
    /// applied where the read happens rather than where the retain does: rebinding
    /// releases the old value in between, and crediting early would let that
    /// release consume the reference meant for the new binding.
    funded_reads: HashMap<usize, Local>,
}

/// Work out, for every `IncRef` in a block, where the reference it pays for lands.
fn retain_credits(owner: (&Body, &HashSet<Local>), statements: &[Statement]) -> RetainCredits {
    let mut credits = RetainCredits::default();
    for (index, stmt) in statements.iter().enumerate() {
        let StatementKind::IncRef(incremented) = &stmt.kind else {
            continue;
        };
        // Retaining a field pays for the read that takes it out, and that read is
        // what credits its destination. Nothing else may claim it: crediting the
        // value holding the field would read as a reference it acquired and leaked.
        if !incremented.projection.is_empty() {
            credits.absorbed.insert(index);
            continue;
        }
        match reader_of(owner, statements, index, incremented) {
            Some(Reader::Alias(at, local)) => {
                credits.absorbed.insert(index);
                credits.funded_reads.insert(at, local);
            }
            Some(Reader::Slot) => {
                credits.absorbed.insert(index);
            }
            None => {}
        }
    }
    credits
}

/// What claims the reference a retain pays for.
enum Reader {
    /// A read at this statement index, landing in this local.
    Alias(usize, Local),
    /// A slot inside a value, which owns the reference from then on. No tracked
    /// local holds it, so no delta moves.
    Slot,
}

/// Find what claims the reference retained at `index`, if anything does.
///
/// The reader need not be the next statement: rebinding a variable releases the old
/// value between retaining the new one and storing it, and the release of an
/// unrelated local says nothing about what this retain funds. The scan stops at
/// anything that changes what the retained place holds or owns, because past that
/// point a later read is reading a different value than the one paid for. An
/// assignment that takes the retained local's reference over (a cast of it)
/// stops it too: the retain paid for the local keeping a reference past it.
fn reader_of(
    owner: (&Body, &HashSet<Local>),
    statements: &[Statement],
    index: usize,
    retained: &Place,
) -> Option<Reader> {
    for (at, stmt) in statements.iter().enumerate().skip(index + 1) {
        match &stmt.kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
                if moves_place_into_an_aggregate(rvalue, retained) {
                    return None;
                }
                if stores_place_in_a_value(dest, rvalue, retained) {
                    return Some(Reader::Slot);
                }
                if reads_place_without_owning(rvalue, retained) && dest.projection.is_empty() {
                    return Some(Reader::Alias(at, dest.local));
                }
                if *dest == *retained
                    || assignment_consumed_locals(owner, dest, rvalue).contains(&retained.local)
                {
                    return None;
                }
            }
            StatementKind::DecRef(place) | StatementKind::Dealloc(place) => {
                if place == retained {
                    return None;
                }
            }
            StatementKind::StorageDead(place, _) => {
                if place == retained {
                    return None;
                }
            }
            StatementKind::StorageLive(_)
            | StatementKind::IncRef(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => {}
        }
    }
    None
}

/// Whether an assignment puts `place` inside a value that owns it from then on:
/// a field of an aggregate being built, or a slot of a container being written.
///
/// The reference stored there belongs to the container, which releases it when it
/// dies. No tracked local holds it, so the retain that paid for it moves no delta —
/// and an aggregate built without a retain is copying values that were already
/// owned, which is why the store itself never consumes anything.
fn stores_place_in_a_value(dest: &Place, rvalue: &Rvalue, place: &Place) -> bool {
    match rvalue {
        Rvalue::Aggregate(_, operands) => operands
            .iter()
            .any(|operand| matches!(operand, Operand::Copy(source) if source == place)),
        Rvalue::Use(operand) => !dest.projection.is_empty() && reads(operand, place),
        Rvalue::Cast(_, _)
        | Rvalue::Ref(_)
        | Rvalue::BinaryOp(_, _, _)
        | Rvalue::UnaryOp(_, _)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(_, _)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => false,
    }
}

/// Whether an aggregate takes `place` over by moving it whole into a slot.
///
/// The retain before such a store pays for the moved local itself, which the
/// aggregate then consumes — see [`aggregate_taken_locals`].
fn moves_place_into_an_aggregate(rvalue: &Rvalue, place: &Place) -> bool {
    place.projection.is_empty()
        && matches!(rvalue, Rvalue::Aggregate(_, operands)
            if operands.iter().any(|operand| matches!(operand, Operand::Move(moved) if moved == place)))
}

/// The locals an aggregate takes over: each one it moves whole into a slot of
/// a value holding references. RC elision spells a copy of a local that dies
/// right after it as such a move, the local's own reference going into the
/// slot; a retain before the store pays for the local, as
/// [`moves_place_into_an_aggregate`] credits it.
fn aggregate_taken_locals(body: &Body, rvalue: &Rvalue) -> Vec<Local> {
    let Rvalue::Aggregate(_, operands) = rvalue else {
        return Vec::new();
    };
    (operands.iter())
        .filter_map(|operand| bare_local_moved(body, operand))
        .collect()
}

/// Whether an operand reads exactly `place`, however it is spelled.
fn reads(operand: &Operand, place: &Place) -> bool {
    match operand {
        Operand::Copy(source) | Operand::Move(source) => source == place,
        Operand::Constant(_) | Operand::Function(_) => false,
    }
}

fn apply_statement(
    (body, borrows): (&Body, &HashSet<Local>),
    stmt: &Statement,
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    match &stmt.kind {
        StatementKind::StorageLive(place) => {
            if tracked.contains(&place.local) {
                let started = match delta_of(state, place.local) {
                    Delta::Ended | Delta::Stale => Delta::Stale,
                    Delta::Bottom
                    | Delta::Uninit
                    | Delta::Owned(_)
                    | Delta::Unbounded
                    | Delta::Suppressed => Delta::Uninit,
                };
                state.insert(place.local, started);
            }
        }
        // Every end must find the binding owning nothing: a scope or a
        // consuming end after the release RC insertion put before it, a
        // moved end after the `move` handed its reference over. A moved end
        // still owning one names a hand-over that transferred nothing.
        StatementKind::StorageDead(place, cause) => match cause {
            crate::mir::EndCause::Scope
            | crate::mir::EndCause::Consumed
            | crate::mir::EndCause::Moved => {
                flag_leak_at_scope_end(body, place, tracked, state, violations);
            }
        },
        // A retain whose reference is claimed elsewhere never reaches here: the
        // block skips it and credits the claimant instead. What is left pays for
        // the local it names.
        StatementKind::IncRef(place) => adjust(state, tracked, place.local, 1),
        StatementKind::DecRef(place) => {
            release(body, place, tracked, state, violations);
        }
        StatementKind::Dealloc(place) => {
            release_dealloc(body, place, tracked, state, violations);
        }
        StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue) => {
            if dest.projection.is_empty() && rvalue_is_owning(rvalue) {
                adjust(state, tracked, dest.local, 1);
            }
            for consumed in assignment_consumed_locals((body, borrows), dest, rvalue) {
                release(body, &Place::new(consumed), tracked, state, violations);
            }
        }
        StatementKind::Nop | StatementKind::ReadHeader(_) => {}
    }
}

/// The locals whose reference assigning `rvalue` to `dest` takes over, each
/// released by the assignment: the one answer [`apply_statement`] applies and
/// [`reader_of`] stops its scan at.
fn assignment_consumed_locals(
    (body, borrows): (&Body, &HashSet<Local>),
    dest: &Place,
    rvalue: &Rvalue,
) -> Vec<Local> {
    if takes_no_reference(body, dest, rvalue) || is_borrowing_cast(borrows, dest, rvalue) {
        return Vec::new();
    }
    let mut consumed = consumed_bare_locals(body, rvalue);
    consumed.extend(aggregate_taken_locals(body, rvalue));
    consumed
}

/// Whether `rvalue` cast into `dest` leaves its source's reference where it
/// was: a whole local holding a value as its bytes — an optional built from a
/// counted placeholder spelling of the absent value — reads what it is cast
/// from and holds no reference to it.
fn takes_no_reference(body: &Body, dest: &Place, rvalue: &Rvalue) -> bool {
    matches!(rvalue, Rvalue::Cast(_, _))
        && dest.projection.is_empty()
        && body
            .local_decls
            .get(dest.local.0)
            .is_some_and(|decl| body.value_layout(&decl.ty.kind).is_some())
}

/// Whether `rvalue` casts into `dest`, a whole local checked to borrow, which
/// holds no reference of its own: the cast re-spells the value its source
/// holds (`n Node?` lent `a`) and leaves the source's reference with it.
fn is_borrowing_cast(borrows: &HashSet<Local>, dest: &Place, rvalue: &Rvalue) -> bool {
    matches!(rvalue, Rvalue::Cast(_, _))
        && dest.projection.is_empty()
        && borrows.contains(&dest.local)
}

fn flag_leak_at_scope_end(
    body: &Body,
    place: &Place,
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    if !tracked.contains(&place.local) {
        return;
    }
    let delta = delta_of(state, place.local);
    if !delta.is_settled() && delta != Delta::Suppressed {
        violations.push(VerificationViolation {
            local: place.local,
            local_name: local_display_name(body, place.local),
            message: format!(
                "leaks {} reference(s): still owned where it goes out of scope",
                delta
            ),
        });
    }
    state.insert(place.local, Delta::Ended);
}

fn adjust(state: &mut PathState, tracked: &[Local], local: Local, by: i32) {
    if !tracked.contains(&local) {
        return;
    }
    let shifted = delta_of(state, local).shift(by);
    state.insert(local, shifted);
}

fn release(
    body: &Body,
    place: &Place,
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    if !tracked.contains(&place.local) || !place.projection.is_empty() {
        return;
    }
    match delta_of(state, place.local) {
        Delta::Owned(owned) if owned > 0 => {
            state.insert(place.local, Delta::Owned(owned - 1));
        }
        // Releasing a local that was never written reads null and does nothing,
        // which is how rebinding a declared-but-unassigned variable releases an
        // old value that is not there yet.
        Delta::Uninit | Delta::Unbounded | Delta::Suppressed => {}
        Delta::Stale => {
            violations.push(VerificationViolation {
                local: place.local,
                local_name: local_display_name(body, place.local),
                message: "released where its storage started again without a value: the slot \
                          still holds what an earlier pass released (double-release)"
                    .to_string(),
            });
            state.insert(place.local, Delta::Suppressed);
        }
        Delta::Bottom | Delta::Ended | Delta::Owned(_) => {
            violations.push(VerificationViolation {
                local: place.local,
                local_name: local_display_name(body, place.local),
                message: "released more references than it owns (double-release)".to_string(),
            });
            state.insert(place.local, Delta::Suppressed);
        }
    }
}

/// A `Dealloc` frees unconditionally, without the load, immortal check,
/// decrement and branch a `DecRef` emits. That is only correct when the place
/// holds exactly one reference: freeing while another holder remains corrupts a
/// live object rather than reporting a double release. Anything other than a
/// single owned reference is therefore a violation here, where the same state
/// would be merely a decrement under `DecRef`.
fn release_dealloc(
    body: &Body,
    place: &Place,
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    if !tracked.contains(&place.local) || !place.projection.is_empty() {
        return;
    }
    match delta_of(state, place.local) {
        Delta::Owned(1) => {
            state.insert(place.local, Delta::Owned(0));
        }
        Delta::Owned(owned) => {
            violations.push(VerificationViolation {
                local: place.local,
                local_name: local_display_name(body, place.local),
                message: format!(
                    "dealloc on non-uniquely-owned value (delta = {}; expected 1)",
                    owned
                ),
            });
            state.insert(place.local, Delta::Suppressed);
        }
        Delta::Uninit
        | Delta::Stale
        | Delta::Unbounded
        | Delta::Suppressed
        | Delta::Bottom
        | Delta::Ended => {
            violations.push(VerificationViolation {
                local: place.local,
                local_name: local_display_name(body, place.local),
                message: "dealloc without unique ownership".to_string(),
            });
            state.insert(place.local, Delta::Suppressed);
        }
    }
}

fn apply_terminator(
    body: &Body,
    kind: &TerminatorKind,
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    let (func, args, modes, destination) = match kind {
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            destination,
            ..
        } => (
            Some(func),
            args.as_slice(),
            arg_modes.as_slice(),
            destination,
        ),
        // A virtual call's callee is resolved through a vtable at run time,
        // and takes over exactly the positions its slot's convention marks
        // `Owned`.
        TerminatorKind::VirtualCall {
            args,
            arg_modes,
            destination,
            ..
        } => (None, args.as_slice(), arg_modes.as_slice(), destination),
        TerminatorKind::GpuLaunch {
            launch_args,
            destination,
            ..
        } => (None, launch_args.args(), &[][..], destination),
        TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => return,
    };

    if func.and_then(Operand::called_runtime_effect).is_some() {
        release_taken_args(body, func, args, tracked, state, violations);
    } else {
        for local in owned_bare_args(body, args, modes) {
            release(body, &Place::new(local), tracked, state, violations);
        }
    }

    // A runtime getter lending an entry, and a body lending a borrow of its
    // receiver, hand back no reference of the destination's own.
    let borrows = crate::mir::lent_entry(kind).is_some();
    if destination.projection.is_empty() && !borrows {
        adjust(state, tracked, destination.local, 1);
    }
}

/// Hand over the references a call to a runtime entry point takes ownership
/// of.
///
/// Which arguments a runtime entry point takes over is its declaration's; the
/// argument's spelling does not decide it. Every taken position is released
/// here whatever mode it carries ([`verify_owned_argument_modes`] holds the
/// mode to the record), and a call to a function of the program releases its
/// `Owned` arguments instead ([`owned_bare_args`]), so each hand-over is
/// released once. A `move` of a payload holding every reference
/// its optional does, a matched payload a store takes, hands over the
/// optional's references ([`bare_local_moved`]).
fn release_taken_args(
    body: &Body,
    func: Option<&Operand>,
    args: &[Operand],
    tracked: &[Local],
    state: &mut PathState,
    violations: &mut Vec<VerificationViolation>,
) {
    let Some(effect) = func.and_then(Operand::called_runtime_effect) else {
        return;
    };
    for position in effect.handed_over_positions() {
        let Some(local) = (args.get(position))
            .and_then(|arg| arg.bare_local().or_else(|| bare_local_moved(body, arg)))
        else {
            continue;
        };
        release(body, &Place::new(local), tracked, state, violations);
    }
}

/// The bare locals a call passes [`ArgMode::Owned`]: the callee takes over the
/// reference each holds, so the caller no longer owns it. A `move` of a
/// payload holding every reference its optional does hands over the
/// optional's references ([`bare_local_moved`]).
fn owned_bare_args<'a>(
    body: &'a Body,
    args: &'a [Operand],
    modes: &'a [ArgMode],
) -> impl Iterator<Item = Local> + 'a {
    args.iter()
        .enumerate()
        .filter(|(position, _)| arg_mode(modes, *position) == ArgMode::Owned)
        .filter_map(|(_, arg)| arg.bare_local().or_else(|| bare_local_moved(body, arg)))
}

/// Whether an rvalue reads `place` without taking over a reference to it, so that
/// a preceding retain is what pays for the destination.
fn reads_place_without_owning(rvalue: &Rvalue, place: &Place) -> bool {
    match rvalue {
        Rvalue::Use(Operand::Copy(source)) => source == place,
        Rvalue::Use(_)
        | Rvalue::Cast(_, _)
        | Rvalue::Ref(_)
        | Rvalue::Aggregate(_, _)
        | Rvalue::BinaryOp(_, _, _)
        | Rvalue::UnaryOp(_, _)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(_, _)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => false,
    }
}

/// Whether an rvalue hands its destination a reference the function must release.
fn rvalue_is_owning(rvalue: &Rvalue) -> bool {
    match rvalue {
        // A managed constant is materialized fresh and a move carries the source's
        // reference across.
        Rvalue::Use(Operand::Constant(_))
        | Rvalue::Use(Operand::Function(_))
        | Rvalue::Use(Operand::Move(_)) => true,
        // A cast re-spells a type without touching the value, so it carries across
        // whatever the read it wraps produced.
        Rvalue::Cast(_, _) => true,
        // An aggregate allocates, so its destination owns the reference it yields.
        // A constant table is immortal: its destination holds a reference it
        // releases as any owned one, and the release changes nothing.
        Rvalue::Aggregate(_, _) | Rvalue::ConstantTable(_) => true,
        // Reading a field or element out produces a value of its own, which the
        // destination owns and releases. Copying a whole local is a borrow instead,
        // and stays one until a retain funds it — that is the alias case, where two
        // names share one value and the retain is what pays for the second name.
        Rvalue::Use(Operand::Copy(source)) => !source.projection.is_empty(),
        Rvalue::Ref(_)
        | Rvalue::BinaryOp(_, _, _)
        | Rvalue::UnaryOp(_, _)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(_, _)
        | Rvalue::AtomicOp { .. } => false,
    }
}

/// The local whose references a `move` of `operand` hands on: a whole local,
/// or an optional whose payload, holding all of them, it moves.
fn bare_local_moved(body: &Body, operand: &Operand) -> Option<Local> {
    match operand {
        Operand::Move(place)
            if place.projection.is_empty()
                || crate::mir::option_layout::is_whole_payload(place, body) =>
        {
            Some(place.local)
        }
        Operand::Move(_) | Operand::Copy(_) | Operand::Constant(_) | Operand::Function(_) => None,
    }
}

/// Locals whose reference an assignment takes over.
///
/// A rebinding move, and a cast, which re-spells the type of the value it reads in
/// place rather than copying it — so the reference goes with it, and a local that
/// keeps holding the value past the cast needs a retain to pay for that.
///
/// Storing into an aggregate or a container slot is deliberately not here. What
/// pays for the stored reference is the operand's own retain, which is credited to
/// the container rather than to a local, so a store made without one is copying a
/// value that was already owned. Consuming there would report the still-rightful
/// owner's later release as one release too many.
fn consumed_bare_locals(body: &Body, rvalue: &Rvalue) -> Vec<Local> {
    match rvalue {
        Rvalue::Cast(operand, _) => operand.bare_local().into_iter().collect(),
        Rvalue::Use(_)
        | Rvalue::Ref(_)
        | Rvalue::Aggregate(_, _)
        | Rvalue::BinaryOp(_, _, _)
        | Rvalue::UnaryOp(_, _)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::MathIntrinsic(_, _)
        | Rvalue::AtomicOp { .. }
        | Rvalue::ConstantTable(_) => moved_bare_locals(body, rvalue),
    }
}

/// Locals whose reference an rvalue hands to its destination by a `move`.
///
/// A plain use re-binds the moved reference to the destination, whose producer
/// deleted or re-bound the source's release. Every other rvalue builds a value
/// of its own from its operands, so a local it names is not counted as handed
/// to the destination here; what an aggregate stores is counted by the rule
/// for stores above.
fn moved_bare_locals(body: &Body, rvalue: &Rvalue) -> Vec<Local> {
    match rvalue {
        Rvalue::Use(operand) => bare_local_moved(body, operand).into_iter().collect(),
        Rvalue::Cast(_, _)
        | Rvalue::UnaryOp(_, _)
        | Rvalue::BinaryOp(_, _, _)
        | Rvalue::Aggregate(_, _)
        | Rvalue::MathIntrinsic(_, _)
        | Rvalue::AtomicOp { .. }
        | Rvalue::Ref(_)
        | Rvalue::Len(_)
        | Rvalue::SameClass(..)
        | Rvalue::GpuIntrinsic(_)
        | Rvalue::ConstantTable(_) => Vec::new(),
    }
}

/// Returns a human-readable display name for a local: the variable name if
/// available, or `_N` for anonymous temporaries.
fn local_display_name(body: &Body, local: Local) -> String {
    body.local_decls[local.0]
        .name
        .as_ref()
        .map(|n| n.as_ref().to_string())
        .unwrap_or_else(|| format!("_{}", local.0))
}

/// Report every call that hands a reference-counted element to a shared generic
/// body.
///
/// A collection method written in ordinary Miri code — a trait default, or a
/// method the collection declares that takes a function value — is lowered once
/// per receiver class with the element type left as a type parameter. Such a
/// body reads an element as a borrow and stores it without taking a reference,
/// and never releases what its function argument hands back, while the call
/// site — which knows the concrete element — releases every element of the
/// collection it gets back. The source collection is then left holding pointers
/// to freed objects, and every value the function produced leaks. Giving the
/// body the concrete element makes both sides agree, and the per-instantiation
/// symbol is what says it has one.
///
/// `shared_collection_methods` names the symbols the rule is about: the shared
/// body of every method compiled under a built-in collection's name. A call to any other
/// symbol — a per-instantiation body, a runtime function, a user function — is
/// outside it. The caller spells that set from the collections' declarations,
/// so a call is recognised by what it names, never by how its name reads.
///
/// The rule reads the *receiver*: a method that builds tuples of its own
/// (`zip`, `enumerate`) returns a reference-counted element from a sequence of
/// plain integers, and the shared body owns those tuples correctly because it
/// can see they are tuples. A `Map` is covered when either its key or its value
/// is reference-counted.
///
/// `intrinsic_backed` names the symbols exempt from the rule: those methods
/// only hand elements between the caller and the runtime, which settles their
/// ownership (`miri_rt_list_clone` retains every element it copies, and `push`
/// gives its element to a store that keeps the caller's reference), and none
/// of that is visible as an RC operation in MIR.
pub fn verify_collection_element_ownership(
    body: &Body,
    shared_collection_methods: &HashSet<Symbol>,
    intrinsic_backed: &HashSet<Symbol>,
) -> Vec<VerificationViolation> {
    let mut violations = Vec::new();
    for block in &body.basic_blocks {
        let Some(terminator) = &block.terminator else {
            continue;
        };
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            continue;
        };
        let Some(symbol) = func.called_symbol() else {
            continue;
        };
        if !shared_collection_methods.contains(symbol) || intrinsic_backed.contains(symbol) {
            continue;
        }
        let Some(receiver) = args.first().and_then(Operand::bare_local) else {
            continue;
        };
        let decl = &body.local_decls[receiver.0];
        if !holds_reference_counted_elements(body, &decl.ty.kind) {
            continue;
        }
        violations.push(VerificationViolation {
            local: receiver,
            local_name: local_display_name(body, receiver),
            message: format!(
                "`{}` reads the elements of a {}, which are reference-counted, but it is the \
                 shared generic body: it stores each element without taking a reference, while \
                 this call site releases every one of them",
                symbol, decl.ty.kind
            ),
        });
    }
    violations
}

/// Report every call that hands a collection an element whose type is not the
/// width of the slot it goes into.
///
/// The element travels as its own bytes and their count, and the container
/// lays those bytes out at its slot's width. An operand of another numeric type
/// therefore arrives as a different bit pattern — a narrower integer is not
/// sign-extended, a float is not converted — so a lookup spelled at one width
/// can never match a store spelled at another, and the container answers wrong
/// with nothing to report it. Lowering converts
/// every element to the type the container declares for the slot, so a call
/// arriving here at some other width is a path that missed that conversion.
///
/// A slot the enclosing instantiation has not pinned to a concrete type is
/// skipped rather than reported: a bare type parameter has no width to compare
/// against, and the instantiation that gives it one is checked in its own body.
/// So is a projected operand, whose type the local alone does not say.
pub fn verify_collection_element_width(body: &Body) -> Vec<VerificationViolation> {
    let mut violations = Vec::new();
    for block in &body.basic_blocks {
        let Some(terminator) = &block.terminator else {
            continue;
        };
        let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
            continue;
        };
        let Some(effect) = func.called_runtime_effect() else {
            continue;
        };
        let Some(receiver) = args.first().and_then(Operand::bare_local) else {
            continue;
        };
        let receiver_ty = &body.local_decls[receiver.0].ty;
        for (position, role) in effect.element_roles() {
            let Some(operand) = args.get(position) else {
                continue;
            };
            let slot = match role {
                ElementRole::Parameter => declared_parameter_slot(func, position, body),
                ElementRole::Element | ElementRole::Key | ElementRole::Value => position
                    .checked_sub(1)
                    .and_then(|slot| concrete_collection_slot(receiver_ty, slot, body))
                    .map(|slot_ty| (slot_ty, receiver_ty.clone())),
            };
            let Some((slot_ty, holder_ty)) = slot else {
                continue;
            };
            violations.extend(element_width_violation(
                body,
                ElementArgument {
                    symbol: func.called_runtime_name().unwrap_or_default(),
                    operand,
                    receiver,
                    holder_ty: &holder_ty,
                    slot_ty: &slot_ty,
                    position,
                },
            ));
        }
    }
    violations
}

/// The type a generic runtime entry point's declaration takes the argument
/// at `position` at, read from the signature the call's function operand
/// records for its instantiation, beside that signature; `None` where the
/// operand records none or this body gives the type no width.
fn declared_parameter_slot(
    func: &Operand,
    position: usize,
    body: &Body,
) -> Option<(crate::ast::types::Type, crate::ast::types::Type)> {
    use crate::ast::types::TypeKind;
    let Operand::Function(function) = func else {
        return None;
    };
    let TypeKind::Function(signature) = &function.ty.kind else {
        return None;
    };
    let declared = crate::type_checker::resolve_type_name(&signature.params.get(position)?.typ)?;
    Some((pinned_type(&declared, body)?, function.ty.clone()))
}

/// One element a call hands an entry point, and the slot it fills.
///
/// `position` is the element's own argument position in the call. A
/// collection's element fills the type argument of the receiver one place
/// before it: a map's key and its value are told apart by nothing else. A
/// value of the entry point's own type parameter fills the parameter its
/// declaration takes there. `holder_ty` is what declares the slot: the
/// receiver collection, or the entry point's instantiated signature.
struct ElementArgument<'a> {
    symbol: &'a str,
    operand: &'a Operand,
    receiver: Local,
    holder_ty: &'a crate::ast::types::Type,
    slot_ty: &'a crate::ast::types::Type,
    position: usize,
}

/// The violation `argument` raises, or `None` when it fills its slot exactly or
/// when either side has no width this body can read.
fn element_width_violation(
    body: &Body,
    argument: ElementArgument<'_>,
) -> Option<VerificationViolation> {
    let slot_ty = argument.slot_ty;
    let operand_ty = concrete_operand_type(argument.operand, body)?;
    let slot_bytes = compute_elem_size_from_type(&slot_ty.kind, body.layout_scope());
    let operand_bytes = compute_elem_size_from_type(&operand_ty.kind, body.layout_scope());
    if slot_bytes == operand_bytes {
        return None;
    }
    Some(VerificationViolation {
        local: argument.receiver,
        local_name: local_display_name(body, argument.receiver),
        message: format!(
            "`{}` is handed, in argument {}, a {} of {} bytes where `{}` declares that slot as {} \
             of {} bytes, so the bytes the two spell do not describe one element",
            argument.symbol,
            argument.position,
            operand_ty.kind,
            operand_bytes,
            argument.holder_ty.kind,
            slot_ty.kind,
            slot_bytes
        ),
    })
}

/// The type a collection's `slot`-th type argument names, when this body pins it
/// to a concrete one.
fn concrete_collection_slot(
    collection_ty: &crate::ast::types::Type,
    slot: usize,
    body: &Body,
) -> Option<crate::ast::types::Type> {
    use crate::ast::types::TypeKind;
    let TypeKind::Custom(name, Some(args)) = &collection_ty.kind else {
        return None;
    };
    BuiltinCollectionKind::from_name(name)?;
    let TypeArgKind::Type(ty, _) = &args.get(slot)?.node else {
        return None;
    };
    pinned_type(ty, body)
}

/// The type an operand reads, when the operand names a whole local or a
/// constant and this body pins that type to a concrete one.
fn concrete_operand_type(operand: &Operand, body: &Body) -> Option<crate::ast::types::Type> {
    match operand {
        Operand::Constant(constant) => pinned_type(&constant.ty, body),
        Operand::Function(function) => pinned_type(&function.ty, body),
        Operand::Copy(_) | Operand::Move(_) => {
            let local = operand.bare_local()?;
            pinned_type(&body.local_decls[local.0].ty, body)
        }
    }
}

/// `ty` itself, or `None` when this body gives it no width to read.
///
/// One of the body's own type parameters has none until the body is
/// instantiated. Neither has a canonical collection spelling: those are
/// normalized to `Custom` before lowering, so one surviving here is a shape the
/// width table has no entry for, and this pass reports a violation rather than
/// failing on one.
fn pinned_type(ty: &crate::ast::types::Type, body: &Body) -> Option<crate::ast::types::Type> {
    use crate::ast::types::TypeKind;
    match &ty.kind {
        TypeKind::Custom(name, None) if body.generics.type_params.contains(name.as_str()) => None,
        TypeKind::Generic(_, _) => None,
        TypeKind::List(_) | TypeKind::Array(_, _) | TypeKind::Map(_, _) | TypeKind::Set(_) => None,
        _ => Some(ty.clone()),
    }
}

/// Whether `kind` is a built-in collection whose elements — or, for a `Map`,
/// whose keys or values — are counted slots (the classifier's
/// [`crate::mir::type_facts::slot_release`]) the drop site releases one by one, the release that a
/// borrowed element cannot survive, and that a per-instantiation body could be
/// named for.
///
/// A receiver the symbol mangler cannot spell has no such body to be given, so
/// the shared generic one is the only body there is and reporting it would name
/// a defect nothing in the compiler can act on. That covers a nested collection
/// or `Option` element, and a receiver written as a canonical variant rather than
/// a class reference. An `Array`'s size argument is a value, not a type, so it is
/// never mistaken for an element.
fn holds_reference_counted_elements(body: &Body, kind: &crate::ast::types::TypeKind) -> bool {
    let crate::ast::types::TypeKind::Custom(name, Some(args)) = kind else {
        return false;
    };
    BuiltinCollectionKind::from_name(name).is_some()
        && args.iter().any(|arg| {
            let TypeArgKind::Type(ty, _) = &arg.node else {
                return false;
            };
            match crate::mir::type_facts::slot_release(&ty.kind, body.layout_scope()) {
                crate::mir::type_facts::SlotRelease::Word
                | crate::mir::type_facts::SlotRelease::Members => true,
                crate::mir::type_facts::SlotRelease::Nothing => false,
            }
        })
        && crate::mir::lowering::can_be_monomorphized_at(kind)
}

/// Report every read of a `gpu`-resident binding's host value that no readback
/// fences.
///
/// Bringing a device buffer to the host is the language's only boundary
/// crossing, and it is a *copy of the host array* — the gpu binding's host-side
/// bytes hold whatever they were initialized with until a readback writes the
/// device's results over them. So a read emitted without one does not fail: it
/// hands back the initial values, exits 0, and reports nothing, which reads as
/// a result rather than as a transfer that did not happen.
///
/// Which operands are such reads is [`residency::statement_host_reads`] and
/// [`residency::terminator_host_reads`]: every operand that reads the binding
/// whole into a host value, a branch on its value, the source of an upload
/// into another binding, and an element a call stores in a container.
///
/// A read is fenced when, on every path that reaches it, something that leaves
/// the binding's own host array agreeing with its handle's device buffer — a
/// readback into it, an upload, a fresh activation — follows the handle's last
/// launch, or the path took the clear branch of the flag the readback pass keeps
/// for the handle; see [`fences_on_entry`]. Fences are kept per binding, not
/// per handle: two bindings carrying one handle hold host arrays of their own,
/// so a readback into one fences nothing for the other, and an upload through
/// one leaves the other lagging a device buffer that no longer holds its value.
/// A handle the body declares starts fenced: until a launch touches it there is
/// no device buffer to lag behind. A parameter's handle starts unfenced, since
/// the caller may have launched on it.
pub fn verify_cross_residency_readback(body: &Body) -> Vec<VerificationViolation> {
    let destinations = residency::readback_destinations(body);
    let carriers = HandleCarriers::of(body);
    let mut violations = Vec::new();
    for (bb, mut fences) in fences_on_entry(body, &carriers) {
        let block = &body.basic_blocks[bb];
        for statement in &block.statements {
            if let Some(read) = HostRead::of_statement(statement) {
                violations.extend(
                    residency::statement_host_reads(body, statement, &destinations)
                        .into_iter()
                        .filter(|&local| fences.is_unfenced(body, local))
                        .map(|local| unfenced_read_violation(body, local, &read)),
                );
            }
            fences.apply_statement(body, statement);
        }
        if let Some(terminator) = &block.terminator {
            let read = HostRead::of_terminator(&terminator.kind);
            violations.extend(
                residency::terminator_host_reads(body, &terminator.kind)
                    .into_iter()
                    .filter(|&local| fences.is_unfenced(body, local))
                    .map(|local| unfenced_read_violation(body, local, &read)),
            );
        }
    }
    violations
}

/// How a read hands a gpu binding's host value on, for the report.
enum HostRead {
    Copy(Local),
    Capture(Local),
    Operand(Local),
    Branch,
    Upload,
    Stored,
}

impl HostRead {
    /// How `statement` reads, when it is a store — the only statement that
    /// reads a value.
    fn of_statement(statement: &Statement) -> Option<HostRead> {
        let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
            &statement.kind
        else {
            return None;
        };
        Some(match rvalue {
            Rvalue::Use(_) => HostRead::Copy(dest.local),
            Rvalue::Aggregate(crate::mir::AggregateKind::Closure(_, _), _) => {
                HostRead::Capture(dest.local)
            }
            Rvalue::Aggregate(_, _)
            | Rvalue::Ref(_)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Cast(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => HostRead::Operand(dest.local),
        })
    }

    /// How a terminator reads: a call reads the source of an upload or an
    /// element it stores in a container, anything else the value it branches
    /// on.
    fn of_terminator(kind: &TerminatorKind) -> HostRead {
        match kind {
            TerminatorKind::Call { func, .. }
                if func.called_runtime_name() == Some(residency::UPLOAD_FN) =>
            {
                HostRead::Upload
            }
            TerminatorKind::Call { .. } => HostRead::Stored,
            TerminatorKind::SwitchInt { .. }
            | TerminatorKind::VirtualCall { .. }
            | TerminatorKind::GpuLaunch { .. }
            | TerminatorKind::Goto { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => HostRead::Branch,
        }
    }

    fn describe(&self, body: &Body) -> String {
        match self {
            HostRead::Copy(dest) => format!(
                "is copied into host-resident `{}`",
                local_display_name(body, *dest)
            ),
            HostRead::Capture(closure) => format!(
                "is captured into closure `{}`",
                local_display_name(body, *closure)
            ),
            HostRead::Operand(dest) => format!(
                "is read into host value `{}`",
                local_display_name(body, *dest)
            ),
            HostRead::Branch => "is branched on".to_string(),
            HostRead::Upload => "is uploaded into another binding's device buffer".to_string(),
            HostRead::Stored => "is stored as an element of a host container".to_string(),
        }
    }
}

fn unfenced_read_violation(body: &Body, source: Local, read: &HostRead) -> VerificationViolation {
    VerificationViolation {
        local: source,
        local_name: local_display_name(body, source),
        message: format!(
            "`{}` is gpu-resident and {} with no readback fencing its device buffer \
             since its last launch, so the host receives the host array's stale \
             contents instead of the device's results",
            local_display_name(body, source),
            read.describe(body),
        ),
    }
}

/// What the verifier knows about the device handles at one program point.
#[derive(Debug, Clone, Default, PartialEq)]
struct Fences {
    /// Mirrors — a binding's host array and its handle's device buffer — whose
    /// host array may lag the device buffer.
    unfenced: HashSet<Mirror>,
    /// Handles for which a clear flag may not prove a fence: the flag may be
    /// clear while a host array mirroring the handle lags. A flag set to true,
    /// or cleared while every mirror of the handle is fenced, guards it; a
    /// launch leaves it unguarded until the flag is set again.
    unguarded: BTreeSet<u64>,
}

impl Fences {
    fn on_body_entry(body: &Body, carriers: &HandleCarriers) -> Fences {
        let unfenced: HashSet<Mirror> = carriers.lagging_at_body_entry(body).into_iter().collect();
        let unguarded = unfenced.iter().map(|&(handle, _)| handle).collect();
        Fences {
            unfenced,
            unguarded,
        }
    }

    fn is_unfenced(&self, body: &Body, local: Local) -> bool {
        residency::gpu_handle(body, local)
            .is_some_and(|handle| self.unfenced.contains(&(handle.0, local)))
    }

    /// Whether some host array mirroring `handle` may lag it.
    fn has_unfenced_mirror(&self, handle: u64) -> bool {
        self.unfenced
            .iter()
            .any(|&(unfenced, _)| unfenced == handle)
    }

    /// A store into a handle's flag decides whether the flag guards it, and a
    /// whole copy between two bindings carrying one handle hands the target the
    /// source's fence.
    fn apply_statement(&mut self, body: &Body, statement: &Statement) {
        if let Some((target, source)) = residency::statement_adoption(body, statement) {
            self.adopt(body, target, source);
        }
        if let Some(local) = residency::host_overwrite(body, statement) {
            self.overwrite(body, local);
        }
        let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
            &statement.kind
        else {
            return;
        };
        let Some(handle) = stale_flag_of(body, dest.local) else {
            return;
        };
        let sets_the_flag = matches!(rvalue, Rvalue::Use(Operand::Constant(c))
            if c.literal == Literal::Boolean(true));
        if sets_the_flag || !self.has_unfenced_mirror(handle.0) {
            self.unguarded.remove(&handle.0);
        } else {
            self.unguarded.insert(handle.0);
        }
    }

    /// `local` now holds a value the host gave it, which no device result is
    /// newer than.
    fn overwrite(&mut self, body: &Body, local: Local) {
        if let Some(handle) = residency::gpu_handle(body, local) {
            self.unfenced.remove(&(handle.0, local));
        }
    }

    /// `target` now holds `source`'s host array, fenced exactly as far.
    fn adopt(&mut self, body: &Body, target: Local, source: Local) {
        let Some(handle) = residency::gpu_handle(body, target) else {
            return;
        };
        if self.unfenced.contains(&(handle.0, source)) {
            self.unfenced.insert((handle.0, target));
        } else {
            self.unfenced.remove(&(handle.0, target));
        }
    }

    fn apply_terminator(&mut self, carriers: &HandleCarriers, kind: &TerminatorKind) {
        let changes = carriers.changes(&residency::device_effect(kind));
        for mirror in changes.current {
            self.unfenced.remove(&mirror);
            if !self.has_unfenced_mirror(mirror.0) {
                self.unguarded.remove(&mirror.0);
            }
        }
        for mirror in changes.lagging {
            self.unfenced.insert(mirror);
            self.unguarded.insert(mirror.0);
        }
    }

    /// The fences along the edge to `target`: the clear branch of a guarding
    /// flag fences every mirror of its handle.
    fn along_edge(&self, body: &Body, kind: &TerminatorKind, target: usize) -> Fences {
        let mut fences = self.clone();
        if let Some(handle) = cleared_flag_on_edge(body, kind, target) {
            if !fences.unguarded.contains(&handle) {
                fences.unfenced.retain(|&(unfenced, _)| unfenced != handle);
            }
        }
        fences
    }

    /// Keep only what both `self` and `other` prove, reporting whether `self`
    /// changed.
    fn join(&mut self, other: &Fences) -> bool {
        let before = (self.unfenced.len(), self.unguarded.len());
        self.unfenced.extend(other.unfenced.iter().copied());
        self.unguarded.extend(other.unguarded.iter().copied());
        before != (self.unfenced.len(), self.unguarded.len())
    }
}

/// The handle whose flag `kind` switches on, when only the flag's clear value
/// leads to `target`.
fn cleared_flag_on_edge(body: &Body, kind: &TerminatorKind, target: usize) -> Option<u64> {
    let handle = stale_flag_of(body, flag_clear_on_edge(kind, target)?)?;
    Some(handle.0)
}

/// The local `kind` switches on, when it is a whole local and only its clear
/// value leads to `target`.
fn flag_clear_on_edge(kind: &TerminatorKind, target: usize) -> Option<Local> {
    let TerminatorKind::SwitchInt {
        discr,
        targets,
        otherwise,
    } = kind
    else {
        return None;
    };
    let flag = discr.bare_local()?;
    let only_when_clear = otherwise.0 != target
        && targets
            .iter()
            .all(|(value, block)| block.0 != target || *value == Discriminant::bool_false());
    let reached_when_clear = targets
        .iter()
        .any(|(value, block)| block.0 == target && *value == Discriminant::bool_false());
    (only_when_clear && reached_when_clear).then_some(flag)
}

/// The device handle `local` is the stale flag of, if the readback pass made
/// it one.
fn stale_flag_of(body: &Body, local: Local) -> Option<DeviceHandleId> {
    body.local_decls.get(local.0)?.stale_flag_of()
}

/// The fences on entry to every reachable block.
///
/// A may-analysis on what is unfenced: a join keeps every mirror any incoming
/// edge leaves unfenced and every handle it leaves unguarded, and the sets only
/// ever grow, so the worklist reaches a fixpoint. Statements change a block's
/// state only through its flags and through whole copies between bindings
/// carrying one handle, and its terminator through the mirrors it brings current
/// or leaves lagging.
fn fences_on_entry(body: &Body, carriers: &HandleCarriers) -> BTreeMap<usize, Fences> {
    let mut entries = BTreeMap::new();
    if body.basic_blocks.is_empty() {
        return entries;
    }
    entries.insert(0, Fences::on_body_entry(body, carriers));
    let mut worklist = VecDeque::from([0]);
    while let Some(bb) = worklist.pop_front() {
        let block = &body.basic_blocks[bb];
        let mut exit = entries[&bb].clone();
        for statement in &block.statements {
            exit.apply_statement(body, statement);
        }
        let Some(terminator) = &block.terminator else {
            continue;
        };
        exit.apply_terminator(carriers, &terminator.kind);
        for successor in followed_successors(body, bb) {
            let along = exit.along_edge(body, &terminator.kind, successor);
            let changed = match entries.get_mut(&successor) {
                Some(state) => state.join(&along),
                None => {
                    entries.insert(successor, along);
                    true
                }
            };
            if changed && !worklist.contains(&successor) {
                worklist.push_back(successor);
            }
        }
    }
    entries
}
