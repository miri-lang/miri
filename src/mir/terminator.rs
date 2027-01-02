// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::error::syntax::Span;
use crate::mir::block::BasicBlock;
use crate::mir::body::DeviceHandleId;
use crate::mir::operand::Operand;
use crate::mir::place::{Local, Place};
use std::fmt;

/// A discriminant value used in switch statements.
///
/// This newtype wrapper provides type safety for discriminant values,
/// ensuring they are not accidentally confused with other `u128` values.
/// Discriminants are used in `SwitchInt` terminators to match against
/// enum variants, boolean values, or integer patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Discriminant(pub u128);

impl Discriminant {
    /// Creates a new discriminant from a `u128` value.
    pub fn new(value: u128) -> Self {
        Self(value)
    }

    /// Returns the underlying `u128` value.
    pub fn value(self) -> u128 {
        self.0
    }

    /// The number this case names in an integer of `bits` bits, signed when
    /// `signed`: its low `bits` bits, read as that integer reads them, so the
    /// bits of `-1` at the matched type's width read back as `-1`.
    pub fn integer(self, signed: bool, bits: u32) -> i128 {
        if bits == 0 {
            return 0;
        }
        if bits >= 128 {
            return self.0 as i128;
        }
        let low = self.0 & ((1u128 << bits) - 1);
        let sign = 1u128 << (bits - 1);
        if signed && low & sign != 0 {
            low as i128 - (1i128 << bits)
        } else {
            low as i128
        }
    }

    /// Creates a discriminant representing `true` (1).
    pub fn bool_true() -> Self {
        Self(1)
    }

    /// Creates a discriminant representing `false` (0).
    pub fn bool_false() -> Self {
        Self(0)
    }
}

impl From<u128> for Discriminant {
    fn from(value: u128) -> Self {
        Self(value)
    }
}

impl From<i32> for Discriminant {
    fn from(value: i32) -> Self {
        Self(value as u128)
    }
}

impl From<usize> for Discriminant {
    fn from(value: usize) -> Self {
        Self(value as u128)
    }
}

impl fmt::Display for Discriminant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Terminator {
    pub span: Span,
    pub kind: TerminatorKind,
}

