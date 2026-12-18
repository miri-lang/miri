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
//! `forall` pass's are, and a refusal is reported at the launch.

use std::collections::{HashMap, HashSet};

use super::accesses::{Access, Site};
use super::launch_domain::{Coordinate, LaunchDomain};
use super::poly::Poly;
use super::thread_indexes::{
    BLOCK_DIM_MEMBER, BLOCK_INDEX_MEMBER, GRID_DIM_MEMBER, THREAD_INDEX_MEMBER,
};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::types::{DIM3_TYPE_NAME, KERNEL_CONTEXT_IDENT};
use crate::error::syntax::Span;
use crate::type_checker::launch_rules::integer_literal_value;
use crate::type_checker::TypeChecker;

/// The axes of a launch, in the order a `Dim3` lists them.
const AXES: [&str; 3] = ["x", "y", "z"];

/// The accesses a `gpu fn`'s body makes to the buffers it may write.
#[derive(Debug, Clone, Default)]
pub(crate) struct KernelAccesses(Vec<Access>);

/// One launch of a `gpu fn`, as far as its race proof needs it.
#[derive(Debug, Clone)]
pub(crate) struct KernelLaunch {
    kernel: String,
    /// Each dimension of the grid, where it is a literal.
    grid: [Option<i128>; 3],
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
    fn domain(&self) -> (LaunchDomain, HashMap<String, i128>, HashSet<String>) {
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
        (LaunchDomain::new(coordinates), values, at_zero)
    }
}

impl TypeChecker {
    /// Records the accesses the `gpu fn` `kernel` makes, for its launches.
    pub(super) fn record_kernel_accesses(&mut self, kernel: &str, accesses: Vec<Access>) {
        (self.kernel_accesses).insert(kernel.to_string(), KernelAccesses(accesses));
    }

    /// Records a launch of a `gpu fn`, proven once every body is checked.
    pub(crate) fn record_kernel_launch(&mut self, launch: KernelLaunch) {
        self.kernel_launches.push(launch);
    }

    /// Refuses each launch over which two threads of its `gpu fn` reach one
    /// element, one of them writing it.
    pub(crate) fn refuse_racing_launches(&mut self) {
        for launch in std::mem::take(&mut self.kernel_launches) {
            let Some(KernelAccesses(accesses)) = self.kernel_accesses.get(&launch.kernel) else {
                continue;
            };
            let (domain, values, at_zero) = launch.domain();
            let at_launch: Vec<Access> = (accesses.iter())
                .map(|access| access.at_launch(&values, &at_zero))
                .collect();
            let site = Site::Launch {
                kernel: &launch.kernel,
                spelling: &launch.spelling,
                span: launch.span,
            };
            self.refuse_meeting_accesses(&at_launch, &domain, &site);
        }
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
