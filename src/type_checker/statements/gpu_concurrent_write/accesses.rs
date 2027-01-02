// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The accesses a kernel makes to the buffers it may write, compared pair by
//! pair once the body is walked.
//!
//! Every pair of accesses to one buffer where at least one is a write is
//! compared over the launch domain, each write with itself too. A write
//! that two threads can make to one element is refused once, naming the
//! threads where the numbers are known; past that, each other access it can
//! meet is refused beside it. An alias of a buffer may name any of them, so
//! its accesses are compared with every buffer's. A write to a `shared`
//! array is compared with itself alone, over the threads of one workgroup.

use std::collections::{HashMap, HashSet};

use super::launch_domain::{Doubt, LaunchDomain, LaunchNumbers, Meeting, Witness};
use super::thread_indexes::IndexForm;
use super::thread_indexes::{BLOCK_INDEX_MEMBER, THREAD_INDEX_MEMBER};
use crate::ast::types::KERNEL_CONTEXT_IDENT;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::TypeChecker;

/// Whether an access reads or writes the element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum AccessKind {
    Read,
    Write,
}

/// What in the source makes an access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum AccessOrigin {
    /// A place the source spells: a subscript, a `set` call, or a binding
    /// handed to an `out` parameter.
    Place,
    /// A `for` loop over the buffer, which reads every element in turn.
    Loop,
}

/// The threads that reach one copy of the elements an access reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum MemoryScope {
    /// Every thread of the launch: a buffer.
    Launch,
    /// The threads of one workgroup: a `shared` array, of which each
    /// workgroup has its own copy.
    Workgroup,
}

/// The guards around an access: the equations every thread that reaches
/// it satisfies, and the condition of the innermost guard that compares a
/// thread-dependent value by equality, as the source spells it.
#[derive(Debug, Clone, Default)]
pub(super) struct Guard {
    pub(super) pins: Vec<IndexForm>,
    pub(super) spelling: Option<String>,
    /// Whether a launch dropped a pin because it runs a value the pin
    /// compares past the range of a cast in it, so the guard may pass more
    /// threads than the pins left say.
    pub(super) outgrows_a_cast: bool,
}

impl Guard {
    /// The guard as one launch gives it: each pin read as
    /// `IndexForm::at_launch` reads it. A pin past the integer range there
    /// keeps the body's spelling, and a pin the launch's numbers leave no
    /// coordinate in pins nothing, but the guard stays a guard. A pin
    /// through a cast the launch runs past its range pins nothing either.
    pub(super) fn at_launch(&self, numbers: &LaunchNumbers) -> Guard {
        let LaunchNumbers {
            values,
            at_zero,
            ranges,
        } = numbers;
        let pins: Vec<IndexForm> = (self.pins.iter())
            .filter_map(|pin| match pin.at_launch(values, at_zero) {
                Some(at_launch) => at_launch.discharged(ranges),
                None => (!pin.is_bounded()).then(|| pin.clone()),
            })
            .collect();
        Guard {
            outgrows_a_cast: self.outgrows_a_cast || pins.len() < self.pins.len(),
            pins,
            spelling: self.spelling.clone(),
        }
    }

    /// The guard inside this one and a branch whose condition adds `pins`,
    /// spelled `spelling` when it compares by equality.
    pub(super) fn entered(&self, pins: Vec<IndexForm>, spelling: Option<String>) -> Guard {
        let mut entered = self.clone();
        for pin in pins {
            if !entered.pins.contains(&pin) {
                entered.pins.push(pin);
            }
        }
        if spelling.is_some() {
            entered.spelling = spelling;
        }
        entered
    }
}

/// One read or write of a buffer's element.
#[derive(Debug, Clone)]
pub(super) struct Access {
    pub(super) kind: AccessKind,
    pub(super) buffer: String,
    /// Whether `buffer` is a local aliasing some checked buffer.
    pub(super) is_alias: bool,
    /// The threads that reach one copy of `buffer`.
    pub(super) scope: MemoryScope,
    /// The index as an affine form; `None` when it is none.
    pub(super) form: Option<IndexForm>,
    /// Whether a launch runs the index past the range of a cast in it, so
    /// the form the body gave it under that cast's bound has none there.
    pub(super) outgrows_a_cast: bool,
    /// The place as the source spells it: `out[i + 1]`.
    pub(super) place: String,
    pub(super) span: Span,
    /// The guards the access sits under.
    pub(super) guard: Guard,
    /// Whether a place or a loop over the buffer makes the access.
    pub(super) origin: AccessOrigin,
}

