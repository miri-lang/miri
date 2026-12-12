// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The constant tables device code reads, checked against the lanes the
//! device holds their elements in.
//!
//! A kernel or a function a kernel calls spells a constant table as the
//! literal it holds, so a 64-bit element the device holds in a 32-bit lane
//! must fit that lane: one outside it is a shader the device refuses to
//! compile. A `forall` body's own reads are refused first by the type
//! checker, at the read, naming the constant; a function is known to run on
//! the device only once the kernels calling it are found, so every device
//! body, a `gpu fn` kernel's and each helper's, is checked here.

use crate::ast::gpu_wire::{first_element_outside_lane, LaneOverflow};
use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::symbol::Symbol;
use crate::mir::{Body, ConstantLeaf, ConstantTable, Rvalue, StatementKind};

/// Refuses the program when a device body among `bodies` reads a constant
/// table holding an integer its device lane cannot hold. The refusal is
/// rendered against the file its body was read from: `module_file` gives the
/// path and text of an imported one, and `None` for the program's own.
pub fn refuse_tables_outside_lanes(
    bodies: &[(Symbol, Body)],
    module_file: impl Fn(SourceId) -> Option<(String, String)>,
) -> Result<(), LoweringError> {
    (bodies.iter())
        .filter(|(_, body)| body.is_gpu())
        .try_for_each(|(symbol, body)| {
            refuse_body_tables(symbol, body)
                .map_err(|refusal| refusal.in_source(body.source.and_then(&module_file)))
        })
}

/// Refuses the device body `body`, named `symbol`, when a constant table it
/// reads holds an integer its device lane cannot hold.
///
/// TODO: only tables are checked. An `i64` or `u64` number a helper computes
/// with, written in its body or read from a scalar `const`, reaches the
/// shader at full width in a 32-bit local, which the device refuses to
/// compile; the same number in a `forall` body is refused by the type checker.
fn refuse_body_tables(symbol: &Symbol, body: &Body) -> Result<(), LoweringError> {
    let reads = (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter_map(|statement| {
            if let StatementKind::Assign(_, Rvalue::ConstantTable(table)) = &statement.kind {
                Some((table, statement.span))
            } else {
                None
            }
        });
    for (table, span) in reads {
        if let Some((rows, overflow)) = element_outside_lane(table) {
            return Err(lane_refusal(symbol, &rows, overflow, span));
        }
    }
    Ok(())
}

/// The first element of `table`, or of a row nested in it, that its device
/// lane cannot hold, beside the index of each row it sits in.
fn element_outside_lane(table: &ConstantTable) -> Option<(Vec<usize>, LaneOverflow)> {
    let scalars = (table.elements.iter()).filter_map(|leaf| match leaf {
        ConstantLeaf::Scalar(literal) => Some(literal),
        ConstantLeaf::String(_) | ConstantLeaf::Table(_) | ConstantLeaf::Tuple(_) => None,
    });
    let element = table.ty.kind.sequence_element_kind()?;
    if let Some(overflow) = first_element_outside_lane(element, scalars) {
        return Some((Vec::new(), overflow));
    }
    (table.elements.iter().enumerate()).find_map(|(row, leaf)| match leaf {
        ConstantLeaf::Table(nested) => element_outside_lane(nested).map(|(mut rows, overflow)| {
            rows.insert(0, row);
            (rows, overflow)
        }),
        ConstantLeaf::Scalar(_) | ConstantLeaf::String(_) | ConstantLeaf::Tuple(_) => None,
    })
}

fn lane_refusal(
    symbol: &Symbol,
    rows: &[usize],
    overflow: LaneOverflow,
    span: Span,
) -> LoweringError {
    let LaneOverflow {
        index,
        value,
        lane,
        range: (min, max),
    } = overflow;
    let position = (rows.iter().chain([&index]))
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    LoweringError::coded(
        DiagnosticCode::TarGpuValueOutOfRange,
        format!(
            "{} runs on the device, where element {position} of the constant table it reads \
             is {value}, which exceeds {} range [{min}, {max}], the 32-bit lane the device \
             holds it in",
            symbol.written(),
            lane.name()
        ),
        span,
        Some(format!(
            "Keep every element of this constant within [{min}, {max}], or read it on the host \
             and pass the kernel the values it needs."
        )),
    )
}