impl Terminator {
    pub fn new(kind: TerminatorKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// A call to the runtime entry point `func`, writing its result into
    /// `destination`, with every argument passed the way the entry point's
    /// declaration states ([`Terminator::with_declared_modes`]).
    pub fn runtime_call(
        func: Operand,
        args: Vec<Operand>,
        destination: Place,
        target: Option<BasicBlock>,
        span: Span,
    ) -> Self {
        let kind = TerminatorKind::Call {
            func,
            args,
            arg_modes: Vec::new(),
            arg_handles: Vec::new(),
            flags: CallFlags::default(),
            destination,
            target,
        };
        Terminator::new(kind, span).with_declared_modes()
    }

    /// This terminator, with each argument of a call to a runtime entry
    /// point passed the way the entry point's declaration states: a stored
    /// element [`ArgMode::Donated`], a copy-on-write or append receiver
    /// [`ArgMode::Owned`]. The one place a call's modes are read off a
    /// runtime declaration; any other terminator comes back unchanged.
    pub fn with_declared_modes(mut self) -> Self {
        if let TerminatorKind::Call {
            func,
            args,
            arg_modes,
            ..
        } = &mut self.kind
        {
            let modes = std::mem::take(arg_modes);
            *arg_modes = declared_arg_modes(func, args.len(), modes);
        }
        self
    }

    /// The arguments a call or a virtual call passes, with how it passes
    /// each ([`arg_mode`] reads a position); `None` for any other
    /// terminator.
    pub fn passed_arguments(&self) -> Option<(&[Operand], &[ArgMode])> {
        match &self.kind {
            TerminatorKind::Call {
                args, arg_modes, ..
            }
            | TerminatorKind::VirtualCall {
                args, arg_modes, ..
            } => Some((args, arg_modes)),
            TerminatorKind::GpuLaunch { .. }
            | TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => None,
        }
    }

    /// Every place this terminator stores a value into: the destination of a
    /// call, a virtual call or a kernel launch, and each `out` argument of a
    /// call.
    pub fn written_places(&self) -> impl Iterator<Item = &Place> {
        let (destination, args, modes): (Option<&Place>, &[Operand], &[ArgMode]) = match &self.kind
        {
            TerminatorKind::Call {
                destination,
                args,
                arg_modes,
                func: _,
                arg_handles: _,
                flags: _,
                target: _,
            }
            | TerminatorKind::VirtualCall {
                destination,
                args,
                arg_modes,
                vtable_slot: _,
                param_types: _,
                target: _,
            } => (Some(destination), args, arg_modes),
            TerminatorKind::GpuLaunch {
                destination,
                kernel: _,
                grid: _,
                block: _,
                launch_args: _,
                scalar_args: _,
                uniform_bound_x: _,
                uniform_bound_y: _,
                uniform_bound_z: _,
                uniform_start_x: _,
                uniform_start_y: _,
                uniform_start_z: _,
                literal_grid: _,
                target: _,
            } => (Some(destination), &[], &[]),
            TerminatorKind::Goto { target: _ }
            | TerminatorKind::SwitchInt {
                discr: _,
                targets: _,
                otherwise: _,
            }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => (None, &[], &[]),
        };
        let out_args = args
            .iter()
            .enumerate()
            .filter(move |(position, _)| arg_mode(modes, *position) == ArgMode::Out)
            .filter_map(|(_, arg)| arg.place());
        destination.into_iter().chain(out_args)
    }

    /// Each field or element this terminator's call takes `out`, with its
    /// position among the call's arguments ([`taken_places`]).
    pub fn taken_places(&self) -> impl Iterator<Item = (usize, &Place)> {
        let (args, modes): (&[Operand], &[ArgMode]) = match &self.kind {
            TerminatorKind::Call {
                args, arg_modes, ..
            }
            | TerminatorKind::VirtualCall {
                args, arg_modes, ..
            } => (args, arg_modes),
            TerminatorKind::GpuLaunch { .. }
            | TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => (&[], &[]),
        };
        taken_places(args, modes)
    }

    pub fn successors(&self) -> Vec<BasicBlock> {
        match &self.kind {
            TerminatorKind::Goto { target } => vec![*target],
            TerminatorKind::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut succs = Vec::with_capacity(targets.len() + 1);
                for (_, target) in targets {
                    succs.push(*target);
                }
                succs.push(*otherwise);
                succs
            }
            TerminatorKind::Return | TerminatorKind::Unreachable => vec![],
            TerminatorKind::Call { target, .. }
            | TerminatorKind::GpuLaunch { target, .. }
            | TerminatorKind::VirtualCall { target, .. } => target.iter().copied().collect(),
        }
    }

