// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which calls may release a value their caller lends them.
//!
//! A call lends its arguments: the callee reads the caller's reference and
//! takes none of its own. That is safe while whatever holds the caller's
//! reference outlives the call. An argument read out of a class field, or
//! through a dereference, is held by a place the callee can reach another way
//! — through the instance passed beside it, a receiver, a capture — and a
//! callee that replaces or empties that place releases the argument while it
//! still reads it.
//!
//! An operation is **loud** when it may release a heap value some other name
//! holds, and **quiet** otherwise:
//!
//! - a store whose destination crosses a class field or a dereference
//!   ([`crosses_heap_field`]), or is rooted at a parameter — the receiver,
//!   one the body takes over, one it is lent, an `out` one — or a capture,
//!   is loud, so a quiet callee leaves every argument it is lent as it was;
//!   inside a borrow's range ([`BodyNoise`]) a store of a value holding no
//!   reference into a slot of its own (`self.seen = x.val`) is not, since it
//!   releases nothing;
//! - a call into the runtime is loud when it may call a closure, or its record
//!   says it writes in place an argument that is not a whole counted local the
//!   body owns, or one whose release may run a drop hook;
//! - a virtual call, a call through a closure value, a kernel launch and a
//!   call to a symbol with no body of the program is loud;
//! - a release that may run a drop hook is loud: before reference counting,
//!   the end of a local's storage or a rebinding of a type whose release may
//!   run one; after it, the explicit release of such a type. A local holding
//!   only a copy of a parameter the body is lent
//!   ([`super::lent_copies`]) releases a reference beside its caller's and
//!   runs none;
//! - a copy-on-write call, a count question, a retain, and a release no hook
//!   can observe are quiet: each leaves every value some other name holds
//!   alive.
//!
//! An argument a loud call must not be lent unretained ([`HeapLends`]) is a
//! counted value reached through a class field or a dereference, or an entry
//! a runtime getter borrowed from a collection reached that way or held by a
//! shared binding. A receiver the callee writes in place — stores through it,
//! or hands it to a runtime writer or uniqueness check — as a value its caller
//! copies on write is exempt: the caller made it unique for the call.
//!
//! A call to a function of the program is loud when its callee may be: a body
//! is loud when any operation it runs is, which the least fixpoint over the
//! whole program decides, starting from every body quiet so a recursive cycle
//! of quiet bodies stays quiet. Bodies are told apart by their link name, so
//! the program before reference counting, keyed by symbol, and after it,
//! keyed by the name each body is emitted under, are read alike.
//!
//! Which of its receiver's fields a loud method may overwrite, and that it
//! overwrites nothing else, is a second answer ([`CallFlags::overwrites`],
//! worked out in `receiver_overwrites`): an argument held beside those
//! fields is lent with no reference of its own.

mod receiver_overwrites;

use self::receiver_overwrites::ReceiverOverwrites;
use crate::ast::types::{Type, TypeKind};
use crate::mir::analysis::element_matching::{
    element_matching, matched_element, Matching, Question,
};
use crate::mir::analysis::lent_copies::lent_copies;
use crate::mir::facts::{OwnershipFacts, ProgramFacts};
use crate::mir::place_type::PlaceTypes;
use crate::mir::symbol::Symbol;
use crate::mir::terminator::{arg_mode, FieldSet};
use crate::mir::type_facts::unsharing::is_copied_on_write;
use crate::mir::type_facts::{DropHookReach, TypeDefinition};
use crate::mir::{
    AggregateKind, ArgMode, BasicBlock, Body, Local, Operand, Place, PlaceElem, Rvalue,
    StatementKind,
};
use crate::mir::{CallFlags, Terminator, TerminatorKind};
use crate::runtime_effects::RuntimeEffect;
use std::collections::{HashMap, HashSet};

/// Whether a program is read before reference counting inserts its retains
/// and releases, or after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Releases are implicit: the end of a local's storage and a rebinding.
    Lowered,
    /// Every release is an explicit `DecRef`.
    Counted,
}

/// What running one terminator does to the heap other names hold.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Noise<'t> {
    /// Releases nothing another name holds.
    Quiet,
    /// May release something another name holds.
    Loud,
    /// Calls the function of the program `symbol` names, handed `args`: as
    /// loud as its body, and as the code matching any container it is handed
    /// runs when that body matches elements of a type it leaves open.
    Calls(&'t Symbol, &'t [Operand]),
    /// Runs the code matching or ordering a container's elements runs.
    Matches(Matching),
}

/// Which bodies of a program may release a value their callers lend them.
#[derive(Debug)]
pub struct HeapEffects {
    by_link_name: HashMap<String, Vec<usize>>,
    loud: Vec<bool>,
    /// Whether each body may match or order elements of a type it leaves
    /// open, so a call to it runs the code its caller's element type does.
    matches_open: Vec<bool>,
    /// Whether each body writes its receiver in place as a value its caller
    /// copies on write, and so made unique for the call.
    writes_unique_receiver: Vec<bool>,
}

/// The calls of one body, by the block each ends: those that may release
/// nothing their caller lends them, and those handing their callee a
/// receiver it writes in place.
#[derive(Debug, Default)]
pub struct CallFacts {
    pub quiet: HashSet<BasicBlock>,
    pub unique_receivers: HashSet<BasicBlock>,
}

