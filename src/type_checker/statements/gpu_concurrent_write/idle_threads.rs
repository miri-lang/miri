// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Threads a guard leaves with nothing to do.
//!
//! A thread does something another thread or the host can see only through
//! an effect: a write to a buffer, an atomic operation, a write through an
//! `out` argument to a name from outside the kernel, and an operation the
//! threads make together (`kernel.barrier()`, a warp operation). When every
//! effect sits under a guard that pins one coordinate at one value the
//! proof knows (`if i == 0`), the threads with any other value of it are
//! launched to do nothing. The compiler warns and names the narrowed
//! launch; it never narrows the launch by itself, but where the narrowed
//! launch gives the same result the warning carries it as a repair `miri
//! fix` applies.
//!
//! An operation the threads make together is recorded unguarded wherever it
//! sits: what it gives one thread depends on the others, so they all count.
//! A `gpu fn` that reads its launch's size (`kernel.block_dim`,
//! `kernel.grid_dim`, a warp lane) is given no narrowed launch along that
//! side, since narrowing would change what it reads.

use std::collections::HashSet;

use super::accesses::{Access, AccessKind, Guard};
use super::launch_domain::{LaunchDomain, LaunchNumbers};
use super::poly::Poly;
use super::thread_indexes::{kernel_context_use, IndexForm, KernelContextUse};
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::formatter::expression_text;
use crate::ast::statement::VariableDeclaration;
use crate::diagnostics::repair::{LaunchEdit, RepairRequest};
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::TypeChecker;

/// The effects of a kernel its accesses do not record, and whether it reads
/// its launch's size.
#[derive(Debug, Clone, Default)]
pub(super) struct Effects {
    /// The guards around each atomic operation, each write to a name from
    /// outside the kernel that is no checked buffer, and each operation the
    /// threads make together, which is recorded unguarded.
    guards: Vec<Guard>,
    /// Whether the kernel reads something the block's shape decides:
    /// `kernel.block_dim`, or a warp lane.
    pub(super) reads_block_shape: bool,
    /// Whether the kernel reads `kernel.grid_dim`.
    pub(super) reads_grid_size: bool,
    /// Whether the kernel reads `kernel.global_idx`.
    pub(super) reads_global_index: bool,
}

impl Effects {
    /// Records an effect made under `guard`.
    pub(super) fn record(&mut self, guard: &Guard) {
        self.guards.push(guard.clone());
    }

    /// Records what the expression `node` does, when it is an effect: an
    /// operation on the kernel context, a read of the launch's size, or a
    /// call handed one of `atomics`, which may change it.
    pub(super) fn record_node(
        &mut self,
        node: &Expression,
        guard: &Guard,
        atomics: &HashSet<String>,
    ) {
        match kernel_context_use(node) {
            Some(KernelContextUse::Operation) => self.guards.push(Guard::default()),
            Some(KernelContextUse::BlockShape) => self.reads_block_shape = true,
            Some(KernelContextUse::GridSize) => self.reads_grid_size = true,
            Some(KernelContextUse::GlobalIndex) => self.reads_global_index = true,
            None => {}
        }
        if let ExpressionKind::Call(_, args) = &node.node {
            let names_atomic = (args.iter()).any(|arg| {
                matches!(&arg.node, ExpressionKind::Identifier(name, _) if atomics.contains(name))
            });
            if names_atomic {
                self.record(guard);
            }
        }
    }

    /// How many effects are recorded.
    pub(super) fn len(&self) -> usize {
        self.guards.len()
    }

    /// Forgets every effect recorded after the first `len`.
    pub(super) fn truncate(&mut self, len: usize) {
        self.guards.truncate(len);
    }

    /// The effects as one launch gives them: see `Guard::at_launch`.
    pub(super) fn at_launch(&self, numbers: &LaunchNumbers) -> Effects {
        Effects {
            guards: (self.guards.iter())
                .map(|guard| guard.at_launch(numbers))
                .collect(),
            ..self.clone()
        }
    }

    /// The pins around every effect of a kernel whose accesses are
    /// `accesses`: each write's, and each of these.
    pub(super) fn pins<'a>(&'a self, accesses: &'a [Access]) -> Vec<&'a [IndexForm]> {
        let writes = (accesses.iter()).filter(|access| access.kind == AccessKind::Write);
        (writes.map(|access| &access.guard))
            .chain(&self.guards)
            .map(|guard| guard.pins.as_slice())
            .collect()
    }
}

/// A coordinate every effect pins at one value.
#[derive(Debug, Clone)]
pub(super) struct IdleCoordinate {
    /// Where the coordinate sits in the domain.
    pub(super) position: usize,
    /// The one value along it whose threads do work.
    pub(super) value: Poly,
}

impl LaunchDomain {
    /// Each coordinate running more than one value that every one of
    /// `effects`, the pins around each effect, leaves at the same value the
    /// proof knows. None when the kernel has no effect.
    pub(super) fn idle_coordinates(&self, effects: &[&[IndexForm]]) -> Vec<IdleCoordinate> {
        if effects.is_empty() {
            return Vec::new();
        }
        let pinned: Vec<LaunchDomain> = (effects.iter()).map(|pins| self.pinned(pins)).collect();
        (0..self.coordinates.len())
            .filter(|position| self.coordinates[*position].extent_number() != Some(1))
            .filter_map(|position| {
                let mut values = (pinned.iter()).map(|domain| domain.pinned_value(position));
                let value = values.next()??.clone();
                (values.all(|other| other == Some(&value)))
                    .then_some(IdleCoordinate { position, value })
            })
            .collect()
    }