/// Where a race is reported, and which: every one at the access in a
/// `forall` pass; in a `gpu fn`, an access with no affine form at the
/// access, since no launch of more than one thread keeps it apart, and every
/// other at each launch whose ranges make it one.
pub(super) enum Site<'s> {
    Pass,
    Kernel,
    Launch {
        kernel: &'s str,
        spelling: &'s str,
        span: Span,
    },
}

impl Site<'_> {
    /// Where a race through `access` is reported.
    fn span(&self, access: &Access) -> Span {
        match self {
            Site::Pass | Site::Kernel => access.span,
            Site::Launch { span, .. } => *span,
        }
    }

    /// Whether the site reports a meeting between accesses whose indexes are
    /// both affine forms (`true`) or one that is not (`false`).
    fn judges(&self, both_affine: bool) -> bool {
        match self {
            Site::Pass => true,
            Site::Kernel => !both_affine,
            Site::Launch { .. } => both_affine,
        }
    }

    /// What runs the threads, as the subject of a sentence.
    fn runner(&self) -> &'static str {
        match self {
            Site::Pass => "this pass",
            Site::Kernel => "this gpu fn",
            Site::Launch { .. } => "this launch",
        }
    }

    /// `message`, introduced by the launch it is reported at.
    fn framed(&self, message: String) -> String {
        match self {
            Site::Pass | Site::Kernel => message,
            Site::Launch {
                kernel, spelling, ..
            } => format!("the launch of '{kernel}' {spelling} races: {message}"),
        }
    }
}

impl Access {
    /// The access as one launch gives it: see `IndexForm::at_launch`. An
    /// index past the integer range there is no form; a pin past it keeps
    /// the body's spelling, and a pin the launch's numbers leave no
    /// coordinate in pins nothing, but the access stays guarded.
    pub(super) fn at_launch(&self, numbers: &LaunchNumbers) -> Access {
        let form = (self.form.as_ref()).and_then(|form| {
            let at_launch = form.at_launch(&numbers.values, &numbers.at_zero);
            at_launch.and_then(|at_launch| at_launch.discharged(&numbers.ranges))
        });
        let bounded = (self.form.as_ref()).is_some_and(IndexForm::is_bounded);
        Access {
            outgrows_a_cast: bounded && form.is_none(),
            form,
            guard: self.guard.at_launch(numbers),
            ..self.clone()
        }
    }

    /// Whether the body already gives the index no affine form, so the
    /// `gpu fn`'s own check judged it rather than its launches.
    fn formless_in_body(&self) -> bool {
        self.form.is_none() && !self.outgrows_a_cast
    }

    /// Why the index is no affine form, as the reason of a refusal.
    fn formless_reason(&self) -> &'static str {
        if self.outgrows_a_cast {
            "the launch runs the index past the range of a cast in the index, which wraps \
             there, so two threads can reach one element"
        } else {
            "the index is not an affine form of the thread coordinates: it reads a buffer, \
             divides, calls, uses a nested loop's variable or a warp lane, or casts to a type \
             that may not hold it"
        }
    }

    /// Whether this access and `other` may reach one buffer.
    fn may_share_buffer(&self, other: &Access) -> bool {
        self.is_alias || other.is_alias || self.buffer == other.buffer
    }

    /// What the access does, as a verb.
    fn verb(&self) -> &'static str {
        match self.kind {
            AccessKind::Read => "reads",
            AccessKind::Write => "writes",
        }
    }

    /// What the access reaches, as a noun.
    fn storage(&self) -> &'static str {
        match self.scope {
            MemoryScope::Launch => "gpu buffer",
            MemoryScope::Workgroup => "shared array",
        }
    }

    /// What the access is, as a noun.
    fn noun(&self) -> &'static str {
        match self.kind {
            AccessKind::Read => "read",
            AccessKind::Write => "write",
        }
    }
}