impl HeapEffects {
    /// The effects of every body of `program`, read in `phase`; `link_name`
    /// names a body the way a call to it names its callee.
    pub fn of<N>(
        program: &[(N, Body)],
        facts: &ProgramFacts,
        link_name: impl Fn(&N) -> String,
        phase: Phase,
        hooks: &DropHookReach,
    ) -> Self {
        let mut by_link_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, (name, _)) in program.iter().enumerate() {
            by_link_name.entry(link_name(name)).or_default().push(index);
        }
        let summaries: Vec<BodySummary> = (program.iter().zip(facts.iter()))
            .map(|((_, body), facts)| {
                summarize(body, facts.ownership(), phase, hooks, &by_link_name)
            })
            .collect();
        let matches_open = open_matchers(&summaries);
        let loud = loud_bodies(&summaries, &matches_open, &by_link_name);
        HeapEffects {
            by_link_name,
            loud,
            matches_open,
            writes_unique_receiver: program
                .iter()
                .map(|(_, body)| writes_unique_receiver(body))
                .collect(),
        }
    }

    /// Whether a call to `symbol` reaches a body of the program and no body
    /// lowered under it may release what its caller lends it, whatever it is
    /// handed.
    pub fn is_quiet_callee(&self, symbol: &Symbol) -> bool {
        self.bodies_of(symbol)
            .is_some_and(|bodies| self.are_quiet(bodies) && !self.match_open(bodies))
    }

    /// The quiet calls of `body` and its calls handing a receiver over
    /// unique, read in `phase`.
    pub fn call_facts(
        &self,
        body: &Body,
        ownership: &OwnershipFacts,
        phase: Phase,
        hooks: &DropHookReach,
    ) -> CallFacts {
        let classifier = Classifier::of(body, ownership, phase, hooks);
        let mut facts = CallFacts::default();
        for (index, block) in body.basic_blocks.iter().enumerate() {
            let Some(terminator) = &block.terminator else {
                continue;
            };
            let TerminatorKind::Call { args, .. } = &terminator.kind else {
                continue;
            };
            let Some(bodies) = called_program_symbol(terminator).and_then(|s| self.bodies_of(s))
            else {
                continue;
            };
            let arguments_are_quiet = !self.match_open(bodies) || {
                let matching = classifier.argument_matching(args);
                !matching.runs_unknown_code
                    && !matching.names_open_parameter
                    && self.callbacks_are_quiet(&matching.callbacks)
            };
            if self.are_quiet(bodies) && arguments_are_quiet {
                facts.quiet.insert(BasicBlock(index));
            }
            if self.write_unique_receiver(bodies) {
                facts.unique_receivers.insert(BasicBlock(index));
            }
        }
        facts
    }

    fn are_quiet(&self, bodies: &[usize]) -> bool {
        bodies.iter().all(|&index| !self.loud[index])
    }

    fn match_open(&self, bodies: &[usize]) -> bool {
        bodies.iter().any(|&index| self.matches_open[index])
    }

    fn write_unique_receiver(&self, bodies: &[usize]) -> bool {
        bodies
            .iter()
            .any(|&index| self.writes_unique_receiver[index])
    }

    /// Whether every callback is a body of the program, and a quiet one.
    fn callbacks_are_quiet(&self, callbacks: &[Symbol]) -> bool {
        callbacks.iter().all(|symbol| {
            self.bodies_of(symbol)
                .is_some_and(|bodies| self.are_quiet(bodies))
        })
    }

    fn bodies_of(&self, symbol: &Symbol) -> Option<&[usize]> {
        self.by_link_name
            .get(&symbol.link_name())
            .map(Vec::as_slice)
    }
}

/// Which operations of one body may release a heap value another name holds:
/// the per-operation rule, with each call to a function of the program loud
/// unless its terminator is stamped quiet (`CallFlags::quiet`). A runtime
/// search whose matching runs code of the program is taken as loud.
pub struct BodyNoise<'b> {
    classifier: Classifier<'b>,
}

impl<'b> BodyNoise<'b> {
    pub fn of(
        body: &'b Body,
        ownership: &'b OwnershipFacts,
        phase: Phase,
        hooks: &'b DropHookReach<'b>,
    ) -> Self {
        BodyNoise {
            classifier: Classifier::of(body, ownership, phase, hooks),
        }
    }

    /// Whether the statement `kind` may release a value another name holds.
    /// A store of a value holding no reference into a slot of its own
    /// ([`Classifier::stores_no_reference`]) releases nothing and is no change
    /// here, though a body making one through a parameter is no quiet callee
    /// ([`HeapEffects`]): a quiet callee stores nothing rooted at a
    /// parameter, so a borrow lent to it at any position is only read.
    /// A store of a counted value through a class field is loud whatever it
    /// releases; a borrow that can tell the slot it overwrites from the ones
    /// it reads through keeps standing past it
    /// (`optimization::local_borrows`).
    pub fn is_loud_statement(&self, kind: &StatementKind) -> bool {
        self.classifier.is_loud_statement(kind) && !self.classifier.stores_no_reference(kind)
    }