    /// The threads the launch starts and the threads that work, when every
    /// range is a number.
    fn thread_counts(&self, idle: &[IdleCoordinate]) -> Option<(i128, i128)> {
        let mut launched: i128 = 1;
        let mut working: i128 = 1;
        for (position, coordinate) in self.coordinates.iter().enumerate() {
            let extent = coordinate.extent_number()?;
            launched = launched.checked_mul(extent)?;
            if !idle
                .iter()
                .any(|coordinate| coordinate.position == position)
            {
                working = working.checked_mul(extent)?;
            }
        }
        Some((launched, working))
    }

    /// What `idle` costs, as the warning says it after `so`: the numbers
    /// where they are known, else which threads do nothing.
    pub(super) fn idle_consequence(&self, idle: &[IdleCoordinate]) -> String {
        match self.thread_counts(idle) {
            Some((launched, working)) => {
                let verb = if working == 1 { "does" } else { "do" };
                format!("of the {launched} threads launched, {working} {verb} work")
            }
            None => {
                let names: Vec<String> = (idle.iter())
                    .map(|coordinate| format!("'{}'", self.coordinates[coordinate.position].name))
                    .collect();
                format!(
                    "every thread with another {} does nothing",
                    names.join(" or ")
                )
            }
        }
    }

    /// The pins `idle` stands for, as the warning names them: `'i' to 0`.
    pub(super) fn idle_pins(&self, idle: &[IdleCoordinate]) -> String {
        let pins: Vec<String> = (idle.iter())
            .map(|coordinate| {
                let name = &self.coordinates[coordinate.position].name;
                format!("'{name}' to {}", coordinate.value.spelling())
            })
            .collect();
        pins.join(" and ")
    }

    /// Whether the narrowed launch runs as the wide one does only when the
    /// wide one runs the value the guard leaves: the proof cannot place the
    /// value inside an idle range, because the range is no number or the
    /// value sits no known distance past its start (`if i == k`).
    pub(super) fn narrowing_needs_the_value(&self, idle: &[IdleCoordinate]) -> bool {
        (idle.iter()).any(|idle| {
            let coordinate = &self.coordinates[idle.position];
            let past_start =
                (idle.value.plus(&coordinate.start, -1)).and_then(|offset| offset.as_constant());
            match (past_start, coordinate.extent_number()) {
                (Some(offset), Some(extent)) => offset < 0 || offset >= extent,
                (Some(_) | None, None) | (None, Some(_)) => true,
            }
        })
    }
}

/// The help that offers `narrowed`, the launch of only the threads that
/// work; `conditional` when the wide launch may not run the value the guard
/// leaves.
pub(super) fn idle_help(narrowed: &str, conditional: bool) -> String {
    let when = if conditional {
        ", run only when the range holds the value the guard pins"
    } else {
        ""
    };
    format!("launch only the threads that work, and the guard then holds for every one: {narrowed}{when}")
}

impl TypeChecker {
    /// Warns when every effect of the `forall` pass `decls in iterable`
    /// sits under a guard pinning a coordinate, offering the pass over the
    /// range the guard leaves.
    pub(super) fn warn_idle_pass(
        &mut self,
        (decls, iterable): (&[VariableDeclaration], &Expression),
        domain: &LaunchDomain,
        (accesses, effects): (&[Access], &Effects),
    ) {
        let idle = domain.idle_coordinates(&effects.pins(accesses));
        if idle.is_empty() {
            return;
        }
        let message = format!(
            "idle threads: every effect of the pass sits under a guard pinning {}, so {}",
            domain.idle_pins(&idle),
            domain.idle_consequence(&idle)
        );
        let narrowed = narrowed_ranges(iterable, &idle);
        let spelled: Vec<String> = (narrowed.iter())
            .map(|(range, one_value)| one_value.clone().unwrap_or_else(|| expression_text(range)))
            .collect();
        let names: Vec<&str> = decls.iter().map(|decl| decl.name.as_str()).collect();
        let header = format!(
            "'gpu forall {} in {}'",
            names.join(", "),
            spelled.join(", ")
        );
        let conditional = domain.narrowing_needs_the_value(&idle);
        let help = idle_help(&header, conditional);
        let repair = (!conditional).then(|| RepairRequest::NarrowIdleLaunch {
            edits: (narrowed.iter())
                .filter_map(|(range, one_value)| {
                    Some(LaunchEdit {
                        start: range.span.start,
                        end: range.span.end,
                        spelling: expression_text(range),
                        replacement: one_value.clone()?,
                    })
                })
                .collect(),
        });
        let code = DiagnosticCode::TarIdleThreads;
        self.report_warning_with_repair(
            code,
            code.title().to_string(),
            message,
            iterable.span,
            Some(help),
            repair,
        );
    }
}

/// Each range of the pass over `iterable`, beside the range holding only
/// the value `idle` leaves along it, where it pins one: `0..1`.
fn narrowed_ranges<'e>(
    iterable: &'e Expression,
    idle: &[IdleCoordinate],
) -> Vec<(&'e Expression, Option<String>)> {
    let ranges: Vec<&Expression> = if let ExpressionKind::Tuple(ranges) = &iterable.node {
        ranges.iter().collect()
    } else {
        vec![iterable]
    };
    (ranges.into_iter().enumerate())
        .map(|(position, range)| {
            let pinned = (idle.iter()).find(|coordinate| coordinate.position == position);
            (
                range,
                pinned.and_then(|coordinate| one_value_range(&coordinate.value)),
            )
        })
        .collect()
}

/// The range holding `value` alone: `v..v + 1`.
fn one_value_range(value: &Poly) -> Option<String> {
    let past = value.plus(&Poly::constant(1), 1)?;
    Some(format!("{}..{}", value.spelling(), past.spelling()))
}
