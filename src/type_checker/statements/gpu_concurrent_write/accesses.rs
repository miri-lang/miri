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
//! its accesses are compared with every buffer's.

use std::collections::{HashMap, HashSet};

use super::launch_domain::{Doubt, LaunchDomain, Meeting, Witness};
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

/// The guards around an access: the equations every thread that reaches
/// it satisfies, and the condition of the innermost guard that compares a
/// thread-dependent value by equality, as the source spells it.
#[derive(Debug, Clone, Default)]
pub(super) struct Guard {
    pub(super) pins: Vec<IndexForm>,
    pub(super) spelling: Option<String>,
}

impl Guard {
    /// The guard as one launch gives it: each pin read as
    /// `IndexForm::at_launch` reads it. A pin past the integer range there
    /// keeps the body's spelling, and a pin the launch's numbers leave no
    /// coordinate in pins nothing, but the guard stays a guard.
    pub(super) fn at_launch(
        &self,
        values: &HashMap<String, i128>,
        at_zero: &HashSet<String>,
    ) -> Guard {
        Guard {
            pins: (self.pins.iter())
                .map(|pin| {
                    pin.at_launch(values, at_zero)
                        .unwrap_or_else(|| pin.clone())
                })
                .collect(),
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
    /// The index as an affine form; `None` when it is none.
    pub(super) form: Option<IndexForm>,
    /// The place as the source spells it: `out[i + 1]`.
    pub(super) place: String,
    pub(super) span: Span,
    /// The guards the access sits under.
    pub(super) guard: Guard,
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
    pub(super) fn at_launch(
        &self,
        values: &HashMap<String, i128>,
        at_zero: &HashSet<String>,
    ) -> Access {
        Access {
            form: (self.form.as_ref()).and_then(|form| form.at_launch(values, at_zero)),
            guard: self.guard.at_launch(values, at_zero),
            ..self.clone()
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
                let pair = ordered_pair(first, second);
                let Some((write, other)) = pair else {
                    continue;
                };
                if refused.contains(&first_index) || refused.contains(&second_index) {
                    continue;
                }
                if let Some(meeting) = meet((domain, site), &mut meetings, write, other) {
                    self.report_meeting_accesses(write, other, &meeting, site);
                    refused.insert(second_index);
                }
            }
        }
    }

    /// Report a write two threads can make to one element.
    fn report_shared_write(&mut self, write: &Access, meeting: &Option<Meeting>, site: &Site<'_>) {
        let place = &write.place;
        let reason = match meeting {
            None => "the index is not an affine form of the thread coordinates: it reads a \
                     buffer, divides, calls, uses a nested loop's variable or a warp lane, or \
                     casts to a type that may not hold it"
                .to_string(),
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
            (
                _,
                Some(Meeting::At(_) | Meeting::Unproven(Doubt::MissingCoordinate(_))),
                Some(guard),
            ) => guard_help(guard, free_coordinate(meeting), site),
            (_, None, Some(guard)) => guard_help(guard, None, site),
            (Site::Launch { .. }, meeting, _) => launch_help(meeting),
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
                "concurrent write to gpu buffer '{}': the index of '{place}' is not provably \
                 unique per thread: {reason}",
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
            None => format!(
                "the {} '{reached}' takes an index that is not an affine form of the thread \
                 coordinates, so it cannot be kept apart from the write",
                other.noun()
            ),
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
        let help = match other.kind {
            AccessKind::Read => {
                "read only what the pass does not write: keep the values it \
                                 reads in a second buffer and write the results into this one, \
                                 or have each thread read only the elements it writes itself"
            }
            AccessKind::Write => {
                "give each thread elements of its own: scale the coordinate \
                                  by how many elements each thread writes ('out[2 * i]' and \
                                  'out[2 * i + 1]'), or write into a second buffer; to combine \
                                  values from many threads, use an atomic element"
            }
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

/// The repair for a write a launch lets two threads make to one element:
/// the dimension the index leaves out, where that is the doubt.
fn launch_help(meeting: &Option<Meeting>) -> String {
    let missing = match meeting {
        Some(Meeting::Unproven(Doubt::MissingCoordinate(coordinate))) => Some(coordinate),
        None | Some(_) => None,
    };
    let dimension = missing.and_then(|coordinate| launch_dimension(coordinate));
    match dimension {
        Some((side, axis)) => format!(
            "launch it one wide there: write a literal `1` as the {side}'s {axis} \
             dimension, or index the write by 'kernel.global_idx.{axis}' too"
        ),
        None => "index the write by every coordinate the launch runs more than once: \
                 'kernel.global_idx', which is 'kernel.block_idx * kernel.block_dim + \
                 kernel.thread_idx'; or launch one wide in each dimension the index leaves \
                 out, a literal `1` in that dimension of the grid or the block; to combine \
                 values from many threads, use an atomic element"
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
        return site.judges(false).then_some(None);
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

/// The accesses with each repeat of one buffer, kind, form and pins dropped.
fn distinct_accesses(accesses: &[Access]) -> Vec<Access> {
    type Key = (String, AccessKind, Option<IndexForm>, Vec<IndexForm>);
    let mut seen: HashSet<Key> = HashSet::new();
    (accesses.iter())
        .filter(|access| {
            seen.insert((
                access.buffer.clone(),
                access.kind,
                access.form.clone(),
                access.guard.pins.clone(),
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