impl TypeChecker {
    /// Refuse each write two threads of `domain` can make to one element,
    /// and each access another thread's write can meet.
    pub(super) fn refuse_meeting_accesses(
        &mut self,
        accesses: &[Access],
        domain: &LaunchDomain,
        site: &Site<'_>,
    ) {
        if site.judges(true) && domain.runs_one_thread() {
            return;
        }
        let accesses = distinct_accesses(accesses);
        let mut meetings: HashMap<(Guarded, Guarded), Meeting> = HashMap::new();
        let mut refused: HashSet<usize> = HashSet::new();
        for (index, write) in accesses.iter().enumerate() {
            if write.kind == AccessKind::Write && !refused.contains(&index) {
                if let Some(meeting) = meet((domain, site), &mut meetings, write, write) {
                    self.report_shared_write(write, &meeting, site);
                    refused.insert(index);
                }
            }
        }
        for (first_index, first) in accesses.iter().enumerate() {
            for (offset, second) in accesses[first_index + 1..].iter().enumerate() {
                let second_index = first_index + 1 + offset;
                // TODO: a read against a write of a `shared` array, and two of
                // its writes, are not compared: a `kernel.barrier()` between two
                // accesses can keep them apart, and the race proof states no
                // rule yet for what a barrier separates. Until it does, a shared
                // array's writes are compared with themselves alone.
                if first.scope == MemoryScope::Workgroup || second.scope == MemoryScope::Workgroup {
                    continue;
                }
                let pair = ordered_pair(first, second);
                let Some((write, other)) = pair else {
                    continue;
                };
                if refused.contains(&first_index) || refused.contains(&second_index) {
                    continue;
                }
                if let Some(meeting) = meet((domain, site), &mut meetings, write, other) {
                    self.report_meeting_accesses(write, other, &meeting, site);
                    let other_index = if std::ptr::eq(other, first) {
                        first_index
                    } else {
                        second_index
                    };
                    refused.insert(other_index);
                }
            }
        }
    }

    /// Report a write two threads can make to one element.
    fn report_shared_write(&mut self, write: &Access, meeting: &Option<Meeting>, site: &Site<'_>) {
        let place = &write.place;
        let reason = match meeting {
            None => write.formless_reason().to_string(),
            Some(Meeting::At(_)) if write.guard.outgrows_a_cast => GUARD_CAST_REASON.to_string(),
            Some(Meeting::At(witness)) => format!(
                "threads {} and {} both write element {}",
                threads(&witness.first),
                threads(&witness.second),
                witness.element
            ),
            Some(Meeting::Unproven(doubt)) => doubt_reason(doubt),
            Some(Meeting::Never) => return,
        };
        let help = match (site, meeting, &write.guard.spelling) {
            _ if write.outgrows_a_cast || write.guard.outgrows_a_cast => CAST_HELP.to_string(),
            (
                _,
                Some(Meeting::At(_) | Meeting::Unproven(Doubt::MissingCoordinate(_))),
                Some(guard),
            ) => guard_help(guard, free_coordinate(meeting), site),
            (_, None, Some(guard)) => guard_help(guard, None, site),
            (Site::Launch { .. }, meeting, _) => launch_help(meeting, write.scope),
            (
                Site::Pass | Site::Kernel,
                Some(Meeting::Unproven(Doubt::ShortStride {
                    coordinate, needed, ..
                })),
                _,
            ) => format!(
                "scale '{coordinate}' by the bound of the range the coordinates below it run \
                 over, a stride of at least '{}': 'y * W + x' with 'x' in '0..W'",
                needed.spelling()
            ),
            (Site::Pass | Site::Kernel, None | Some(_), _) => {
                "index by every thread coordinate, each scaled past the ones \
                               below it ('y * W + x' with 'x' in '0..W'); to combine values \
                               from many threads into one element, use an atomic element \
                               ('Array<Atomic<T>, N>') or '.reduce'"
                    .to_string()
            }
        };
        self.report_error_with_help(
            DiagnosticCode::TarGpuParallelConstruct,
            site.framed(format!(
                "concurrent write to {} '{}': the index of '{place}' is not provably unique per \
                 thread: {reason}",
                write.storage(),
                write.buffer
            )),
            site.span(write),
            help,
        );
    }