    pub fn replace_successor(&mut self, old: BasicBlock, new: BasicBlock) {
        match &mut self.kind {
            TerminatorKind::Goto { target } => {
                if *target == old {
                    *target = new;
                }
            }
            TerminatorKind::SwitchInt {
                targets, otherwise, ..
            } => {
                for (_, target) in targets {
                    if *target == old {
                        *target = new;
                    }
                }
                if *otherwise == old {
                    *otherwise = new;
                }
            }
            TerminatorKind::Call { target, .. }
            | TerminatorKind::GpuLaunch { target, .. }
            | TerminatorKind::VirtualCall { target, .. } => {
                if let Some(t) = target {
                    if *t == old {
                        *t = new;
                    }
                }
            }
            TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }
}

/// The local a call hands back a borrow into and the place of the
/// collection it is borrowed from, its first argument, when the call lends
/// out of that argument: a runtime getter lending an entry
/// ([`crate::runtime_effects::RuntimeEffect::hands_back_a_borrow`]), or a
/// body returning a borrow of its receiver, stamped by lowering
/// ([`CallFlags::lends_result`]). The destination holds no reference of its
/// own; the collection keeps the value alive.
pub fn lent_entry(kind: &TerminatorKind) -> Option<(Local, Option<&Place>)> {
    let TerminatorKind::Call {
        func,
        args,
        flags,
        destination,
        ..
    } = kind
    else {
        return None;
    };
    let lends = flags.lends_result
        || func
            .called_runtime_effect()
            .is_some_and(|effect| effect.hands_back_a_borrow());
    (lends && destination.projection.is_empty())
        .then(|| (destination.local, args.first().and_then(Operand::place)))
}

/// Each field or element a call passing `args` in `modes` takes `out`, with
/// its position among them: an argument passed `out` as a copy of a place
/// reached through a projection, which a backend hands over by the address
/// of its slot.
pub fn taken_places<'a>(
    args: &'a [Operand],
    modes: &'a [ArgMode],
) -> impl Iterator<Item = (usize, &'a Place)> + 'a {
    (args.iter().enumerate())
        .filter(move |(position, _)| arg_mode(modes, *position) == ArgMode::Out)
        .filter_map(|(position, arg)| match arg {
            Operand::Copy(place) if !place.projection.is_empty() => Some((position, place)),
            Operand::Copy(_) | Operand::Move(_) | Operand::Constant(_) | Operand::Function(_) => {
                None
            }
        })
}

/// Writes a call's `args`, comma-separated, each one passed `out` marked so.
fn write_arguments(f: &mut fmt::Formatter<'_>, args: &[Operand], modes: &[ArgMode]) -> fmt::Result {
    for (position, arg) in args.iter().enumerate() {
        if position > 0 {
            write!(f, ", ")?;
        }
        match arg_mode(modes, position) {
            ArgMode::Out => write!(f, "out {arg}")?,
            ArgMode::Borrowed | ArgMode::Owned | ArgMode::Donated => write!(f, "{arg}")?,
        }
    }
    Ok(())
}

impl fmt::Display for Terminator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TerminatorKind::Goto { target } => write!(f, "goto {}", target),
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                write!(f, "switchInt({}) -> [", discr)?;
                for (val, target) in targets {
                    write!(f, "{}: {}, ", val, target)?;
                }
                write!(f, "otherwise: {}]", otherwise)
            }
            TerminatorKind::Return => write!(f, "return"),
            TerminatorKind::Unreachable => write!(f, "unreachable"),
            TerminatorKind::Call {
                func,
                args,
                arg_modes,
                destination,
                target,
                ..
            } => {
                write!(f, "{} = {}(", destination, func)?;
                write_arguments(f, args, arg_modes)?;
                write!(f, ") -> ")?;
                if let Some(t) = target {
                    write!(f, "{}", t)
                } else {
                    write!(f, "unwind")
                }
            }
            TerminatorKind::GpuLaunch {
                kernel,
                grid,
                block,
                launch_args,
                scalar_args: _,
                uniform_bound_x: _,
                uniform_bound_y: _,
                uniform_bound_z: _,
                uniform_start_x: _,
                uniform_start_y: _,
                uniform_start_z: _,
                literal_grid: _,
                destination,
                target,
            } => {
                write!(
                    f,
                    "{} = launch({}, grid: {}, block: {}",
                    destination, kernel, grid, block
                )?;
                for arg in launch_args.args() {
                    write!(f, ", {}", arg)?;
                }
                write!(f, ") -> ")?;
                if let Some(t) = target {
                    write!(f, "{}", t)
                } else {
                    write!(f, "unwind")
                }
            }
            TerminatorKind::VirtualCall {
                vtable_slot,
                args,
                arg_modes,
                param_types: _,
                destination,
                target,
            } => {
                write!(f, "{} = vcall[{}](", destination, vtable_slot)?;
                write_arguments(f, args, arg_modes)?;
                write!(f, ") -> ")?;
                if let Some(t) = target {
                    write!(f, "{}", t)
                } else {
                    write!(f, "unwind")
                }
            }
        }
    }
}

/// Raised when the `arg_handles` vector of a [`TerminatorKind::Call`] does not
/// match the length of `args`. Per-residency device-handle Call-ABI requires
/// that `arg_handles` is either empty (no handle metadata) or equal in length
/// to `args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallArgHandlesError {
    /// Length of `args` (the expected length when `arg_handles` is non-empty).
    pub expected: usize,
    /// Actual length of `arg_handles`.
    pub got: usize,
}

impl fmt::Display for CallArgHandlesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Call arg_handles length mismatch: expected {} or 0, got {}",
            self.expected, self.got
        )
    }
}

