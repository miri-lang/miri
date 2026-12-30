// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The buffers an atomic writes.
//!
//! An atomic builtin is a write: it changes one element in the block of the
//! buffer it acts on. On the host a buffer is a counted block that binding a
//! second name shares, so the atomic first makes the buffer the writer's own,
//! the way an indexed store makes its collection its own
//! (`written_receiver::lower_pending_receiver`): the block is copied only when
//! another name holds it, and the copy is counted like any copy a write
//! forces. A call handing a buffer to a parameter its callee runs an atomic
//! on, itself or through a function it hands the buffer on to
//! ([`TypeChecker::hands_to_atomic_parameter`]), makes the caller's buffer its
//! own right before the call the same way, so a second name keeps its value.
//!
//! Inside such a callee the parameter is written where it is, without `out`:
//! its caller made it the callee's own. Two parameters may name one buffer,
//! since every access to it is atomic. Device code holds no count, so it
//! writes every buffer where it is.
//!
//! [`TypeChecker::hands_to_atomic_parameter`]:
//! crate::type_checker::TypeChecker::hands_to_atomic_parameter

use crate::ast::expression::Expression;
use crate::ast::place_path::path_root_name;
use crate::ast::types::is_atomic_integer_buffer;
use crate::error::lowering::LoweringError;
use crate::mir::compiler_intrinsics::copy_on_write_of;

use super::context::{LoweringContext, NameBinding};
use super::expression::unshare::TemporaryRoot;
use super::sequencing::lower_operand;
use super::written_receiver::{lower_pending_receiver, PendingReceiver, Receiver};

/// Lowers the code `buffer`, the buffer an atomic writes, runs, and defers
/// making it the atomic's own until the atomic's other operands are
/// lowered. Returned beside it is the temp its path starts at when no
/// binding holds its value, for the caller to release once the atomic is
/// done.
pub(crate) fn lower_atomic_buffer<'e>(
    ctx: &mut LoweringContext,
    buffer: &'e Expression,
) -> Result<(Receiver<'e>, Option<TemporaryRoot>), LoweringError> {
    if is_written_in_place(ctx, buffer) {
        return Ok((Receiver::Ready(lower_operand(ctx, buffer)?), None));
    }
    let (pending, temporary) = lower_written_buffer(ctx, buffer)?;
    Ok((Receiver::Pending(pending), temporary))
}

/// The arguments of one call, read for the buffers its callee runs an
/// atomic on.
#[derive(Clone, Copy)]
pub(super) struct AtomicArguments<'c> {
    callee: &'c Expression,
    args: &'c [Expression],
}

impl<'c> AtomicArguments<'c> {
    /// The call of `callee` with `args`.
    pub(super) fn of(callee: &'c Expression, args: &'c [Expression]) -> Self {
        Self { callee, args }
    }

    /// Lowers `value`, an argument of the call, as the buffer the callee
    /// writes when it is a host buffer the callee runs an atomic on, the
    /// buffer not yet made the call's own; `None`, emitting nothing, for any
    /// other argument.
    ///
    /// The temp the buffer's path starts at, when no binding holds its
    /// value, is the root of the operand the call is handed, so it is
    /// released with the call's other argument temps once the call returns.
    pub(super) fn lower_written<'e>(
        self,
        ctx: &mut LoweringContext,
        value: &'e Expression,
    ) -> Result<Option<PendingReceiver<'e>>, LoweringError> {
        if !self.writes(ctx, value) || is_written_in_place(ctx, value) {
            return Ok(None);
        }
        let (pending, _released_with_the_arguments) = lower_written_buffer(ctx, value)?;
        Ok(Some(pending))
    }

    /// Whether the call hands `value`, a whole buffer of atomic elements, to
    /// a parameter its callee runs an atomic on.
    fn writes(self, ctx: &LoweringContext, value: &Expression) -> bool {
        let is_buffer =
            (ctx.recorded_type(value.id)).is_some_and(|ty| is_atomic_integer_buffer(&ty.kind));
        is_buffer && (ctx.type_checker).hands_to_atomic_parameter(self.callee, self.args, value)
    }
}

/// Lowers `buffer` as the receiver of a write, copied on write through its
/// collection's entry point when it is a whole binding and made its own
/// along its path otherwise.
fn lower_written_buffer<'e>(
    ctx: &mut LoweringContext,
    buffer: &'e Expression,
) -> Result<(PendingReceiver<'e>, Option<TemporaryRoot>), LoweringError> {
    let ty = ctx.recorded_type(buffer.id);
    let cow = ty.as_ref().and_then(|ty| {
        let cow = copy_on_write_of(ty.kind.as_builtin_collection()?);
        Some((ty, cow))
    });
    lower_pending_receiver(ctx, buffer, cow, buffer.span)
}

/// Whether the buffer `buffer` names is written where it is: in device
/// code, which holds no count, or reached through a parameter whose caller
/// made it the body's own.
fn is_written_in_place(ctx: &LoweringContext, buffer: &Expression) -> bool {
    if ctx.body.is_gpu() {
        return true;
    }
    let root = path_root_name(buffer).and_then(|name| ctx.resolve_name(name));
    matches!(root, Some(NameBinding::Local(local)) if ctx.body.is_lent_param(*local))
}