    /// Whether the statement `kind`, run directly after `previous`, may
    /// release a value another name holds. The end of a local directly after
    /// a store of its whole value into a field or an element runs no hook:
    /// the store takes the value over or retains a reference of its own, so
    /// what the end drops is not the last reference.
    pub fn is_loud_statement_after(
        &self,
        previous: Option<&StatementKind>,
        kind: &StatementKind,
    ) -> bool {
        let ends_a_stored_local = matches!(
            (previous, kind),
            (
                Some(StatementKind::Assign(slot, stored) | StatementKind::Reassign(slot, stored)),
                StatementKind::StorageDead(ended, _),
            ) if stores_whole(slot, stored, ended)
        );
        !ends_a_stored_local && self.is_loud_statement(kind)
    }

    /// Whether releasing what `place` holds may run a drop hook.
    pub fn release_may_run_drop_hook(&self, place: &Place) -> bool {
        self.classifier.release_may_run_drop_hook(place)
    }

    /// Whether what `place` holds may be, or hold, an instance of `class` or
    /// of a class extending it; a place whose type cannot be read may.
    pub fn may_hold_instance(&self, place: &Place, class: &str) -> bool {
        (self.classifier.types.declared(place))
            .is_none_or(|ty| self.classifier.hooks.may_hold_instance(&ty, class))
    }

    /// The places the call `terminator` makes may overwrite of what its
    /// arguments reach, when they are all it overwrites: the fields stamped
    /// on a call to a method and what else the call names
    /// ([`overwritten_places`]), or what a runtime entry point writes in
    /// place. `None` when it may overwrite more.
    pub fn overwritten_by_call(&self, terminator: &Terminator) -> Option<Vec<Place>> {
        if let Some(written) = self.classifier.written_in_place(terminator) {
            return Some(written.into_iter().cloned().collect());
        }
        overwritten_places(self.classifier.body, &self.classifier.types, terminator)
    }

    /// Whether `terminator` may release a value another name holds.
    pub fn is_loud_terminator(&self, terminator: &Terminator) -> bool {
        match self.classifier.noise(terminator) {
            Noise::Quiet => false,
            Noise::Loud | Noise::Matches(_) => true,
            Noise::Calls(..) => !call_flags(terminator).quiet,
        }
    }
}

/// The places the call `terminator` of `body` makes to a function of the
/// program may overwrite, by what was stamped on it: the fields of its
/// receiver ([`CallFlags::overwrites`]), each place it hands an `out`
/// parameter, and the fields of what the closures it hands over capture
/// ([`CallFlags::closures_overwrite`]). `None` when it may overwrite more.
pub fn overwritten_places(
    body: &Body,
    types: &PlaceTypes,
    terminator: &Terminator,
) -> Option<Vec<Place>> {
    let flags = call_flags(terminator);
    let fields = flags.overwrites?;
    let TerminatorKind::Call {
        args, arg_modes, ..
    } = &terminator.kind
    else {
        return None;
    };
    let receiver = args.first().and_then(Operand::place);
    let mut overwritten: Vec<Place> = (fields.iter())
        .map(|field| Some(receiver?.field(field)))
        .collect::<Option<_>>()?;
    let holds_a_reference = |place: &&Place| {
        !(types.declared(place)).is_some_and(|ty| body.holds_no_reference(&ty.kind))
    };
    let out = (args.iter().enumerate())
        .filter(|(position, _)| arg_mode(arg_modes, *position) == ArgMode::Out)
        .filter_map(|(_, arg)| arg.place());
    overwritten.extend(out.filter(holds_a_reference).cloned());
    for closure in handed_closures(types, args) {
        let fields = flags.closures_overwrite?;
        if fields.is_empty() {
            continue;
        }
        let (_, captured) = built_closure(body, closure)?;
        let captured = (captured.iter().filter_map(Operand::place)).filter(holds_a_reference);
        overwritten.extend(captured.flat_map(|place| fields.iter().map(|f| place.field(f))));
    }
    Some(overwritten)
}

/// The arguments among `args` that are closures; one whose type cannot be
/// read may be.
fn handed_closures<'a>(
    types: &'a PlaceTypes,
    args: &'a [Operand],
) -> impl Iterator<Item = &'a Operand> {
    args.iter().filter(|arg| match arg {
        Operand::Function(_) | Operand::Constant(_) => false,
        Operand::Copy(place) | Operand::Move(place) => {
            (types.declared(place)).is_none_or(|ty| matches!(ty.kind, TypeKind::Function(_)))
        }
    })
}

/// The body and the captures of the closure `operand` names, when it is a
/// local `body` defines once, from that closure.
fn built_closure<'b>(body: &'b Body, operand: &Operand) -> Option<(&'b Symbol, &'b [Operand])> {
    let local = operand.bare_local()?;
    let mut definitions = (body.basic_blocks.iter())
        .flat_map(|data| &data.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)
                if dest.local == local =>
            {
                Some(rvalue)
            }
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(..)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => None,
        });
    let (rvalue, None) = (definitions.next()?, definitions.next()) else {
        return None;
    };
    if let Rvalue::Aggregate(AggregateKind::Closure(symbol, _), captured) = rvalue {
        return Some((symbol, captured));
    }
    let Rvalue::Use(source) = rvalue else {
        return None;
    };
    (source.bare_local() != Some(local))
        .then(|| built_closure(body, source))
        .flatten()
}

