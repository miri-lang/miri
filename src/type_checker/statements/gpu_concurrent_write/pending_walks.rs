// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Kernel walks made once every function body is checked.
//!
//! A kernel may hand a buffer to a function declared after the function
//! holding the kernel, and bodies are checked in the order they are
//! written, so where the kernel is checked that function's body is not, and
//! nothing the walk reads of it — the body itself, the functions its calls
//! name, the types of its casts — is recorded yet. The kernel's walk is
//! therefore recorded where the kernel is checked, with what it needs of
//! the scope there (the buffers it checks, the constants it names, its
//! launch domain), and made once every body is, in the file the kernel is
//! written in. A body checked again, by a pass that refines a binding it
//! declares, is walked as its last check left it.

use std::rc::Rc;

use super::accesses::Site;
use super::launch_domain::LaunchDomain;
use super::thread_indexes::Derivations;
use super::KernelNames;
use crate::ast::expression::Expression;
use crate::ast::statement::{Statement, VariableDeclaration};
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::TypeChecker;

/// A kernel body whose race walk waits for every function body to be
/// checked: what the walk sees from the scope the kernel is in, and where
/// its accesses are judged.
#[derive(Debug)]
pub(crate) struct PendingWalk {
    body: Statement,
    names: KernelNames,
    derived: Derivations,
    site: WalkSite,
    /// The file the kernel is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
}

/// Where a kernel's accesses are judged.
#[derive(Debug)]
pub(super) enum WalkSite {
    /// A `forall` pass declaring `decls` over `iterable`, compared over its
    /// launch domain where it is written.
    Pass {
        decls: Vec<VariableDeclaration>,
        iterable: Expression,
        domain: LaunchDomain,
    },
    /// The `gpu fn` named so, whose accesses are recorded for its launches.
    Kernel(String),
}

impl TypeChecker {
    /// Records the race walk of the kernel `body`, which sees `names` from
    /// outside and knows its locals as `derived` says, to be made once
    /// every function body is checked and judged at `site`.
    pub(super) fn defer_kernel_walk(
        &mut self,
        body: &Statement,
        (names, derived): (KernelNames, Derivations),
        site: WalkSite,
    ) {
        let walk = PendingWalk {
            body: body.clone(),
            names,
            derived,
            site,
            source: self.current_source(),
        };
        self.pending_walks.insert(body.id, walk);
    }

    /// Makes every recorded kernel walk, now that every function body is
    /// checked, and judges its accesses, in the file its kernel is written
    /// in.
    pub(crate) fn make_pending_walks(&mut self) {
        for (_, pending) in std::mem::take(&mut self.pending_walks) {
            let source = pending.source.clone();
            self.report_in_source(source.as_deref(), |this| this.make_pending_walk(pending));
        }
    }

    /// Walks the kernel `pending` records and judges its accesses: a pass's
    /// over its launch domain, a `gpu fn`'s recorded for its launches.
    fn make_pending_walk(&mut self, pending: PendingWalk) {
        let PendingWalk {
            body,
            names,
            derived,
            site,
            ..
        } = pending;
        let (accesses, effects) = self.kernel_accesses_to(&body, names, derived);
        match site {
            WalkSite::Pass {
                decls,
                iterable,
                domain,
            } => {
                self.refuse_meeting_accesses(&accesses, &domain, &Site::Pass);
                self.warn_idle_pass((&decls, &iterable), &domain, (&accesses, &effects));
            }
            WalkSite::Kernel(name) => {
                let site = Site::Kernel;
                self.refuse_meeting_accesses(&accesses, &LaunchDomain::default(), &site);
                self.record_kernel_accesses(&name, accesses, effects);
            }
        }
    }
}