/// Validates the `arg_handles` length invariant for a Call terminator.
///
/// `arg_handles` must be either empty (no device-handle metadata — an ordinary
/// host call) or exactly equal in length to `args` (one entry per argument when
/// a residency-specialized call threads device handles). Returns `Ok(())` if
/// valid, or `CallArgHandlesError` if the lengths mismatch and `arg_handles` is
/// non-empty.
pub fn validate_call_arg_handles(
    args: &[Operand],
    arg_handles: &[Option<DeviceHandleId>],
) -> Result<(), CallArgHandlesError> {
    if arg_handles.is_empty() || arg_handles.len() == args.len() {
        Ok(())
    } else {
        Err(CallArgHandlesError {
            expected: args.len(),
            got: arg_handles.len(),
        })
    }
}

/// Raised when the parallel per-capture vectors of a [`GpuLaunchArgs`] do not
/// all match the length of `args`. Carries the offending field so the lowering
/// pass can surface a precise compiler error instead of producing a launch the
/// codegen would read out of bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuLaunchArgsError {
    /// Name of the parallel vector whose length diverged from `args`.
    pub field: &'static str,
    /// Length of `args` (the expected length of every parallel vector).
    pub expected: usize,
    /// Actual length of the diverging vector.
    pub got: usize,
}

impl fmt::Display for GpuLaunchArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "GPU launch capture metadata is inconsistent: `{}` has {} entries but `args` has {}",
            self.field, self.got, self.expected
        )
    }
}

/// The per-capture parallel data of a [`TerminatorKind::GpuLaunch`], with the
/// equal-length invariant enforced once at construction.
///
/// A GPU launch marshals N host captures into N storage buffers. Each capture
/// carries three pieces of parallel metadata that must stay 1:1 with the
/// capture operands: its persistent device handle, its read-only flag, and
/// whether its elements need a host/device width conversion under the GPU wire
/// format. This struct owns all four vectors and guarantees
///
/// ```text
/// args.len() == arg_handles.len() == arg_read_only.len() == arg_int_narrow.len()
/// ```
///
/// The fields are private and the only constructor is [`GpuLaunchArgs::new`],
/// which validates the lengths, so it is impossible to build a launch whose
/// metadata vectors are mismatched. Scalar captures and uniform loop bounds are
/// *not* part of this struct — they are distinct fields on the terminator and
/// must never pad these vectors.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GpuLaunchArgs {
    args: Vec<Operand>,
    arg_handles: Vec<Option<DeviceHandleId>>,
    arg_read_only: Vec<bool>,
    arg_int_narrow: Vec<bool>,
}

impl GpuLaunchArgs {
    /// Builds the capture data, validating that every parallel vector has the
    /// same length as `args`. Returns [`GpuLaunchArgsError`] on mismatch.
    pub fn new(
        args: Vec<Operand>,
        arg_handles: Vec<Option<DeviceHandleId>>,
        arg_read_only: Vec<bool>,
        arg_int_narrow: Vec<bool>,
    ) -> Result<Self, GpuLaunchArgsError> {
        let expected = args.len();
        for (field, got) in [
            ("arg_handles", arg_handles.len()),
            ("arg_read_only", arg_read_only.len()),
            ("arg_int_narrow", arg_int_narrow.len()),
        ] {
            if got != expected {
                return Err(GpuLaunchArgsError {
                    field,
                    expected,
                    got,
                });
            }
        }
        Ok(Self {
            args,
            arg_handles,
            arg_read_only,
            arg_int_narrow,
        })
    }

    /// Number of captures (the shared length of every parallel vector).
    pub fn len(&self) -> usize {
        self.args.len()
    }

    /// True when there are no captures.
    pub fn is_empty(&self) -> bool {
        self.args.is_empty()
    }

    /// The capture operands marshaled into storage buffers, in binding order.
    pub fn args(&self) -> &[Operand] {
        &self.args
    }

    /// Persistent device-buffer id for each capture, in `args` order.
    pub fn arg_handles(&self) -> &[Option<DeviceHandleId>] {
        &self.arg_handles
    }

    /// Read-only flag for each capture, in `args` order: for a `gpu fn`
    /// launch, whether the argument binds no `out` parameter; for a kernel
    /// the compiler builds, whether the kernel never writes it. The launch
    /// aliasing check reads it. The access each buffer binds with on the
    /// device is its kernel's, from
    /// [`crate::mir::Body::storage_binding_read_only`].
    pub fn arg_read_only(&self) -> &[bool] {
        &self.arg_read_only
    }