/// Stamp, on every call of every body of `program`, whether its callee is
/// quiet and whether it is handed a receiver it writes in place
/// ([`CallFlags`]). Read before reference counting, which funds every lent
/// argument read through a class field that a loud call is handed; `facts`
/// are those of `program`'s bodies, in order.
pub fn stamp_quiet_calls(
    program: &mut [(Symbol, Body)],
    facts: &ProgramFacts,
    hooks: &DropHookReach,
) {
    let effects = HeapEffects::of(program, facts, Symbol::link_name, Phase::Lowered, hooks);
    let calls: Vec<CallFacts> = (program.iter().zip(facts.iter()))
        .map(|((_, body), facts)| {
            effects.call_facts(body, facts.ownership(), Phase::Lowered, hooks)
        })
        .collect();
    let overwrites = ReceiverOverwrites::of(program, facts, (&effects, &calls), hooks);
    for (((_, body), calls), facts) in program.iter_mut().zip(&calls).zip(facts.iter()) {
        let overwritten = calls_overwrite(
            &Classifier::of(body, facts.ownership(), Phase::Lowered, hooks),
            (&effects, &overwrites),
            &calls.quiet,
        );
        for ((index, data), (overwrites, closures_overwrite)) in
            (body.basic_blocks.iter_mut().enumerate()).zip(overwritten)
        {
            let at = BasicBlock(index);
            if let Some(Terminator {
                kind: TerminatorKind::Call { flags, .. },
                ..
            }) = &mut data.terminator
            {
                *flags = CallFlags {
                    quiet: calls.quiet.contains(&at),
                    unique_receiver: calls.unique_receivers.contains(&at),
                    overwrites,
                    closures_overwrite,
                    lends_result: flags.lends_result,
                    unshares: flags.unshares,
                    frame_step: flags.frame_step,
                };
            }
        }
    }
}

/// For each block of `classifier`'s body, what the call ending it may
/// overwrite of its receiver and of what the closures it hands over capture;
/// nothing known of a call in `quiet`, which overwrites nothing.
fn calls_overwrite(
    classifier: &Classifier,
    (effects, overwrites): (&HeapEffects, &ReceiverOverwrites),
    quiet: &HashSet<BasicBlock>,
) -> Vec<(Option<FieldSet>, Option<FieldSet>)> {
    (classifier.body.basic_blocks.iter().enumerate())
        .map(|(index, data)| {
            let terminator =
                (data.terminator.as_ref()).filter(|_| !quiet.contains(&BasicBlock(index)));
            terminator.map_or((None, None), |terminator| {
                (
                    overwrites.by_callee(effects, terminator),
                    overwrites.by_closures(effects, classifier, terminator),
                )
            })
        })
        .collect()
}

/// What `terminator` was stamped with, if it is a call to a function of the
/// program; nothing stamped otherwise.
pub fn call_flags(terminator: &Terminator) -> CallFlags {
    match &terminator.kind {
        TerminatorKind::Call { flags, .. } => *flags,
        TerminatorKind::Goto { .. }
        | TerminatorKind::SwitchInt { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable
        | TerminatorKind::VirtualCall { .. }
        | TerminatorKind::GpuLaunch { .. } => CallFlags::default(),
    }
}

/// The function of the program `terminator` calls directly, if any.
pub fn called_program_symbol(terminator: &Terminator) -> Option<&Symbol> {
    let TerminatorKind::Call { func, .. } = &terminator.kind else {
        return None;
    };
    func.called_symbol().filter(|symbol| !symbol.is_runtime())
}

/// One call of a body to bodies of the program.
struct CallSite {
    callees: Vec<usize>,
    /// The code matching the elements of the containers it hands over runs.
    arguments: Matching,
}

/// What one body does on its own, and the bodies it calls.
struct BodySummary {
    is_loud: bool,
    /// Whether the body itself matches or orders elements of a type it
    /// leaves open.
    matches_open: bool,
    sites: Vec<CallSite>,
    /// The bodies the body's own matching of elements calls.
    callbacks: Vec<Symbol>,
}

/// The summary of `body`: loud when an operation of its own is, or when it
/// calls a symbol no body of the program is lowered under.
fn summarize(
    body: &Body,
    ownership: &OwnershipFacts,
    phase: Phase,
    hooks: &DropHookReach,
    by_link_name: &HashMap<String, Vec<usize>>,
) -> BodySummary {
    let mut summary = BodySummary {
        is_loud: body.is_gpu(),
        matches_open: false,
        sites: Vec::new(),
        callbacks: Vec::new(),
    };
    if body.is_gpu() {
        return summary;
    }
    let classifier = Classifier::of(body, ownership, phase, hooks);
    for block in &body.basic_blocks {
        // This one flag answers both "may release what it is lent" and "only
        // reads what it is lent", so a method storing only words through its
        // receiver is loud. What a loud method does release is told apart by
        // `receiver_overwrites`.
        summary.is_loud |= (block.statements.iter()).any(|s| classifier.is_loud_statement(&s.kind));
        let noise = (block.terminator.as_ref()).map_or(Noise::Quiet, |t| classifier.noise(t));
        match noise {
            Noise::Quiet => {}
            Noise::Loud => summary.is_loud = true,
            Noise::Calls(symbol, args) => match by_link_name.get(&symbol.link_name()) {
                Some(bodies) => summary.sites.push(CallSite {
                    callees: bodies.clone(),
                    arguments: classifier.argument_matching(args),
                }),
                None => summary.is_loud = true,
            },
            Noise::Matches(matching) => {
                summary.is_loud |= matching.runs_unknown_code;
                summary.matches_open |= matching.names_open_parameter;
                summary.callbacks.extend(matching.callbacks);
            }
        }
    }
    summary
}

/// Which bodies may match or order elements of a type they leave open:
/// those that do so themselves, and those handing a container of such a
/// type to one that does.
fn open_matchers(summaries: &[BodySummary]) -> Vec<bool> {
    let edges: Vec<Vec<usize>> = summaries
        .iter()
        .map(|summary| {
            (summary.sites.iter())
                .filter(|site| site.arguments.names_open_parameter)
                .flat_map(|site| site.callees.iter().copied())
                .collect()
        })
        .collect();
    let initial = summaries.iter().map(|s| s.matches_open).collect();
    propagate_to_callers(initial, &edges)
}

/// The least fixpoint: a body is loud when it is on its own, calls a loud
/// body, or hands a body matching elements of a type it leaves open a
/// container whose matching runs unknown code or a loud callback.
fn loud_bodies(
    summaries: &[BodySummary],
    matches_open: &[bool],
    by_link_name: &HashMap<String, Vec<usize>>,
) -> Vec<bool> {
    let mut initial: Vec<bool> = summaries.iter().map(|s| s.is_loud).collect();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); summaries.len()];
    for (caller, summary) in summaries.iter().enumerate() {
        let mut callbacks: Vec<&Symbol> = summary.callbacks.iter().collect();
        for site in &summary.sites {
            edges[caller].extend(&site.callees);
            if site.callees.iter().any(|&callee| matches_open[callee]) {
                initial[caller] |= site.arguments.runs_unknown_code;
                callbacks.extend(&site.arguments.callbacks);
            }
        }
        for symbol in callbacks {
            match by_link_name.get(&symbol.link_name()) {
                Some(bodies) => edges[caller].extend(bodies),
                None => initial[caller] = true,
            }
        }
    }
    propagate_to_callers(initial, &edges)
}