    /// Report a write and another access two threads can meet at.
    fn report_meeting_accesses(
        &mut self,
        write: &Access,
        other: &Access,
        meeting: &Option<Meeting>,
        site: &Site<'_>,
    ) {
        let (written, reached) = (&write.place, &other.place);
        let reason = match meeting {
            None if write.outgrows_a_cast || other.outgrows_a_cast => format!(
                "the launch runs an index past the range of a cast in it, which wraps there, \
                 so the {} '{reached}' cannot be kept apart from the write",
                other.noun()
            ),
            None if other.origin == AccessOrigin::Loop => format!(
                "the loop over '{reached}' reads every element, while {} writes '{written}'",
                site.runner()
            ),
            None => format!(
                "the {} '{reached}' takes an index that is not an affine form of the thread \
                 coordinates, so it cannot be kept apart from the write",
                other.noun()
            ),
            Some(Meeting::At(_)) if write.guard.outgrows_a_cast || other.guard.outgrows_a_cast => {
                GUARD_CAST_REASON.to_string()
            }
            Some(Meeting::At(witness)) => meeting_threads(write, other, witness),
            Some(Meeting::Unproven(Doubt::Offset(offset))) => format!(
                "the two indexes differ by '{}', a distance two threads can be apart",
                offset.spelling()
            ),
            Some(Meeting::Unproven(Doubt::Guarded)) => "the guards around the two accesses \
                                                       leave different threads to make them, \
                                                       and the elements they reach are not \
                                                       proven apart"
                .to_string(),
            Some(Meeting::Unproven(_)) => "the two indexes scale the thread coordinates \
                                           differently, and the elements they reach are not \
                                           proven apart"
                .to_string(),
            Some(Meeting::Never) => return,
        };
        let outgrows_a_cast = [write, other]
            .iter()
            .any(|access| access.outgrows_a_cast || access.guard.outgrows_a_cast);
        let help = match other.kind {
            _ if outgrows_a_cast => CAST_HELP.to_string(),
            AccessKind::Read => format!(
                "read only what the pass does not write: write the new values into a second \
                 `gpu var` buffer of the same type, and exchange the two with \
                 `swap(out {}, out next)` once the pass has run, or have each thread read \
                 only the elements it writes itself",
                write.buffer
            ),
            AccessKind::Write => "give each thread elements of its own: scale the coordinate \
                                  by how many elements each thread writes ('out[2 * i]' and \
                                  'out[2 * i + 1]'), or write into a second buffer; to combine \
                                  values from many threads, use an atomic element"
                .to_string(),
        };
        self.report_error_with_help(
            DiagnosticCode::TarGpuParallelConstruct,
            site.framed(format!(
                "concurrent access to gpu buffer '{}': the write '{written}' and the {} \
                 '{reached}' may reach one element from two threads: {reason}",
                write.buffer,
                other.noun()
            )),
            site.span(other),
            help.to_string(),
        );
    }
}

/// The repair for a write whose guard `guard` leaves more than one thread
/// to make it, the threads differing in `coordinate`: pin that coordinate
/// too.
fn guard_help(guard: &str, coordinate: Option<&str>, site: &Site<'_>) -> String {
    let dimension = coordinate.and_then(launch_dimension);
    match (site, coordinate, dimension) {
        (Site::Pass, Some(coordinate), _) => format!(
            "the guard '{guard}' leaves every value of '{coordinate}' to make the write: pin \
             it too, '{guard} and {coordinate} == 0', or index the write by '{coordinate}'"
        ),
        (Site::Kernel | Site::Launch { .. }, Some(coordinate), Some((side, axis))) => format!(
            "the guard '{guard}' leaves the threads that differ in '{coordinate}' to make the \
             write, since '{KERNEL_CONTEXT_IDENT}.warp.lane_id' and \
             '{KERNEL_CONTEXT_IDENT}.thread_idx' repeat in every warp and every block: guard \
             by '{KERNEL_CONTEXT_IDENT}.global_idx.{axis} == 0' too, which one thread along \
             {axis} passes, or launch one wide there, a literal `1` as the {side}'s {axis} \
             dimension"
        ),
        (Site::Pass | Site::Kernel | Site::Launch { .. }, _, _) => format!(
            "the guard '{guard}' leaves more than one thread to make the write: compare every \
             coordinate the launch runs more than once with a value every thread shares, \
             joined by 'and'"
        ),
    }
}

