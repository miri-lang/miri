// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that no launch hands a kernel one buffer twice when either capture
//! is writable.
//!
//! A kernel's buffer parameters do not alias: each storage binding is a buffer
//! of its own, and a write through one is never seen through another. Two
//! captures of one buffer in one launch break that when either is written, the
//! exclusivity of `out` read on the device. A launch's captures are grouped by
//! the buffer they name: the device handle a `gpu` binding carries, or for a
//! host value uploaded for the launch alone, the local it is read from. Two
//! captures of one buffer are refused when either is writable, whether they
//! name the same place or two views of it: no fact proves two views of one
//! buffer disjoint yet, so none is taken as disjoint. Read-only captures of
//! one buffer may repeat.
//!
//! A call that launches on its caller's buffers is checked at the launches in
//! the body it calls, where each capture says whether it is written.

use super::{local_display_name, VerificationViolation};
use crate::mir::body::DeviceHandleId;
use crate::mir::{Body, GpuLaunchArgs, Local, Place, TerminatorKind};

/// The buffer a capture names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Buffer {
    Device(DeviceHandleId),
    Host(Local),
}

/// One capture of a launch: the buffer it names, the place it reads, and
/// whether the kernel may write it.
struct Capture<'a> {
    buffer: Buffer,
    place: &'a Place,
    writable: bool,
}

/// Every launch in `body` that captures one buffer twice with either capture
/// writable.
pub fn verify_launch_aliasing(body: &Body) -> Vec<VerificationViolation> {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| match &terminator.kind {
            TerminatorKind::GpuLaunch { launch_args, .. } => Some(launch_args),
            TerminatorKind::Call { .. }
            | TerminatorKind::VirtualCall { .. }
            | TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => None,
        })
        .flat_map(|launch_args| aliased_captures(body, launch_args))
        .collect()
}

/// The captures of one launch, each with the buffer it names.
fn captures(launch_args: &GpuLaunchArgs) -> Vec<Capture<'_>> {
    (launch_args.args().iter())
        .zip(launch_args.arg_handles())
        .zip(launch_args.arg_read_only())
        .filter_map(|((operand, handle), &read_only)| {
            let place = operand.place()?;
            let buffer = handle.map_or(Buffer::Host(place.local), Buffer::Device);
            Some(Capture {
                buffer,
                place,
                writable: !read_only,
            })
        })
        .collect()
}

/// A finding for each pair of captures of one launch naming one buffer with
/// either writable.
fn aliased_captures(body: &Body, launch_args: &GpuLaunchArgs) -> Vec<VerificationViolation> {
    let captures = captures(launch_args);
    let mut found = Vec::new();
    for (index, first) in captures.iter().enumerate() {
        for second in &captures[index + 1..] {
            if first.buffer == second.buffer && (first.writable || second.writable) {
                found.push(aliasing_violation(body, first, second));
            }
        }
    }
    found
}

fn aliasing_violation(body: &Body, first: &Capture, second: &Capture) -> VerificationViolation {
    let shape = if first.place == second.place {
        "captures one buffer twice"
    } else {
        "captures two views of one buffer, which nothing proves disjoint,"
    };
    let buffer = match first.buffer {
        Buffer::Device(handle) => format!("device handle {}", handle.0),
        Buffer::Host(local) => format!("the host value of {}", local_display_name(body, local)),
    };
    VerificationViolation {
        local: first.place.local,
        local_name: local_display_name(body, first.place.local),
        message: format!(
            "a launch {shape} ({buffer}, as `{}` and `{}`) and the kernel may write one: \
             a kernel's buffers must not alias where either is written",
            first.place, second.place
        ),
    }
}