/// `initial`, together with every body from which `edges` (each body's
/// callees) reach a body it holds. Propagated from each such body to its
/// callers, so a cycle reaching none stays out.
fn propagate_to_callers(initial: Vec<bool>, edges: &[Vec<usize>]) -> Vec<bool> {
    let mut callers: Vec<Vec<usize>> = vec![Vec::new(); edges.len()];
    for (caller, callees) in edges.iter().enumerate() {
        for &callee in callees {
            callers[callee].push(caller);
        }
    }
    let mut reached = initial;
    let mut pending: Vec<usize> = (0..reached.len()).filter(|&i| reached[i]).collect();
    while let Some(callee) = pending.pop() {
        for &caller in &callers[callee] {
            if !reached[caller] {
                reached[caller] = true;
                pending.push(caller);
            }
        }
    }
    reached
}

/// Whether `body` is a method writing its receiver in place as a value its
/// callers copy on write.
fn writes_unique_receiver(body: &Body) -> bool {
    let receiver = Local(1);
    body.signature.receiver == Some(receiver)
        && body
            .local_decls
            .get(receiver.0)
            .is_some_and(|decl| is_copied_on_write(body, &decl.ty))
        && writes_in_place_through(body, receiver)
}

// TODO: a receiver exempted here is lent with no reference of its own, so a
// callee that writes it in place and runs program code in a Miri loop over
// it — a list's `remove`, whose `index_of` matches through an element's
// `equals` — can run code that replaces the field the receiver was read from
// and frees the list the loop is still reading. (A set or map hashing through
// an element's own `hash` or `equals` holds itself inside the runtime for the
// walk.) Retaining the receiver for such a call does not help: the callee
// would find it shared, copy it on write, and write a copy the field no
// longer holds. What the field should hold afterwards is undecided.
/// Whether `body` writes what `local` holds in place: stores into it or
/// through it, or hands it, whole or through a projection, to a runtime entry
/// point that writes it in place or asks whether it is unique — the check a
/// method makes before writing its receiver through another method.
///
/// A method that only reads its receiver, binds it or hands it to a closure
/// does not: what it binds takes a reference of its own, so a write through
/// that copies first.
fn writes_in_place_through(body: &Body, local: Local) -> bool {
    let stores = (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter_map(crate::mir::Statement::written_place)
        .any(|place| place.local == local);
    stores
        || (body.basic_blocks.iter())
            .filter_map(|block| block.terminator.as_ref())
            .any(|terminator| hands_to_runtime_writer(terminator, local))
}

/// Whether `terminator` hands `local`, whole or through a projection, to a
/// runtime entry point that writes it in place or asks whether it is unique.
fn hands_to_runtime_writer(terminator: &Terminator, local: Local) -> bool {
    let TerminatorKind::Call { func, args, .. } = &terminator.kind else {
        return false;
    };
    let Some(effect) = func.called_runtime_effect() else {
        return false;
    };
    args.iter().enumerate().any(|(position, arg)| {
        arg.place().is_some_and(|place| place.local == local)
            && (effect.writes_in_place(position) || effect.reads_count)
    })
}

/// The per-operation rule, for one body.
struct Classifier<'b> {
    body: &'b Body,
    ownership: &'b OwnershipFacts,
    types: PlaceTypes<'b>,
    hooks: &'b DropHookReach<'b>,
    phase: Phase,
    /// The locals holding only a copy of a parameter the body is lent,
    /// whose release leaves the caller's reference and runs no hook.
    lent_copies: HashSet<Local>,
}

