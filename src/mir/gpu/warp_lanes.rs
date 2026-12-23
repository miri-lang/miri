// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The warp lanes a kernel reads, checked against the block it runs in.
//!
//! `kernel.warp.shuffle_down(v, n)` reads the value of the lane `n` places
//! further down the caller's subgroup, and a subgroup never spans two blocks.
//! In a block of `n` threads or fewer no lane has one that far down, on any
//! device, so the shuffle could serve no lane. A lane's index in its subgroup,
//! which `kernel.warp.lane_id` reads and every shuffle checks its source
//! against, does not exist on the device in a block with more than one axis.
//! The block a kernel runs in is known once its launches are found, so either
//! is refused here, where it is written.

use crate::diagnostics::DiagnosticCode;
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::error::SourceId;
use crate::mir::backend::BackendMetadata;
use crate::mir::symbol::Symbol;
use crate::mir::{Body, ExecutionModel, GpuIntrinsic, Rvalue, StatementKind};

/// Refuses the program when a kernel among `bodies` reads a lane index in a
/// block with more than one axis, or shuffles a value at least as many lanes
/// down as its block holds threads. The refusal is rendered against the file
/// its body was read from: `module_file` gives the path and text of an
/// imported one, and `None` for the program's own.
pub fn refuse_lanes_outside_block(
    bodies: &[(Symbol, Body)],
    module_file: impl Fn(SourceId) -> Option<(String, String)>,
) -> Result<(), LoweringError> {
    (bodies.iter())
        .filter(|(_, body)| body.execution_model == ExecutionModel::GpuKernel)
        .try_for_each(|(symbol, body)| {
            let Some(BackendMetadata::Gpu(metadata)) = &body.backend_metadata else {
                return Ok(());
            };
            let Some(block) = metadata.workgroup_size else {
                return Ok(());
            };
            first_refusal(symbol, body, block).map_or(Ok(()), |refusal| {
                Err(refusal.in_source(body.source.and_then(&module_file)))
            })
        })
}

/// The refusal of the first warp intrinsic in the kernel `body` that its
/// `block` cannot serve.
fn first_refusal(symbol: &Symbol, body: &Body, block: [u32; 3]) -> Option<LoweringError> {
    let threads: u64 = block
        .iter()
        .map(|&dimension| u64::from(dimension))
        .product();
    let one_axis = block[1] == 1 && block[2] == 1;
    (body.basic_blocks.iter())
        .flat_map(|data| data.statements.iter())
        .find_map(|statement| {
            let (StatementKind::Assign(_, rvalue) | StatementKind::Reassign(_, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::GpuIntrinsic(intrinsic) = rvalue else {
                return None;
            };
            let reads_lane = lane_read(intrinsic)?;
            if !one_axis {
                return Some(lane_index_refusal(
                    symbol,
                    reads_lane,
                    block,
                    statement.span,
                ));
            }
            let GpuIntrinsic::ShuffleDown(_, offset) = intrinsic else {
                return None;
            };
            (u64::from(*offset) >= threads)
                .then(|| shuffle_refusal(symbol, *offset, threads, statement.span))
        })
}

/// What reads the lane index, as a refusal names it; `None` for an intrinsic
/// that does not read it.
fn lane_read(intrinsic: &GpuIntrinsic) -> Option<&'static str> {
    match intrinsic {
        GpuIntrinsic::LaneId => Some("reads `kernel.warp.lane_id`"),
        GpuIntrinsic::ShuffleDown(..) => {
            Some("shuffles with `kernel.warp.shuffle_down`, which reads the lane's index")
        }
        GpuIntrinsic::ThreadIdx(_)
        | GpuIntrinsic::BlockIdx(_)
        | GpuIntrinsic::BlockDim(_)
        | GpuIntrinsic::GridDim(_)
        | GpuIntrinsic::GlobalIdx(_)
        | GpuIntrinsic::SyncThreads
        | GpuIntrinsic::WarpSize => None,
    }
}

fn lane_index_refusal(
    kernel: &Symbol,
    reads_lane: &str,
    block: [u32; 3],
    span: Span,
) -> LoweringError {
    let [x, y, z] = block;
    LoweringError::coded(
        DiagnosticCode::TarGpuCodeRestriction,
        format!(
            "{kernel} {reads_lane}, but it runs in blocks of {x} by {y} by {z} threads, and a \
             lane has no index in its subgroup in a block with more than one axis",
            kernel = kernel.written()
        ),
        span,
        Some(format!(
            "launch {} with a one-axis block of the same size, `Dim3({}, 1, 1)`, and compute the \
             other coordinates from `kernel.thread_idx.x`",
            kernel.written(),
            u64::from(x) * u64::from(y) * u64::from(z)
        )),
    )
}

fn shuffle_refusal(kernel: &Symbol, offset: u32, threads: u64, span: Span) -> LoweringError {
    LoweringError::coded(
        DiagnosticCode::TarShuffleOffsetTooLarge,
        format!(
            "{kernel} shuffles a value {offset} lanes down, but it runs in blocks of {threads} \
             threads and a subgroup never spans two blocks, so no lane is {offset} places down \
             from another and the shuffle could serve no lane on any device",
            kernel = kernel.written()
        ),
        span,
        Some(format!(
            "shuffle by an offset below {threads}, or launch {} with more than {offset} threads \
             in a block",
            kernel.written()
        )),
    )
}