    /// Whether each capture's elements need a host/device width conversion
    /// (see `ast::gpu_wire::buffer_conversion`), in `args` order.
    pub fn arg_int_narrow(&self) -> &[bool] {
        &self.arg_int_narrow
    }

    /// Element-wise mutable access to the capture operands for MIR passes
    /// (SSA renaming, operand rewriting). Returns a slice, not the backing
    /// `Vec`, so a visitor can rewrite operands in place but cannot change the
    /// length and break the equal-length invariant.
    pub fn args_mut(&mut self) -> &mut [Operand] {
        &mut self.args
    }
}

/// Some fields of a class instance, each by its position. A field past the
/// last position a set holds belongs to no set ([`FieldSet::of`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FieldSet(u64);

impl FieldSet {
    /// The set holding `field` alone; `None` for a position it cannot hold.
    pub fn of(field: usize) -> Option<Self> {
        let bit = u32::try_from(field).ok()?;
        1u64.checked_shl(bit).map(Self)
    }

    /// Every field of either set, when both are known.
    pub fn union_known(first: Option<Self>, second: Option<Self>) -> Option<Self> {
        Some(Self(first?.0 | second?.0))
    }

    pub fn contains(self, field: usize) -> bool {
        Self::of(field).is_some_and(|set| self.0 & set.0 != 0)
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The fields of the set, lowest position first.
    pub fn iter(self) -> impl Iterator<Item = usize> {
        (0..u64::BITS as usize).filter(move |&field| self.contains(field))
    }
}

/// What the program-wide heap-effects analysis found of one call to a
/// function of the program, stamped before reference counting. Nothing is
/// known by default: a call nothing has stamped may release what it is lent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CallFlags {
    /// The callee may release nothing its caller lends it, so an argument
    /// read through a class field is lent to it without a retain.
    pub quiet: bool,
    /// The callee writes the receiver passed first in place as a value its
    /// caller copies on write: the caller made it unique for the call, so it
    /// is never retained for it.
    pub unique_receiver: bool,
    /// For a call that is not quiet, the fields of the receiver passed first
    /// whose value the callee may overwrite, when it overwrites nothing else
    /// its caller can read: an argument held beside those fields is lent
    /// without a retain. What the callee writes through an `out` parameter,
    /// and what a closure it is handed writes, is not in the set: the call
    /// names the first, and [`Self::closures_overwrite`] says the second.
    /// `None` when more may be overwritten, or nothing is known.
    pub overwrites: Option<FieldSet>,
    /// The fields of the values they capture the closures the callee is handed
    /// may overwrite between them. `None` when more may be overwritten,
    /// nothing is known, or the callee is handed no closure.
    pub closures_overwrite: Option<FieldSet>,
    /// The callee returns a borrow of its receiver, passed first
    /// ([`crate::mir::Signature::lends_result`]): the destination holds no
    /// reference of its own, and the receiver keeps the result alive.
    /// Written by lowering on every direct call to such a body.
    pub lends_result: bool,
    /// The call copies a value two bindings share, right before a write
    /// to it: the copy-on-write copy lowering inserts
    /// (`lowering::expression::unshare`). Such a copy runs only on a shared
    /// value, and a collection of resources is itself a resource, moved and
    /// never shared, so it never copies a resource.
    pub unshares: bool,
    /// The call is a step of the `gpu frame` it is written in: the exchange of
    /// two device buffers a `swap` between its passes makes. A web bundle runs
    /// it between the kernels around it; any other exchange is host code it
    /// does not run.
    pub frame_step: bool,
}

/// How a call passes one argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArgMode {
    /// The callee reads the caller's reference and never releases it; the
    /// caller keeps ownership of the value across the call.
    Borrowed,
    /// The callee's parameter is declared `out`: the caller passes the address
    /// of a slot holding its value and reads the slot back after the call.
    Out,
    /// The callee takes over one reference the caller hands it and is
    /// responsible for releasing it: the caller's own, by `move`, or one a
    /// retain funds for a copy. Written by lowering on every direct call to a
    /// function whose signature keeps the parameter
    /// ([`crate::mir::Signature::kept_params`]), and by
    /// `crate::mir::optimization::owned_params` on every call to a function
    /// that pass takes the parameter over for.
    Owned,
    /// The callee keeps the reference the caller hands it past the call: a
    /// container storing an element. The caller funds one reference when the
    /// value is counted, and the container releases it with the element.
    /// Written by lowering on every argument a runtime entry point's
    /// declaration stores ([`crate::runtime_effects::ParamUse::Stores`]).
    Donated,
}