/// A coordinate two threads that meet differ in.
fn free_coordinate(meeting: &Option<Meeting>) -> Option<&str> {
    match meeting {
        Some(Meeting::Unproven(Doubt::MissingCoordinate(coordinate))) => Some(coordinate),
        Some(Meeting::At(witness)) => (witness.first.iter().zip(&witness.second))
            .find(|(first, second)| first.1 != second.1)
            .map(|(first, _)| first.0.as_str()),
        None | Some(Meeting::Never | Meeting::Unproven(_)) => None,
    }
}

/// The repair for a write a launch lets two threads make to one element of
/// storage of `scope`: the dimension the index leaves out, where that is the
/// doubt.
fn launch_help(meeting: &Option<Meeting>, scope: MemoryScope) -> String {
    let missing = match meeting {
        Some(Meeting::Unproven(Doubt::MissingCoordinate(coordinate))) => Some(coordinate),
        None | Some(_) => None,
    };
    let dimension = missing.and_then(|coordinate| launch_dimension(coordinate));
    match (dimension, scope) {
        (None, MemoryScope::Workgroup) => format!(
            "give each thread of a workgroup an element of its own: index the write by \
             '{KERNEL_CONTEXT_IDENT}.thread_idx', which tells apart the threads that share a \
             'shared' array; or leave the write to one thread of each workgroup, inside \
             'if {KERNEL_CONTEXT_IDENT}.thread_idx.x == 0'"
        ),
        (Some((side, axis)), MemoryScope::Launch | MemoryScope::Workgroup) => format!(
            "launch it one wide there: write a literal `1` as the {side}'s {axis} \
             dimension, or index the write by 'kernel.global_idx.{axis}' too"
        ),
        (None, MemoryScope::Launch) => "index the write by every coordinate the launch runs \
                 more than once: 'kernel.global_idx', which is 'kernel.block_idx * \
                 kernel.block_dim + kernel.thread_idx'; or launch one wide in each dimension \
                 the index leaves out, a literal `1` in that dimension of the grid or the \
                 block; to combine values from many threads, use an atomic element"
            .to_string(),
    }
}

/// The side of a launch (`grid` or `block`) and the axis that run the
/// coordinate `kernel.block_idx.<axis>` or `kernel.thread_idx.<axis>`.
pub(super) fn launch_dimension(coordinate: &str) -> Option<(&'static str, &str)> {
    let member = coordinate
        .strip_prefix(KERNEL_CONTEXT_IDENT)?
        .strip_prefix('.')?;
    [("grid", BLOCK_INDEX_MEMBER), ("block", THREAD_INDEX_MEMBER)]
        .into_iter()
        .find_map(|(side, prefix)| Some((side, member.strip_prefix(prefix)?.strip_prefix('.')?)))
}

/// The write first, when at least one of two accesses that may share a
/// buffer is a write.
fn ordered_pair<'a>(first: &'a Access, second: &'a Access) -> Option<(&'a Access, &'a Access)> {
    if !first.may_share_buffer(second) {
        return None;
    }
    match (first.kind, second.kind) {
        (AccessKind::Write, AccessKind::Read | AccessKind::Write) => Some((first, second)),
        (AccessKind::Read, AccessKind::Write) => Some((second, first)),
        (AccessKind::Read, AccessKind::Read) => None,
    }
}

