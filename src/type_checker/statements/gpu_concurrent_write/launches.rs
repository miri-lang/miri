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
use crate::diagnostics::repair::{LaunchEdit, RepairRequest};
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
    /// The grid as written.
    grid_side: LaunchSide,
    block: [u32; 3],
    /// The block as written.
    block_side: LaunchSide,
    /// The launch as a message quotes it.
    spelling: String,
    span: Span,
}

/// One side of a launch, its grid or its block, as the source writes it.
#[derive(Debug, Clone)]
struct LaunchSide {
    written: String,
    span: Span,
    /// Each dimension as written, with where, when the side is spelled
    /// `Dim3(x, y, z)`.
    dimensions: Option<[(String, Span); 3]>,
    /// The local holding the side, when it is one name.
    local: Option<String>,
}

/// A launch of only the threads that work.
struct Narrowing {
    /// The launch as the help quotes it: `grid 'Dim3(1, 1, 1)' and block
    /// 'Dim3(1, 1, 1)'`.
    launch: String,
    /// Each coordinate a guard pins away from zero, and the value: a
    /// one-wide dimension runs its one thread at zero, so the body has to
    /// read the value in its place.
    written_in: Vec<(String, i128)>,
    /// The edits that narrow the launch, when its sides are written so that
    /// they can be rewritten.
    edits: Option<Vec<LaunchEdit>>,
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

    /// This launch one wide along each of `idle`. `None` when a pinned
    /// value is no number, lies outside the range a launch runs, or is not
    /// zero where the range is not known; when the kernel reads the size a
    /// narrowed side changes, or its global index where narrowing moves it;
    /// and when the grid narrowed is neither spelled `Dim3(..)` nor a local.
    fn narrowed(
        &self,
        domain: &LaunchDomain,
        idle: &[IdleCoordinate],
        effects: &Effects,
    ) -> Option<Narrowing> {
        // TODO: a read of the launch's size or global index silences every
        // axis of its side, where the axis it names would do
        // (`kernel.block_dim.y` reads only y); and a value pinned away from
        // zero is help only, where `miri fix` could write it in at each
        // read of the coordinate for a kernel with one launch.
        let mut narrowed = [[false; 3]; 2];
        let mut written_in = Vec::new();
        for coordinate in idle {
            let name = &domain.coordinates[coordinate.position].name;
            let (side, axis) = launch_dimension(name)?;
            let axis = AXES.iter().position(|known| *known == axis)?;
            let value = coordinate.value.as_constant()?;
            let on_grid = side == "grid";
            let (extent, reads_size) = if on_grid {
                (self.grid[axis], effects.reads_grid_size)
            } else {
                (
                    Some(i128::from(self.block[axis])),
                    effects.reads_block_shape,
                )
            };
            let outside = extent.map_or(value != 0, |extent| value >= extent);
            if reads_size || value < 0 || outside {
                return None;
            }
            narrowed[usize::from(!on_grid)][axis] = true;
            if value != 0 {
                written_in.push((name.clone(), value));
            }
        }
        let [grid, block] = narrowed;
        if effects.reads_global_index && !self.keeps_global_index((grid, block), &written_in) {
            return None;
        }
        let launch = format!(
            "grid '{}' and block '{}'",
            self.grid_side.narrowed(grid)?,
            self.block_side.narrowed(block)?
        );
        let edits = (written_in.is_empty())
            .then(|| Some([self.grid_side.edits(grid)?, self.block_side.edits(block)?].concat()))
            .flatten();
        Some(Narrowing {
            launch,
            written_in,
            edits,
        })
    }

    /// Whether narrowing the axes `grid` and `block` leaves
    /// `kernel.global_idx`, `block_idx * block_dim + thread_idx`, as it was
    /// for every thread that works: no pinned value is written in, and each
    /// axis whose block narrows runs one block, so the product it scales is
    /// zero before and after.
    fn keeps_global_index(
        &self,
        (grid, block): ([bool; 3], [bool; 3]),
        written_in: &[(String, i128)],
    ) -> bool {
        written_in.is_empty()
            && (0..AXES.len()).all(|axis| !block[axis] || grid[axis] || self.grid[axis] == Some(1))
    }
}

