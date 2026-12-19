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
//! ([`idle_threads`](super::idle_threads)).

use std::collections::{HashMap, HashSet};

use super::accesses::{launch_dimension, Access, Site};
use super::idle_threads::{idle_help, Effects, IdleCoordinate};
use super::launch_domain::{Coordinate, LaunchDomain, LaunchNumbers};
use super::poly::Poly;
use super::thread_indexes::{
    BLOCK_DIM_MEMBER, BLOCK_INDEX_MEMBER, GRID_DIM_MEMBER, THREAD_INDEX_MEMBER,
};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::types::{DIM3_TYPE_NAME, KERNEL_CONTEXT_IDENT};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::launch_rules::integer_literal_value;
use crate::type_checker::TypeChecker;

/// The axes of a launch, in the order a `Dim3` lists them.
const AXES: [&str; 3] = ["x", "y", "z"];

/// The accesses a `gpu fn`'s body makes to the buffers it may write, and
/// its other effects.
#[derive(Debug, Clone, Default)]
pub(crate) struct KernelAccesses {
    accesses: Vec<Access>,
    effects: Effects,
}

/// One launch of a `gpu fn`, as far as its race proof needs it.
#[derive(Debug, Clone)]
pub(crate) struct KernelLaunch {
    kernel: String,
    /// Each dimension of the grid, where it is a literal.
    grid: [Option<i128>; 3],
    /// The grid as written, and each of its dimensions where it is spelled
    /// `Dim3(x, y, z)`.
    grid_spelling: (String, Option<[String; 3]>),
    block: [u32; 3],
    /// The launch as a message quotes it.
    spelling: String,
    span: Span,
}

impl KernelLaunch {
    /// The launch of `kernel` over `grid` blocks of `block` threads.
    pub(crate) fn new(kernel: &str, grid: &Expression, block: [u32; 3], span: Span) -> Self {
        let components = dim3_components(grid);
        let literal = |axis: usize| components.and_then(|args| integer_literal_value(&args[axis]));
        let [x, y, z] = block;
        KernelLaunch {
            kernel: kernel.to_string(),
            grid: [literal(0), literal(1), literal(2)],
            grid_spelling: (
                expression_text(grid),
                components.map(|args| args.each_ref().map(expression_text)),
            ),
            block,
            spelling: format!(
                "with grid '{}' and block 'Dim3({x}, {y}, {z})'",
                expression_text(grid)
            ),
            span,
        }
    }

    /// The coordinates the launch runs more than once, the numbers its
    /// dimensions give, and the coordinates it runs one wide.
    fn domain(&self) -> (LaunchDomain, LaunchNumbers) {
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
                if extent.as_constant() == Some(1) {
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

    /// The grid and the block of this launch one wide along each of `idle`,
    /// as the help quotes them: `grid 'Dim3(1, 1, 1)' and block 'Dim3(1, 1,
    /// 1)'`. `None` when one of them does not run at zero, which a one-wide
    /// dimension runs, when the grid narrowed is not spelled `Dim3(..)`, or
    /// when the kernel reads the size a narrowed side changes.
    fn narrowed(
        &self,
        domain: &LaunchDomain,
        idle: &[IdleCoordinate],
        effects: &Effects,
    ) -> Option<String> {
        // TODO: a coordinate pinned away from zero, which a one-wide launch
        // would move to zero, and a grid held in a local, which has no
        // dimensions to narrow, get no narrowed launch and so no warning;
        // and the narrowed launch is help text, not a repair `miri fix`
        // applies.
        let (written, mut grid) = self.grid_spelling.clone();
        let mut grid_narrowed = false;
        let mut block = self.block.map(|extent| extent.to_string());
        for coordinate in idle {
            let name = &domain.coordinates[coordinate.position].name;
            let (side, axis) = launch_dimension(name)?;
            let axis = AXES.iter().position(|known| *known == axis)?;
            let reads_size = if side == "grid" {
                effects.reads_grid_size
            } else {
                effects.reads_block_size
            };
            if reads_size || !coordinate.value.is_zero() {
                return None;
            }
            if side == "grid" {
                grid.as_mut()?[axis] = "1".to_string();
                grid_narrowed = true;
            } else {
                block[axis] = "1".to_string();
            }
        }
        let grid = match grid {
            Some([x, y, z]) if grid_narrowed => format!("Dim3({x}, {y}, {z})"),
            Some(_) | None => written,
        };
        let [x, y, z] = block;
        Some(format!("grid '{grid}' and block 'Dim3({x}, {y}, {z})'"))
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
        let recorded = KernelAccesses { accesses, effects };
        (self.kernel_accesses).insert(kernel.to_string(), recorded);
    }

    /// Records a launch of a `gpu fn`, proven once every body is checked.
    pub(crate) fn record_kernel_launch(&mut self, launch: KernelLaunch) {
        self.kernel_launches.push(launch);
    }

    /// Refuses each launch over which two threads of its `gpu fn` reach one
    /// element, one of them writing it, and warns of each launch whose
    /// threads a guard leaves with nothing to do.
    pub(crate) fn refuse_racing_launches(&mut self) {
        for launch in std::mem::take(&mut self.kernel_launches) {
            let Some(recorded) = self.kernel_accesses.get(&launch.kernel) else {
                continue;
            };
            let (domain, numbers) = launch.domain();
            let at_launch: Vec<Access> = (recorded.accesses.iter())
                .map(|access| access.at_launch(&numbers))
                .collect();
            let effects = recorded.effects.at_launch(&numbers);
            let site = Site::Launch {
                kernel: &launch.kernel,
                spelling: &launch.spelling,
                span: launch.span,
            };
            self.refuse_meeting_accesses(&at_launch, &domain, &site);
            self.warn_idle_launch(&launch, &domain, (&at_launch, &effects));
        }
    }

    /// Warns when every effect of the launch's `gpu fn` sits under a guard
    /// pinning a coordinate the launch runs more than once at zero,
    /// offering the launch one wide there.
    fn warn_idle_launch(
        &mut self,
        launch: &KernelLaunch,
        domain: &LaunchDomain,
        (accesses, effects): (&[Access], &Effects),
    ) {
        let idle = domain.idle_coordinates(&effects.pins(accesses));
        if idle.is_empty() {
            return;
        }
        let Some(narrowed) = launch.narrowed(domain, &idle, effects) else {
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
        let help = idle_help(&narrowed, domain.narrowing_needs_the_value(&idle));
        let code = DiagnosticCode::TarIdleThreads;
        self.report_warning(
            code,
            code.title().to_string(),
            message,
            launch.span,
            Some(help),
        );
    }
}

/// The three dimensions `expr` spells, when it is `Dim3(x, y, z)`.
fn dim3_components(expr: &Expression) -> Option<&[Expression; 3]> {
    let ExpressionKind::Call(func, args) = &expr.node else {
        return None;
    };
    let ExpressionKind::Identifier(name, _) = &func.node else {
        return None;
    };
    (name == DIM3_TYPE_NAME)
        .then(|| args.as_slice().try_into().ok())
        .flatten()
}

/// `kernel.<member>.<axis>`, as an index names it.
fn kernel_member(member: &str, axis: &str) -> String {
    format!("{KERNEL_CONTEXT_IDENT}.{member}.{axis}")
}