/// What comparing `write` with `other` over `domain` decided, when it is
/// not that they never meet and `site` reports it: `Some(None)` when an
/// index is no affine form.
fn meet(
    (domain, site): (&LaunchDomain, &Site<'_>),
    meetings: &mut HashMap<(Guarded, Guarded), Meeting>,
    write: &Access,
    other: &Access,
) -> Option<Option<Meeting>> {
    let (Some(first), Some(second)) = (&write.form, &other.form) else {
        if std::ptr::eq(write, other) && !write.guard.pins.is_empty() {
            return guarded_formless_write((domain, site), write);
        }
        return judges_formless(site, write, other).then_some(None);
    };
    if !site.judges(true) {
        return None;
    }
    let (first_pins, second_pins) = (&write.guard.pins, &other.guard.pins);
    let key = (
        (first.clone(), first_pins.clone()),
        (second.clone(), second_pins.clone()),
    );
    let meeting = (meetings.entry(key))
        .or_insert_with(|| domain.meet_guarded((first, first_pins), (second, second_pins)))
        .clone();
    match meeting {
        Meeting::Never => None,
        Meeting::At(_) | Meeting::Unproven(_) => Some(Some(meeting)),
    }
}

/// Whether `site` reports that `write` and `other`, one of whose indexes is
/// no affine form, may meet: a launch judges a pair only where a cast's
/// bound it breaks took the form, the `gpu fn`'s own check every other.
fn judges_formless(site: &Site<'_>, write: &Access, other: &Access) -> bool {
    match site {
        Site::Pass | Site::Kernel => site.judges(false),
        Site::Launch { .. } => !write.formless_in_body() && !other.formless_in_body(),
    }
}

/// What comparing with itself a write whose index is no affine form, under
/// guards, decided: it races nobody where they leave one thread of the
/// launch, which a `gpu fn` learns only at each launch.
fn guarded_formless_write(
    (domain, site): (&LaunchDomain, &Site<'_>),
    write: &Access,
) -> Option<Option<Meeting>> {
    match site {
        Site::Kernel => None,
        Site::Pass | Site::Launch { .. } => {
            (!domain.leaves_one_thread(&write.guard.pins)).then_some(None)
        }
    }
}

/// An index form and the pins of the guards around it.
type Guarded = (IndexForm, Vec<IndexForm>);

/// The accesses with each repeat of one buffer, kind, form, pins and origin
/// dropped: a loop over a buffer and a place that spells an index of no
/// affine form into it are two accesses, each refused with its own reason.
fn distinct_accesses(accesses: &[Access]) -> Vec<Access> {
    type Key = (
        String,
        AccessKind,
        Option<IndexForm>,
        bool,
        Vec<IndexForm>,
        AccessOrigin,
    );
    let mut seen: HashSet<Key> = HashSet::new();
    (accesses.iter())
        .filter(|access| {
            seen.insert((
                access.buffer.clone(),
                access.kind,
                access.form.clone(),
                access.outgrows_a_cast,
                access.guard.pins.clone(),
                access.origin,
            ))
        })
        .cloned()
        .collect()
}

/// A sentence saying why a write's index was not proven one per thread.
fn doubt_reason(doubt: &Doubt) -> String {
    match doubt {
        Doubt::MissingCoordinate(coordinate) => format!(
            "it does not use '{coordinate}', so threads that differ only in '{coordinate}' write \
             one element"
        ),
        Doubt::ShortStride {
            coordinate,
            stride,
            needed,
        } => format!(
            "the stride of '{coordinate}' is '{}', which is not proven to clear the '{}' \
             elements the coordinates below it span",
            stride.spelling(),
            needed.spelling()
        ),
        Doubt::Offset(_) | Doubt::Shape | Doubt::Guarded => {
            "its coordinates are not proven to spell each element once".to_string()
        }
    }
}

/// The sentence naming two threads that meet through `write` and `other`.
fn meeting_threads(write: &Access, other: &Access, witness: &Witness) -> String {
    format!(
        "thread {} writes element {} through '{}', and thread {} {} it through '{}'",
        threads(&witness.first),
        witness.element,
        write.place,
        threads(&witness.second),
        other.verb(),
        other.place
    )
}

/// A thread named by its coordinates: `(x = 0, y = 1)`.
fn threads(coordinates: &[(String, i128)]) -> String {
    let named: Vec<String> = (coordinates.iter())
        .map(|(name, value)| format!("{name} = {value}"))
        .collect();
    format!("({})", named.join(", "))
}

/// Why a guard pins nothing at a launch that runs a value it compares past
/// the range of a cast in it.
const GUARD_CAST_REASON: &str = "the launch runs a value a guard compares past the range of a \
                                 cast in it, which wraps there, so more than one thread may \
                                 pass the guard";

/// The repair for an index or a guard a launch runs past the range of a
/// cast in it.
const CAST_HELP: &str = "index and compare by the value itself, without narrowing it, or \
                         cast to a type that holds every value this launch gives it ('as \
                         i32')";
