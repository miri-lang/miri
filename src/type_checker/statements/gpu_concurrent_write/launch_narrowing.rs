// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The launch of a `gpu fn` narrowed to the threads a guard leaves working.
//!
//! Each coordinate every effect pins is narrowed on its own: its dimension
//! of the grid or the block is launched one wide, where that leaves the
//! kernel computing what it did. A coordinate stays as launched when its
//! pinned value is no number or lies outside the launch, when the kernel
//! reads the size along that axis of the side that narrows
//! (`kernel.block_dim.y` for `kernel.thread_idx.y`, any warp lane for the
//! block), or when the grid is neither spelled `Dim3(..)` nor a local.
//! `kernel.global_idx` along an axis is `block_idx * block_dim + thread_idx`
//! there, so it keeps its value only where every narrowed coordinate on
//! that axis is pinned at zero and the block narrows only over one block.
//!
//! A one-wide dimension runs its one thread at zero, so a coordinate pinned
//! at another number needs that number written in at each read of it. The
//! repair writes it there only where the launch is the kernel's only one
//! and sits in its file, since the body is every launch's.

use super::accesses::launch_dimension;
use super::idle_threads::{idle_help, IdleCoordinate, CONDITIONAL};
use super::kernel_reads::KernelReads;
use super::launch_domain::LaunchDomain;
use super::launches::{KernelLaunch, AXES};
use super::thread_indexes::{
    BLOCK_DIM_MEMBER, BLOCK_INDEX_MEMBER, GLOBAL_INDEX_MEMBER, GRID_DIM_MEMBER,
    THREAD_INDEX_MEMBER, WARP_MEMBER,
};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::types::DIM3_TYPE_NAME;
use crate::diagnostics::repair::{LaunchEdit, RepairRequest};
use crate::error::syntax::Span;
/// One side of a launch, its grid or its block, as the source writes it.
#[derive(Debug, Clone)]
pub(super) struct LaunchSide {
    written: String,
    span: Span,
    /// Each dimension as written, with where, when the side is spelled
    /// `Dim3(x, y, z)`.
    dimensions: Option<[(String, Span); 3]>,
    /// The local holding the side, when it is one name.
    local: Option<String>,
}

/// A coordinate the narrowed launch runs one wide.
#[derive(Debug, Clone)]
struct Pin {
    /// The coordinate as an index names it: `kernel.thread_idx.x`.
    name: String,
    on_grid: bool,
    axis: usize,
    /// The one value the guard leaves it.
    value: i128,
}

/// A launch of only the threads that work.
pub(super) struct Narrowing {
    /// The launch as the help quotes it: `grid 'Dim3(1, 1, 1)' and block
    /// 'Dim3(1, 1, 1)'`.
    launch: String,
    pins: Vec<Pin>,
    /// The idle coordinates the launch keeps as it was.
    left: Vec<String>,
    /// The edits that narrow the launch itself, when its sides are written
    /// so that they can be rewritten.
    launch_edits: Option<Vec<LaunchEdit>>,
}

impl KernelLaunch {
    /// This launch one wide along each of `idle` it can narrow without
    /// changing what a kernel reading `reads` computes; `None` when it can
    /// narrow none.
    pub(super) fn narrowed(
        &self,
        domain: &LaunchDomain,
        idle: &[IdleCoordinate],
        reads: &KernelReads,
    ) -> Option<Narrowing> {
        let mut pins: Vec<Pin> = (idle.iter())
            .filter_map(|coordinate| self.narrowable(domain, coordinate, reads))
            .collect();
        for (axis, name) in AXES.iter().enumerate() {
            if reads.reads(GLOBAL_INDEX_MEMBER, name) {
                pins = self.keeping_global_index(pins, axis);
            }
        }
        if pins.is_empty() {
            return None;
        }
        let mut sides = [[false; 3]; 2];
        for pin in &pins {
            sides[usize::from(!pin.on_grid)][pin.axis] = true;
        }
        let [grid, block] = sides;
        let launch = format!(
            "grid '{}' and block '{}'",
            self.grid_side.narrowed(grid)?,
            self.block_side.narrowed(block)?
        );
        let launch_edits =
            (|| Some([self.grid_side.edits(grid)?, self.block_side.edits(block)?].concat()))();
        let left = (idle.iter())
            .map(|coordinate| domain.coordinates[coordinate.position].name.clone())
            .filter(|name| !pins.iter().any(|pin| &pin.name == name))
            .collect();
        Some(Narrowing {
            launch,
            pins,
            left,
            launch_edits,
        })
    }