impl ArgMode {
    /// The mode of an argument whose parameter is or is not declared `out`.
    pub fn from_out_flag(is_out: bool) -> Self {
        if is_out {
            ArgMode::Out
        } else {
            ArgMode::Borrowed
        }
    }

    /// Whether the caller hands the callee a reference of its own, which the
    /// callee or the container it stores the value in releases.
    pub fn hands_over_reference(self) -> bool {
        match self {
            ArgMode::Owned | ArgMode::Donated => true,
            ArgMode::Borrowed | ArgMode::Out => false,
        }
    }
}

/// `modes`, with each position the runtime entry point `func` declares laid
/// over it: a stored element [`ArgMode::Donated`], a copy-on-write or append
/// receiver [`ArgMode::Owned`]. `modes` comes back unchanged for any other
/// callee.
///
/// A container keeps an element handed to it donated, so RC insertion funds
/// the reference it keeps; the local the element was read from is still
/// released by whoever owns it, and by the caller once the call returns when
/// it is a temporary that only existed to produce the value.
fn declared_arg_modes(func: &Operand, arg_count: usize, mut modes: Vec<ArgMode>) -> Vec<ArgMode> {
    let Some(effect) = func.called_runtime_effect() else {
        return modes;
    };
    let declared = |position: usize| {
        if effect.stores(position) {
            Some(ArgMode::Donated)
        } else if effect.takes_over(position) {
            Some(ArgMode::Owned)
        } else {
            None
        }
    };
    if (0..arg_count).all(|position| declared(position).is_none()) {
        return modes;
    }
    modes.resize(arg_count.max(modes.len()), ArgMode::Borrowed);
    for (position, mode) in modes.iter_mut().enumerate().take(arg_count) {
        if let Some(declared) = declared(position) {
            *mode = declared;
        }
    }
    modes
}