impl LaunchSide {
    /// The side `expr` writes.
    fn new(expr: &Expression) -> Self {
        let dimensions = dim3_components(expr)
            .map(|args| args.each_ref().map(|arg| (expression_text(arg), arg.span)));
        let local = if let ExpressionKind::Identifier(name, _) = &expr.node {
            Some(name.clone())
        } else {
            None
        };
        LaunchSide {
            written: expression_text(expr),
            span: expr.span,
            dimensions,
            local,
        }
    }

    /// The side one wide along each axis `narrowed` marks, as written:
    /// `Dim3(1, 32, 1)`, or `Dim3(1, g.y, g.z)` for a local `g`. `None`
    /// when an axis narrows and the side is neither.
    fn narrowed(&self, narrowed: [bool; 3]) -> Option<String> {
        if !narrowed.contains(&true) {
            return Some(self.written.clone());
        }
        let dimension = |axis: usize| -> Option<String> {
            if narrowed[axis] {
                return Some("1".to_string());
            }
            match (&self.dimensions, &self.local) {
                (Some(dimensions), _) => Some(dimensions[axis].0.clone()),
                (None, Some(local)) => Some(format!("{local}.{}", AXES[axis])),
                (None, None) => None,
            }
        };
        Some(format!(
            "Dim3({}, {}, {})",
            dimension(0)?,
            dimension(1)?,
            dimension(2)?
        ))
    }

    /// The edits that make the side one wide along each axis `narrowed`
    /// marks: each such dimension of a `Dim3(..)` written `1`, or a local
    /// replaced by the narrowed side.
    fn edits(&self, narrowed: [bool; 3]) -> Option<Vec<LaunchEdit>> {
        if let Some(dimensions) = &self.dimensions {
            let edits = (dimensions.iter().zip(narrowed))
                .filter(|(_, narrows)| *narrows)
                .map(|((written, span), _)| LaunchEdit {
                    start: span.start,
                    end: span.end,
                    spelling: written.clone(),
                    replacement: "1".to_string(),
                });
            return Some(edits.collect());
        }
        if !narrowed.contains(&true) {
            return Some(Vec::new());
        }
        Some(vec![LaunchEdit {
            start: self.span.start,
            end: self.span.end,
            spelling: self.written.clone(),
            replacement: self.narrowed(narrowed)?,
        }])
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
    /// pinning a coordinate the launch runs more than once, offering the
    /// launch one wide there, with each value pinned away from zero written
    /// into the body, and the narrowed launch as a repair where it needs
    /// nothing else.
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
        let conditional = domain.narrowing_needs_the_value(&idle);
        let help = if narrowed.written_in.is_empty() {
            idle_help(&narrowed.launch, conditional)
        } else {
            written_in_help(&narrowed, kernel)
        };
        let edits = (narrowed.edits).filter(|edits| !conditional && !edits.is_empty());
        let code = DiagnosticCode::TarIdleThreads;
        self.report_warning_with_repair(
            code,
            code.title().to_string(),
            message,
            launch.span,
            Some(help),
            edits.map(|edits| RepairRequest::NarrowIdleLaunch { edits }),
        );
    }
}

/// The help that offers `narrowed`, whose kernel `kernel` reads a value a
/// guard pins away from zero where the narrowed launch runs zero.
fn written_in_help(narrowed: &Narrowing, kernel: &str) -> String {
    let written: Vec<String> = (narrowed.written_in.iter())
        .map(|(coordinate, value)| format!("'{value}' for '{coordinate}'"))
        .collect();
    format!(
        "launch only the threads that work, {}, and in '{kernel}' write {}: a one-wide \
         dimension runs its one thread at 0, so the body reads the value the guard pins in \
         its place, and the guard then holds for every thread",
        narrowed.launch,
        written.join(" and ")
    )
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
