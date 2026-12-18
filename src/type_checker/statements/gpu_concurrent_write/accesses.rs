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
    /// index past the integer range there is no form.
    pub(super) fn at_launch(
        &self,
        values: &HashMap<String, i128>,
        at_zero: &HashSet<String>,
    ) -> Access {
        Access {
            form: (self.form.as_ref()).and_then(|form| form.at_launch(values, at_zero)),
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
        let mut meetings: HashMap<(IndexForm, IndexForm), Meeting> = HashMap::new();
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
                     buffer, divides, calls, uses a nested loop's variable or a warp lane"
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
        let help = match (site, meeting) {
            (Site::Launch { .. }, meeting) => launch_help(meeting),
            (
                Site::Pass | Site::Kernel,
                Some(Meeting::Unproven(Doubt::ShortStride {
                    coordinate, needed, ..
                })),
            ) => format!(
                "scale '{coordinate}' by the bound of the range the coordinates below it run \
                 over, a stride of at least '{}': 'y * W + x' with 'x' in '0..W'",
                needed.spelling()
            ),
            (Site::Pass | Site::Kernel, None | Some(_)) => {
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
fn launch_dimension(coordinate: &str) -> Option<(&'static str, &str)> {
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
    meetings: &mut HashMap<(IndexForm, IndexForm), Meeting>,
    write: &Access,
    other: &Access,
) -> Option<Option<Meeting>> {
    let (Some(first), Some(second)) = (&write.form, &other.form) else {
        return site.judges(false).then_some(None);
    };
    if !site.judges(true) {
        return None;
    }
    let key = (first.clone(), second.clone());
    let meeting = (meetings.entry(key))
        .or_insert_with(|| domain.meet(first, second))
        .clone();
    match meeting {
        Meeting::Never => None,
        Meeting::At(_) | Meeting::Unproven(_) => Some(Some(meeting)),
    }
}

/// The accesses with each repeat of one buffer, kind and form dropped.
fn distinct_accesses(accesses: &[Access]) -> Vec<Access> {
    let mut seen: HashSet<(String, AccessKind, Option<IndexForm>)> = HashSet::new();
    (accesses.iter())
        .filter(|access| seen.insert((access.buffer.clone(), access.kind, access.form.clone())))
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
        Doubt::Offset(_) | Doubt::Shape => {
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