/// The mode of the argument at `position`, given a call's `arg_modes`.
/// A position past the end of `modes` (including every position of an empty
/// list) is [`ArgMode::Borrowed`].
pub fn arg_mode(modes: &[ArgMode], position: usize) -> ArgMode {
    modes.get(position).copied().unwrap_or(ArgMode::Borrowed)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TerminatorKind {
    /// Jump to the target block.
    Goto { target: BasicBlock },
    /// Switch based on an integer value.
    ///
    /// The `discr` operand is evaluated, and control transfers to the first
    /// target whose discriminant matches the value. If no match is found,
    /// control transfers to `otherwise`.
    SwitchInt {
        /// The operand being discriminated on.
        discr: Operand,
        /// List of (discriminant, target) pairs.
        targets: Vec<(Discriminant, BasicBlock)>,
        /// The fallback target if no discriminant matches.
        otherwise: BasicBlock,
    },
    /// Return from the function.
    Return,
    /// Indicates that the program execution should never reach this point.
    Unreachable,
    /// Function call.
    Call {
        func: Operand,
        args: Vec<Operand>,
        /// How each argument is passed, in `args` order. Empty means every
        /// argument is [`ArgMode::Borrowed`]; read a position through
        /// [`arg_mode`], which answers `Borrowed` past the end.
        arg_modes: Vec<ArgMode>,
        /// Persistent device-buffer handle for each argument, in `args` order:
        /// `Some(id)` when a gpu-resident buffer is threaded into a residency-
        /// specialized callee, `None` otherwise. Empty means an ordinary host
        /// call with no device-handle metadata; when non-empty it must equal
        /// `args.len()`. Validated by [`validate_call_arg_handles`].
        arg_handles: Vec<Option<DeviceHandleId>>,
        /// What the heap-effects analysis found of the call; carried with
        /// the terminator wherever a pass moves or copies it.
        flags: CallFlags,
        destination: Place,
        target: Option<BasicBlock>,
    },
    /// GPU Kernel Launch.
    ///
    /// `args` are the host-side capture operands marshaled into the kernel's
    /// storage buffers (binding 0..N in declaration order). Each buffer binds
    /// read-only or read-write as the kernel's WGSL declares it
    /// ([`crate::mir::Body::storage_binding_read_only`]).
    ///
    /// `scalar_args` are host-side scalar values (int, bool, f32) that are
    /// passed as WGSL uniform values. These are read-only in the kernel.
    /// The runtime packs them into a uniform struct buffer and passes it to
    /// the kernel at binding index `num_buffers + num_bound_uniforms`.
    ///
    /// When `uniform_bound_x`, `uniform_bound_y`, or `uniform_bound_z` is `Some`, the kernel
    /// bounds-check loop limit(s) are exposed as a uniform buffer instead of compile-time
    /// constants. The runtime will write the values to the uniform buffer before dispatch.
    /// For 1D loops, only `uniform_bound_x` is used; for 2D loops, both x and y may be used;
    /// for 3D loops, all three may be used.
    GpuLaunch {
        kernel: Operand,
        grid: Operand,
        block: Operand,
        /// The capture operands and their three parallel per-capture metadata
        /// vectors (device handles, read-only flags, int-narrowing flags),
        /// bundled so the `len`-equality invariant holds by construction. See
        /// [`GpuLaunchArgs`]. Scalar captures and uniform bounds below are
        /// distinct fields and are never folded into these vectors.
        launch_args: GpuLaunchArgs,
        /// Scalar captures (int, bool, f32) passed as WGSL uniform values.
        /// Empty if no scalar captures. Each entry is materialized to a local
        /// and its type is available from the type checker.
        scalar_args: Vec<Operand>,
        /// When present, an i64 operand containing the loop-bound limit value for the x axis.
        /// For 1D loops, this carries the single bound. For 2D loops, this is the width.
        /// For 3D loops, this is the width.
        /// This is lowered to a uniform buffer in the kernel. When `None`, x bounds
        /// are compile-time constants.
        uniform_bound_x: Option<Box<Operand>>,
        /// When present, an i64 operand containing the loop-bound limit value for the y axis.
        /// For 2D loops only; for 3D loops, this is the height.
        /// `None` for 1D loops or literal bounds.
        uniform_bound_y: Option<Box<Operand>>,
        /// When present, an i64 operand containing the loop-bound limit value for the z axis.
        /// For 3D loops only; `None` for 1D/2D loops or literal bounds.
        uniform_bound_z: Option<Box<Operand>>,
        /// When present, an i64 operand carrying the runtime range *start* for the
        /// x axis. The kernel computes its per-thread index as `thread + start`.
        /// `None` when the start is a compile-time literal (baked into the kernel).
        uniform_start_x: Option<Box<Operand>>,
        /// Runtime range start for the y axis (2D/3D loops). `None` for a literal start.
        uniform_start_y: Option<Box<Operand>>,
        /// Runtime range start for the z axis (3D loops). `None` for a literal start.
        uniform_start_z: Option<Box<Operand>>,
        /// The grid as [x, y, z] workgroup counts, when the launch spelled it
        /// as a literal `Dim3`; `None` for a grid computed at run time. A web
        /// bundle dispatches the grid it records, so it reads this.
        literal_grid: Option<[u32; 3]>,
        destination: Place,
        target: Option<BasicBlock>,
    },
    /// Virtual method call dispatched through the receiver's vtable.
    ///
    /// `args[0]` is the receiver (self); its vtable pointer is loaded from
    /// `receiver[0]`. The function pointer is loaded from `vtable[vtable_slot * ptr_size]`
    /// and called with all `args`.
    VirtualCall {
        /// Slot index into the receiver's vtable.
        vtable_slot: usize,
        /// Arguments: args[0] is the receiver, rest are method arguments.
        args: Vec<Operand>,
        /// How each argument is passed, in `args` order. Empty means every
        /// argument is [`ArgMode::Borrowed`]; read a position through
        /// [`arg_mode`], which answers `Borrowed` past the end.
        arg_modes: Vec<ArgMode>,
        /// The type each method argument, `args[1..]`, is passed at: the
        /// called method's parameter at the receiver's type arguments, as the
        /// call site resolved it. `None` where a parameter names a type the
        /// call site could not settle.
        param_types: Vec<Option<crate::ast::types::Type>>,
        destination: Place,
        target: Option<BasicBlock>,
    },
}