impl<'b> Classifier<'b> {
    fn of(
        body: &'b Body,
        ownership: &'b OwnershipFacts,
        phase: Phase,
        hooks: &'b DropHookReach<'b>,
    ) -> Self {
        Classifier {
            body,
            ownership,
            types: PlaceTypes::of(body),
            hooks,
            phase,
            lent_copies: lent_copies(body, ownership),
        }
    }

    /// Whether the statement `kind` may release a value another name holds.
    fn is_loud_statement(&self, kind: &StatementKind) -> bool {
        match kind {
            StatementKind::Assign(dest, _) => self.is_shared_store(dest),
            StatementKind::Reassign(dest, _) => {
                self.is_shared_store(dest)
                    || (self.phase == Phase::Lowered && self.release_may_run_drop_hook(dest))
            }
            StatementKind::StorageDead(place, cause) => {
                self.phase == Phase::Lowered
                    && cause.releases()
                    && self.may_release(place.local)
                    && self.release_may_run_drop_hook(place)
            }
            StatementKind::DecRef(place) => self.release_may_run_drop_hook(place),
            StatementKind::Dealloc(place) => self.may_run_drop_hook(place),
            StatementKind::StorageLive(_)
            | StatementKind::IncRef(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => false,
        }
    }

    /// Whether `kind` stores a value holding no reference into a slot of its
    /// own: its destination is reached from its root through fields only,
    /// each of a value holding every field apart ([`holds_fields_apart`]: a
    /// struct, a tuple or a class instance), and holds a scalar, a value held
    /// as its bytes or an untracked word ([`Body::holds_no_reference`]).
    /// Overwriting such a value releases nothing and runs no hook, and the
    /// value stored keeps nothing alive (`self.seen = x.val`). An element, a
    /// dereference or a payload field an enum's variants may share is no slot
    /// of its own.
    fn stores_no_reference(&self, kind: &StatementKind) -> bool {
        let (StatementKind::Assign(dest, _) | StatementKind::Reassign(dest, _)) = kind else {
            return false;
        };
        self.is_slot_holding_no_reference(dest)
    }

    /// Whether `dest` is a slot of its own holding a value with no reference
    /// ([`Self::stores_no_reference`]).
    fn is_slot_holding_no_reference(&self, dest: &Place) -> bool {
        let holds_fields_apart_at = |depth: usize| {
            let holder = Place {
                local: dest.local,
                projection: dest.projection[..depth].to_vec(),
            };
            (self.types.declared(&holder))
                .is_some_and(|ty| holds_fields_apart(&ty.kind, self.types.definitions))
        };
        let steps_through_own_fields = (dest.projection.iter().enumerate()).all(|(depth, step)| {
            matches!(step, PlaceElem::Field(_)) && holds_fields_apart_at(depth)
        });
        steps_through_own_fields
            && (self.types.declared(dest)).is_some_and(|ty| self.body.holds_no_reference(&ty.kind))
    }

    /// What running `terminator` does to the heap other names hold.
    fn noise<'t>(&self, terminator: &'t Terminator) -> Noise<'t> {
        match &terminator.kind {
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => Noise::Quiet,
            TerminatorKind::Call { func, args, .. } => self.call_noise(func, args),
            TerminatorKind::VirtualCall { .. } | TerminatorKind::GpuLaunch { .. } => Noise::Loud,
        }
    }

    fn call_noise<'t>(&self, func: &'t Operand, args: &'t [Operand]) -> Noise<'t> {
        let Some(symbol) = func.called_symbol() else {
            return Noise::Loud;
        };
        let Some(effect) = symbol.runtime_effect() else {
            return Noise::Calls(symbol, args);
        };
        if self.is_loud_runtime_call(effect, args) {
            return Noise::Loud;
        }
        let question = if effect.orders.is_some() {
            Question::Orders
        } else if effect.matches.is_some() {
            Question::Matches
        } else {
            return Noise::Quiet;
        };
        let matching = self.container_matching(args.first(), question);
        if matching.is_by_value() {
            Noise::Quiet
        } else {
            Noise::Matches(matching)
        }
    }

    /// The code the runtime runs answering `question` about the elements of
    /// `container`; unknown code where its element type cannot be read.
    fn container_matching(&self, container: Option<&Operand>, question: Question) -> Matching {
        let declared = container
            .and_then(Operand::place)
            .and_then(|place| self.types.declared(place));
        let definitions = self.types.definitions;
        match declared.and_then(|ty| matched_element(&ty, definitions)) {
            Some(element) => element_matching(&element, &self.types, question),
            None => Matching {
                runs_unknown_code: true,
                ..Matching::default()
            },
        }
    }

    /// The code matching or ordering the elements of every container among
    /// `args` runs: what a callee handed them runs when it matches elements
    /// of a type it leaves open.
    /// An argument whose type cannot be read may be such a container, and
    /// is taken to run unknown code.
    fn argument_matching(&self, args: &[Operand]) -> Matching {
        let mut matching = Matching::default();
        for place in args.iter().filter_map(Operand::place) {
            let Some(declared) = self.types.declared(place) else {
                matching.runs_unknown_code = true;
                continue;
            };
            let Some(element) = matched_element(&declared, self.types.definitions) else {
                continue;
            };
            for question in [Question::Matches, Question::Orders] {
                matching.merge(element_matching(&element, &self.types, question));
            }
        }
        matching
    }

    /// Whether the runtime entry point doing `effect`, handed `args`, may
    /// release a value another name holds.
    fn is_loud_runtime_call(&self, effect: &RuntimeEffect, args: &[Operand]) -> bool {
        if !effect.closure_positions().is_empty() {
            return true;
        }
        args.iter().enumerate().any(|(position, arg)| {
            let Some(place) = arg.place() else {
                return false;
            };
            effect.writes_in_place(position)
                && !self.holds_no_counted_contents(place)
                && (!self.is_own_whole_local(place) || self.may_run_drop_hook(place))
        })
    }

    /// Whether what `place` holds has no contents a write in place could
    /// release: a value with no count, a string, or an instance of a class
    /// with no fields and no type arguments that is not copied on write and
    /// whose release runs no drop hook.
    ///
    /// A runtime entry point keeps no reference to what it writes in place
    /// and leaves its count as it found it ([`RuntimeEffect::writes_in_place`]),
    /// so all it can release is what the value holds.
    fn holds_no_counted_contents(&self, place: &Place) -> bool {
        let Some(ty) = self.types.declared(place) else {
            return false;
        };
        if !self.body.holds_counted(&ty.kind) || matches!(ty.kind, TypeKind::String) {
            return true;
        }
        let TypeKind::Custom(name, args) = &ty.kind else {
            return false;
        };
        let Some(TypeDefinition::Class(class)) = self.types.definitions.get(name) else {
            return false;
        };
        class.fields.is_empty()
            && class.base_class.is_none()
            && args.as_ref().is_none_or(Vec::is_empty)
            && !is_copied_on_write(self.body, &ty)
            && !self.hooks.may_run_drop_hook(&ty)
    }

    /// Whether `place` is a whole counted local the body owns: no parameter
    /// it borrows, no capture and no borrow of another local's value.
    fn is_own_whole_local(&self, place: &Place) -> bool {
        let local = place.local;
        place.projection.is_empty()
            && self.may_release(local)
            && !self.body.captures.env_capture_locals.contains(&local)
            && !self.ownership.is_borrowed(local)
            && self.body.local_decls.get(local.0).is_some()
            && self.body.holds_counted_local(local)
    }

    /// Whether the body may release what `local` holds: it is no parameter,
    /// or one the body takes over.
    fn may_release(&self, local: Local) -> bool {
        !(1..=self.body.arg_count).contains(&local.0) || self.ownership.is_owned_param(local)
    }

    /// Whether a store into `dest` may replace a value another name holds:
    /// one crossing a class field or a dereference, or rooted at a shared
    /// root or at any parameter. A caller still reads what it lends after
    /// the call, so a store rooted at a lent parameter writes the caller's
    /// value; a body writing a lent value a write copies writes its own copy
    /// of it instead (`lowering::written_parameters`).
    fn is_shared_store(&self, dest: &Place) -> bool {
        crosses_heap_field(&self.types, dest)
            || self.is_shared_root(dest.local)
            || (1..=self.body.arg_count).contains(&dest.local.0)
    }

    fn is_shared_root(&self, local: Local) -> bool {
        is_shared_root(self.body, self.ownership, local)
    }

    /// Whether releasing `place` here may run a drop hook: what it holds
    /// may run one, and it is not a copy of a parameter the body is lent,
    /// whose caller still holds the value.
    fn release_may_run_drop_hook(&self, place: &Place) -> bool {
        let is_lent_copy = place.projection.is_empty() && self.lent_copies.contains(&place.local);
        !is_lent_copy && self.may_run_drop_hook(place)
    }

    /// Whether releasing what `place` holds may run a drop hook; a place
    /// whose type cannot be read may.
    fn may_run_drop_hook(&self, place: &Place) -> bool {
        self.types
            .declared(place)
            .is_none_or(|ty| self.hooks.may_run_drop_hook(&ty))
    }
}

