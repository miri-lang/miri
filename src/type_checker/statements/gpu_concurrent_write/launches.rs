// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The accesses of a `gpu fn`, proven apart at each launch of it.
//!
//! A `gpu fn` cannot see how far its launch runs, so its body only records
//! its accesses; each launch then gives the coordinates their ranges. A
//! thread is told apart by its block, `kernel.block_idx`, which runs over
//! the grid, and its place in the block, `kernel.thread_idx`, which runs
//! over the block. The block size is written with literals; a dimension of
//! the grid is a number where it is a literal, and otherwise
//! `kernel.grid_dim`, at least one. `kernel.block_dim` and `kernel.grid_dim`
//! in an index take the launch's numbers, and a coordinate the launch runs
//! one wide is that one value, zero. The accesses are then compared as a
//! `forall` pass's are, and a refusal is reported at the launch, as is a
//! launch whose threads a guard leaves with nothing to do
//! ([`idle_threads`](super::idle_threads)). A `shared` array's accesses are
//! compared over the threads of one workgroup: both sides of a comparison
//! run in the same block, so `kernel.block_idx` is one value there, zero.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::accesses::{Access, MemoryScope, Site};
use super::idle_threads::Effects;
use super::launch_domain::{Coordinate, LaunchDomain, LaunchNumbers};
use super::launch_narrowing::{dim3_components, LaunchSide};
use super::poly::Poly;
use super::thread_indexes::{
    BLOCK_DIM_MEMBER, BLOCK_INDEX_MEMBER, GRID_DIM_MEMBER, THREAD_INDEX_MEMBER,
};
use crate::ast::expression::Expression;
use crate::ast::formatter::expression_text;
use crate::ast::types::KERNEL_CONTEXT_IDENT;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::launch_rules::integer_literal_value;
use crate::type_checker::TypeChecker;

/// The axes of a launch, in the order a `Dim3` lists them.
pub(super) const AXES: [&str; 3] = ["x", "y", "z"];

/// The accesses a `gpu fn`'s body makes to the buffers it may write, and
/// its other effects.
#[derive(Debug, Clone, Default)]
pub(crate) struct KernelAccesses {
    accesses: Vec<Access>,
    effects: Effects,
    /// The file the body is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
}

/// One launch of a `gpu fn`, as far as its race proof needs it.
#[derive(Debug, Clone)]
pub(crate) struct KernelLaunch {
    pub(super) kernel: String,
    /// Each dimension of the grid, where it is a literal.
    pub(super) grid: [Option<i128>; 3],
    /// The grid as written.
    pub(super) grid_side: LaunchSide,
    pub(super) block: [u32; 3],
    /// The block as written.
    pub(super) block_side: LaunchSide,
    /// The launch as a message quotes it.
    spelling: String,
    span: Span,
    /// The file the launch is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
}

impl KernelLaunch {
    /// The launch of `kernel` over `grid` blocks of `block_expr` threads,
    /// `block` along each axis.
    pub(crate) fn new(
        kernel: &str,
        (grid, block_expr): (&Expression, &Expression),
        block: [u32; 3],
        span: Span,
    ) -> Self {
        let components = dim3_components(grid);
        let literal = |axis: usize| components.and_then(|args| integer_literal_value(&args[axis]));
        let [x, y, z] = block;
        KernelLaunch {
            kernel: kernel.to_string(),
            grid: [literal(0), literal(1), literal(2)],
            grid_side: LaunchSide::new(grid),
            block,
            block_side: LaunchSide::new(block_expr),
            spelling: format!(
                "with grid '{}' and block 'Dim3({x}, {y}, {z})'",
                expression_text(grid)
            ),
            span,
            source: None,
        }
    }

    /// The coordinates the launch runs more than once among the threads
    /// that reach one copy of storage of `scope`, the numbers its dimensions
    /// give, and the coordinates those threads share, each one value, zero.
    fn domain(&self, scope: MemoryScope) -> (LaunchDomain, LaunchNumbers) {
        let mut coordinates = Vec::new();
        let mut values = HashMap::new();
        let mut at_zero = HashSet::new();
        for (axis, name) in AXES.iter().enumerate() {
            let block = i128::from(self.block[axis]);
            values.insert(kernel_member(BLOCK_DIM_MEMBER, name), block);
            let grid = self.grid[axis];
            if let Some(grid) = grid {
                values.insert(kernel_member(GRID_DIM_MEMBER, name), grid);
            }
            let grid = grid.map_or_else(
                || Poly::symbol(&kernel_member(GRID_DIM_MEMBER, name)),
                Poly::constant,
            );
            for (member, extent) in [
                (BLOCK_INDEX_MEMBER, grid),
                (THREAD_INDEX_MEMBER, Poly::constant(block)),
            ] {
                let coordinate = kernel_member(member, name);
                let shared_by_the_workgroup =
                    scope == MemoryScope::Workgroup && member == BLOCK_INDEX_MEMBER;
                if extent.as_constant() == Some(1) || shared_by_the_workgroup {
                    at_zero.insert(coordinate);
                } else {
                    coordinates.push(Coordinate {
                        name: coordinate,
                        start: Poly::default(),
                        extent,
                    });
                }
            }
        }
        let domain = LaunchDomain::new(coordinates);
        let ranges = domain.numeric_ranges();
        let numbers = LaunchNumbers {
            values,
            at_zero,
            ranges,
        };
        (domain, numbers)
    }
}