    /// The idle coordinate `coordinate` as a pin the launch narrows, when
    /// narrowing it leaves what a kernel reading `reads` computes.
    fn narrowable(
        &self,
        domain: &LaunchDomain,
        coordinate: &IdleCoordinate,
        reads: &KernelReads,
    ) -> Option<Pin> {
        let name = &domain.coordinates[coordinate.position].name;
        let (side, axis_name) = launch_dimension(name)?;
        let axis = AXES.iter().position(|known| *known == axis_name)?;
        let value = coordinate.value.as_constant()?;
        let on_grid = side == "grid";
        let (extent, reads_size) = if on_grid {
            let spellable = self.grid_side.can_narrow();
            (
                self.grid[axis],
                !spellable || reads.reads(GRID_DIM_MEMBER, axis_name),
            )
        } else {
            let lane = reads.reads_any(WARP_MEMBER);
            let size = reads.reads(BLOCK_DIM_MEMBER, axis_name);
            (Some(i128::from(self.block[axis])), lane || size)
        };
        let outside = extent.map_or(value != 0, |extent| value >= extent);
        (!reads_size && value >= 0 && !outside).then(|| Pin {
            name: name.clone(),
            on_grid,
            axis,
            value,
        })
    }

    /// `pins` less those that would move `kernel.global_idx` along `axis`
    /// for a thread that works: every pin on the axis when one is not at
    /// zero, else the block's when the launch runs more than one block
    /// there and the grid does not narrow.
    fn keeping_global_index(&self, pins: Vec<Pin>, axis: usize) -> Vec<Pin> {
        let on_axis = |pin: &Pin| pin.axis == axis;
        if (pins.iter()).any(|pin| on_axis(pin) && pin.value != 0) {
            return pins.into_iter().filter(|pin| !on_axis(pin)).collect();
        }
        let one_block =
            self.grid[axis] == Some(1) || (pins.iter()).any(|pin| on_axis(pin) && pin.on_grid);
        (pins.into_iter())
            .filter(|pin| one_block || !on_axis(pin) || pin.on_grid)
            .collect()
    }
}

impl Narrowing {
    /// The pins at a value other than zero, which the body has to read in
    /// place of the coordinate.
    fn written_in(&self) -> impl Iterator<Item = &Pin> {
        self.pins.iter().filter(|pin| pin.value != 0)
    }

    /// The help offering the narrowed launch of `kernel`; `conditional`
    /// when the wide launch may not run the value a guard pins.
    pub(super) fn help(&self, kernel: &str, conditional: bool) -> String {
        let when = if conditional { CONDITIONAL } else { "" };
        let launch = format!("{}{when}", self.launch);
        let values: Vec<String> = (self.written_in())
            .map(|pin| format!("'{}' for '{}'", pin.value, pin.name))
            .collect();
        let values = values.join(" and ");
        match (values.is_empty(), self.left_behind(kernel)) {
            (true, None) => idle_help(&self.launch, conditional),
            (true, Some(left)) => {
                format!("launch fewer of the threads that do nothing: {launch}; {left}")
            }
            (false, None) => format!(
                "launch only the threads that work, {launch}, and in '{kernel}' write {values}: a \
                 one-wide dimension runs its one thread at 0, so the body reads the value the \
                 guard pins in its place, and the guard then holds for every thread"
            ),
            (false, Some(left)) => format!(
                "launch only the threads that work, {launch}, and in '{kernel}' write {values}: a \
                 one-wide dimension runs its one thread at 0, so the body reads the value the \
                 guard pins in its place; {left}"
            ),
        }
    }

    /// The idle coordinates the launch keeps, as the help names them, or
    /// `None` when it narrows every one.
    fn left_behind(&self, kernel: &str) -> Option<String> {
        if self.left.is_empty() {
            return None;
        }
        let names: Vec<String> = self.left.iter().map(|name| format!("'{name}'")).collect();
        let verb = if names.len() == 1 { "stays" } else { "stay" };
        Some(format!(
            "{} {verb} as launched, since narrowing would change what '{kernel}' reads",
            names.join(" and ")
        ))
    }

    /// The repair that narrows the launch and, where `body_editable`,
    /// writes each value pinned away from zero in at every read of its
    /// coordinate a kernel reading `reads` makes. `None` when there is no
    /// such edit to make.
    pub(super) fn repair(&self, reads: &KernelReads, body_editable: bool) -> Option<RepairRequest> {
        let mut edits = self.launch_edits.clone()?;
        for pin in self.written_in() {
            if !body_editable {
                return None;
            }
            let member = if pin.on_grid {
                BLOCK_INDEX_MEMBER
            } else {
                THREAD_INDEX_MEMBER
            };
            for read in reads.reads_along(member, AXES[pin.axis])? {
                edits.push(LaunchEdit {
                    start: read.span.start,
                    end: read.span.end,
                    spelling: read.spelling.clone(),
                    replacement: pin.value.to_string(),
                });
            }
        }
        (!edits.is_empty()).then_some(RepairRequest::NarrowIdleLaunch { edits })
    }
}

impl LaunchSide {
    /// The side `expr` writes.
    pub(super) fn new(expr: &Expression) -> Self {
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

    /// Whether a dimension of the side can be spelled one wide: the side is
    /// `Dim3(..)` or a local.
    fn can_narrow(&self) -> bool {
        self.dimensions.is_some() || self.local.is_some()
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

/// The three dimensions `expr` spells, when it is `Dim3(x, y, z)`.
pub(super) fn dim3_components(expr: &Expression) -> Option<&[Expression; 3]> {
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