/// Whether storing `stored` into `slot` stores the whole of the local `ended`
/// names into a field or an element of another value.
fn stores_whole(slot: &Place, stored: &Rvalue, ended: &Place) -> bool {
    let Rvalue::Use(Operand::Copy(value) | Operand::Move(value)) = stored else {
        return false;
    };
    ended.projection.is_empty()
        && value == ended
        && !slot.projection.is_empty()
        && slot.local != ended.local
}

/// Whether reaching `place` steps through a class field or a dereference:
/// a value held by a place other code may reach and replace, rather than by
/// the root local's own value.
///
/// A field of a struct, a tuple, an optional or an enum's payload is part of
/// the value holding it, which a write copies first when another name holds
/// it. A field of a class instance is shared by every name holding the
/// instance. A field of a value whose type is a type parameter, a trait, a
/// closure or a type that cannot be read is taken to be shared.
pub fn crosses_heap_field(types: &PlaceTypes, place: &Place) -> bool {
    place
        .projection
        .iter()
        .enumerate()
        .any(|(depth, elem)| match elem {
            PlaceElem::Deref => true,
            PlaceElem::Field(_) | PlaceElem::VariantField { .. } => {
                let holder = Place {
                    local: place.local,
                    projection: place.projection[..depth].to_vec(),
                };
                is_shared_holder(types.declared(&holder).as_ref(), types.definitions)
            }
            PlaceElem::Index(_, _) => false,
        })
}