impl TypeChecker {
    /// Records the accesses the `gpu fn` `kernel` makes, for its launches.
    pub(super) fn record_kernel_accesses(
        &mut self,
        kernel: &str,
        accesses: Vec<Access>,
        effects: Effects,
    ) {
        let source = self.current_source();
        let recorded = KernelAccesses {
            accesses,
            effects,
            source,
        };
        (self.kernel_accesses).insert(kernel.to_string(), recorded);
    }

    /// Records a launch of a `gpu fn`, proven once every body is checked.
    pub(crate) fn record_kernel_launch(&mut self, mut launch: KernelLaunch) {
        launch.source = self.current_source();
        self.kernel_launches.push(launch);
    }

    /// The file being checked, as a launch or a body recorded now keeps it.
    pub(crate) fn current_source(&self) -> Option<Rc<SourceOverride>> {
        self.modules.current_source_override.clone().map(Rc::new)
    }

    /// Refuses each launch over which two threads of its `gpu fn` reach one
    /// element, one of them writing it, and warns of each launch whose
    /// threads a guard leaves with nothing to do; each in the file the
    /// launch is written in.
    pub(crate) fn refuse_racing_launches(&mut self) {
        let launches = std::mem::take(&mut self.kernel_launches);
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for launch in &launches {
            *counts.entry(launch.kernel.as_str()).or_default() += 1;
        }
        let kernel_accesses = std::mem::take(&mut self.kernel_accesses);
        for launch in &launches {
            let Some(recorded) = kernel_accesses.get(&launch.kernel) else {
                continue;
            };
            let only_launch = counts.get(launch.kernel.as_str()) == Some(&1);
            self.refuse_racing_launch(launch, recorded, only_launch);
        }
        self.kernel_accesses = kernel_accesses;
    }

    /// Refuses `launch` where two threads of its `gpu fn`, whose accesses
    /// and effects are `recorded`, reach one element, one of them writing
    /// it, and warns of it where a guard leaves its threads with nothing to
    /// do. Its body is editable when `only_launch` and in the launch's file.
    fn refuse_racing_launch(
        &mut self,
        launch: &KernelLaunch,
        recorded: &KernelAccesses,
        only_launch: bool,
    ) {
        let (domain, numbers) = launch.domain(MemoryScope::Launch);
        let (workgroup_domain, workgroup_numbers) = launch.domain(MemoryScope::Workgroup);
        let (at_launch, in_workgroup): (Vec<Access>, Vec<Access>) = (recorded.accesses.iter())
            .map(|access| match access.scope {
                MemoryScope::Launch => access.at_launch(&numbers),
                MemoryScope::Workgroup => access.at_launch(&workgroup_numbers),
            })
            .partition(|access| access.scope == MemoryScope::Launch);
        let effects = recorded.effects.at_launch(&numbers);
        let same_file = (recorded.source.as_ref()).map(|source| &source.0)
            == (launch.source.as_ref()).map(|source| &source.0);
        let body_editable = same_file && only_launch;
        self.report_in_source(launch.source.as_deref(), |this| {
            let site = Site::Launch {
                kernel: &launch.kernel,
                spelling: &launch.spelling,
                span: launch.span,
            };
            this.refuse_meeting_accesses(&at_launch, &domain, &site);
            this.refuse_meeting_accesses(&in_workgroup, &workgroup_domain, &site);
            let warned = (launch, &domain, body_editable);
            this.warn_idle_launch(warned, (&at_launch, &effects));
        });
    }

    /// Warns when every effect of the launch's `gpu fn` sits under a guard
    /// pinning a coordinate the launch runs more than once, offering the
    /// launch one wide there, with each value pinned away from zero written
    /// into the body, and the narrowed launch as a repair: one that rewrites
    /// the body too only where `body_editable`, the launch being the
    /// kernel's only one and in its file.
    fn warn_idle_launch(
        &mut self,
        (launch, domain, body_editable): (&KernelLaunch, &LaunchDomain, bool),
        (accesses, effects): (&[Access], &Effects),
    ) {
        let idle = domain.idle_coordinates(&effects.pins(accesses));
        if idle.is_empty() {
            return;
        }
        let Some(narrowed) = launch.narrowed(domain, &idle, &effects.reads) else {
            return;
        };
        let kernel = &launch.kernel;
        let message = format!(
            "the launch of '{kernel}' {} leaves threads idle: every effect of '{kernel}' sits \
             under a guard pinning {}, so {}",
            launch.spelling,
            domain.idle_pins(&idle),
            domain.idle_consequence(&idle)
        );
        let conditional = domain.narrowing_needs_the_value(&idle);
        let help = narrowed.help(kernel, conditional);
        let repair = (!conditional)
            .then(|| narrowed.repair(&effects.reads, body_editable))
            .flatten();
        let code = DiagnosticCode::TarIdleThreads;
        self.report_warning_with_repair(
            code,
            code.title().to_string(),
            message,
            launch.span,
            Some(help),
            repair,
        );
    }
}

/// `kernel.<member>.<axis>`, as an index names it.
fn kernel_member(member: &str, axis: &str) -> String {
    format!("{KERNEL_CONTEXT_IDENT}.{member}.{axis}")
}