/// Whether a value of `kind` holds each of its fields in a slot of its own:
/// a tuple, a struct, or an instance of a class other than a collection.
pub fn holds_fields_apart(kind: &TypeKind, definitions: &HashMap<String, TypeDefinition>) -> bool {
    if let TypeKind::Tuple(_) = kind {
        return true;
    }
    let TypeKind::Custom(name, _) = kind else {
        return false;
    };
    kind.as_builtin_collection().is_none()
        && match definitions.get(name) {
            Some(TypeDefinition::Struct(_) | TypeDefinition::Class(_)) => true,
            Some(
                TypeDefinition::Enum(_)
                | TypeDefinition::Trait(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_),
            )
            | None => false,
        }
}

/// Whether a value of type `ty` holds its fields where every name holding it
/// reaches them: a class, or any type whose fields' holder is not known.
fn is_shared_holder(ty: Option<&Type>, definitions: &HashMap<String, TypeDefinition>) -> bool {
    let Some(ty) = ty else {
        return true;
    };
    if let TypeKind::Custom(name, _) = &ty.kind {
        return match definitions.get(name) {
            Some(TypeDefinition::Struct(_) | TypeDefinition::Enum(_)) => false,
            Some(
                TypeDefinition::Class(_)
                | TypeDefinition::Trait(_)
                | TypeDefinition::Generic(_)
                | TypeDefinition::Alias(_),
            )
            | None => ty.kind.as_builtin_collection().is_none(),
        };
    }
    matches!(
        ty.kind,
        TypeKind::Generic(..) | TypeKind::Function(_) | TypeKind::Identifier | TypeKind::RawPtr
    )
}

/// Whether `local` is the receiver, a parameter the body takes over, an
/// `out` parameter or a capture of `body`: a binding whose value a caller or
/// a closure's environment still reads after the body writes it.
fn is_shared_root(body: &Body, ownership: &OwnershipFacts, local: Local) -> bool {
    let is_out = (local.0.checked_sub(1))
        .and_then(|index| body.signature.out_params.get(index))
        .copied()
        .unwrap_or(false);
    body.signature.receiver == Some(local)
        || ownership.is_owned_param(local)
        || is_out
        || body.captures.env_capture_locals.contains(&local)
}

/// Which arguments one body lends that a call able to release them must not
/// be handed without a reference of their own.
pub struct HeapLends<'b> {
    body: &'b Body,
    types: PlaceTypes<'b>,
    /// The locals holding an entry a runtime getter hands back as a borrow
    /// of a collection other code may reach.
    entry_borrows: HashSet<Local>,
}

impl<'b> HeapLends<'b> {
    pub fn of(body: &'b Body, ownership: &OwnershipFacts) -> Self {
        let types = PlaceTypes::of(body);
        let entry_borrows = entry_borrows(body, ownership, &types);
        HeapLends {
            body,
            types,
            entry_borrows,
        }
    }

    /// The declared type of what `place` reaches.
    pub fn declared(&self, place: &Place) -> Option<Type> {
        self.types.declared(place)
    }

    /// The place of an argument the body lends a call — passed `mode` as
    /// `arg` — that is reference counted and held only by a place other code
    /// may reach and replace: through a class field or a dereference, or as
    /// an entry a runtime getter borrowed from a collection held that way.
    /// `None` for any other argument.
    pub fn lent_place<'a>(&self, mode: ArgMode, arg: &'a Operand) -> Option<&'a Place> {
        if mode != ArgMode::Borrowed {
            return None;
        }
        let place = arg.place()?;
        let is_counted =
            (self.types.declared(place)).is_some_and(|ty| self.body.holds_counted(&ty.kind));
        let is_reachable =
            crosses_heap_field(&self.types, place) || self.entry_borrows.contains(&place.local);
        (is_counted && is_reachable).then_some(place)
    }
}

/// The locals of `body` a runtime getter hands an entry to as a borrow of
/// the collection it reads ([`RuntimeEffect::hands_back_a_borrow`]), when that
/// collection is reached through a class field or a dereference, or is the
/// receiver, an owned or `out` parameter or a capture.
fn entry_borrows(body: &Body, ownership: &OwnershipFacts, types: &PlaceTypes) -> HashSet<Local> {
    borrowed_entries(body)
        .filter(|(_, collection)| {
            collection.is_some_and(|place| {
                crosses_heap_field(types, place) || is_shared_root(body, ownership, place.local)
            })
        })
        .map(|(entry, _)| entry)
        .collect()
}

/// Each local of `body` a call hands an entry to as a borrow of the
/// collection it reads ([`crate::mir::lent_entry`]: a runtime getter lending
/// it, or a body returning a borrow of its receiver), with the place of that
/// collection. The local holds no reference of its own: the
/// collection's keeps the entry alive, until the collection is replaced,
/// emptied or released.
pub fn borrowed_entries(body: &Body) -> impl Iterator<Item = (Local, Option<&Place>)> + '_ {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| crate::mir::lent_entry(&terminator.kind))
}
