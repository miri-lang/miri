// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checked integer arithmetic and indexing in WGSL.
//!
//! WGSL's integer `+`, `-`, `*` and unary `-` wrap, its `MIN / -1` and
//! `MIN % -1` quietly yield `MIN` and `0`, its `/` and `%` by zero yield the
//! dividend and `0`, and an index outside a buffer reads or writes some other
//! element or none. A kernel's integer arithmetic, and each index nothing
//! proved in range, is instead spelled as a call to a module-scope helper that
//! computes a defined result and, when the host would have stopped the
//! program, sets the bit [`GpuFault`] names for the kind in its thread's
//! private word, [`THREAD_FAULTS`]. Each way out of an entry point then adds
//! that word to the module's sticky fault word, [`FAULT_WORD`], with one
//! atomic write, and only when the thread recorded a fault
//! ([`fault_report`]); a thread that faults nowhere never touches the shared
//! word. The host reads the word whenever device data reaches it and stops
//! the program with every kind it records.
//!
//! A fault therefore reaches the shared word when its thread ends, not when
//! it happens. The host looks only once a launch has finished, so this moves
//! no report but one: a thread that faults and then runs on without end, in
//! a loop that never terminates, reports its fault only when, and if, it
//! ends.
//!
//! A helper records a fault and returns; it never returns early, so a call to
//! it leaves the caller's control flow uniform and a barrier after it valid.
//!
//! Every integer computes in a 32-bit lane, so `int`, `i32`, `i64` and their
//! unsigned partners are judged at 32 bits, and `i8`, `i16`, `u8` and `u16`
//! at their own widths: their 32-bit result is exact, so it overflowed exactly
//! when it differs from its low bits re-extended.
//!
//! A float converted to an integer goes through a helper as well, because
//! WGSL's own conversion saturates at the largest float below the 32-bit
//! bound and leaves NaN unspecified. The helper saturates as the host does, at
//! the target's own width; only a target held in a lane narrower than the
//! host's (`int`, `i64`, `u64`) can be given a value it cannot hold, and only
//! that helper records a fault.
//!
//! WGSL has no literal for infinity, and a constant expression that gives one
//! is a shader the device refuses. A float constant that is infinite (`INF`,
//! or `1.0e300 as f32` narrowed where it is written) calls a helper that joins
//! infinity's bits with a word only the running kernel knows is zero, so no
//! shader compiler can treat it as a constant: neither refuse it, nor fold
//! arithmetic on it where it assumes no infinity occurs.
//!
//! The smallest `i32` a built-in function takes is read the same way. Its
//! literal, `-2147483648`, negates `2147483648`, which fits no 32-bit `int`,
//! so a shader compiler that writes the literal into its target as it reads
//! may make it a wider type there: WebKit makes it a Metal `long`, and a
//! built-in given an `int` and a `long` matches no overload.

use crate::abi::gpu_fault::GpuFault;
use crate::ast::gpu_wire::{
    buffer_element_wire, device_component, device_scalar, device_vector, sub_lane_bits,
    DeviceComponent, DeviceScalar,
};
use crate::ast::literal::Literal;
use crate::ast::types::TypeKind;
use crate::codegen::wgsl::types::WgslScalar;
use crate::mir::{BinOp, Operand};
use std::collections::BTreeSet;

/// The module-scope variable a checked helper records a fault in. The host
/// recognises a kernel that may fault by this name and binds the word at
/// group 1, binding 0.
pub(super) const FAULT_WORD: &str = "miri_fault";

/// The declaration of [`FAULT_WORD`], emitted only by a module that calls a
/// checked helper.
const FAULT_DECLARATION: &str =
    "@group(1) @binding(0) var<storage, read_write> miri_fault: atomic<u32>;";

/// The per-thread word a checked helper records a fault in, which each way
/// out of an entry point adds to [`FAULT_WORD`]. Its name begins with `_`,
/// which no source name keeps.
const THREAD_FAULTS: &str = "_thread_faults";

/// The workgroup word the infinity helper joins with infinity's bits, which
/// WGSL zeroes. Its name begins with `_`, which no source name keeps.
const INFINITY_MASK: &str = "_float_infinity_mask";

/// The workgroup word the smallest-`i32` helper joins with that value's bits,
/// as [`INFINITY_MASK`] is joined with infinity's.
const SMALLEST_I32_MASK: &str = "_smallest_int_mask";

/// The statement a helper runs to record `fault` in its thread's word.
fn raise(fault: GpuFault) -> String {
    format!("{THREAD_FAULTS} |= {}u;", fault.bit())
}

/// The statement an entry point runs on each way out of a module that may
/// fault: it adds the faults its thread recorded to the fault word, and
/// writes nothing when there are none.
pub(super) fn fault_report() -> String {
    format!("if ({THREAD_FAULTS} != 0u) {{ atomicOr(&{FAULT_WORD}, {THREAD_FAULTS}); }}")
}

/// Whether a module calling `helpers` may fault, and so declares the fault
/// words and reports its faults on each way out of an entry point.
pub(super) fn may_fault(helpers: &BTreeSet<CheckedHelper>) -> bool {
    helpers.iter().any(|helper| helper.may_fault())
}

/// An integer operation that can overflow its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CheckedArith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Neg,
    /// The magnitude of a signed value, whose minimum has none at its width.
    Abs,
}

impl CheckedArith {
    /// The checked counterpart of a binary operator, or `None` for an
    /// operator whose result always fits (comparisons, bitwise, shifts).
    pub(super) fn of_binop(op: BinOp) -> Option<Self> {
        match op {
            BinOp::Add => Some(Self::Add),
            BinOp::Sub => Some(Self::Sub),
            BinOp::Mul => Some(Self::Mul),
            BinOp::Div => Some(Self::Div),
            BinOp::Rem => Some(Self::Rem),
            BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Eq
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Ne
            | BinOp::Ge
            | BinOp::Gt
            | BinOp::Offset => None,
        }
    }

    /// Whether this operation with `divisor` on its right always fits and
    /// never divides by zero: a quotient or remainder by a constant other
    /// than `0` and `-1`.
    pub(super) fn always_fits_with_divisor(self, divisor: &Operand) -> bool {
        self.zero_divisor_fault().is_some()
            && matches!(
                divisor,
                Operand::Constant(constant)
                    if matches!(&constant.literal, Literal::Integer(value)
                        if value.as_i128().is_some_and(|value| value != -1 && value != 0))
            )
    }

    /// The fault a zero divisor of this operation records, or `None` for an
    /// operation that takes no divisor.
    fn zero_divisor_fault(self) -> Option<GpuFault> {
        match self {
            Self::Div => Some(GpuFault::DivisionByZero),
            Self::Rem => Some(GpuFault::RemainderByZero),
            Self::Add | Self::Sub | Self::Mul | Self::Neg | Self::Abs => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
            Self::Rem => "rem",
            Self::Neg => "neg",
            Self::Abs => "abs",
        }
    }
}

/// The integer width a device value is judged at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum IntLane {
    I8,
    I16,
    I32,
    U8,
    U16,
    U32,
}

impl IntLane {
    /// The lane an integer of `kind` computes in on the device, or `None` for
    /// a kind that is not a device integer.
    pub(super) fn of(kind: &TypeKind) -> Option<Self> {
        match (device_scalar(kind)?, sub_lane_bits(kind)) {
            (DeviceScalar::I32, None) => Some(Self::I32),
            (DeviceScalar::I32, Some(8)) => Some(Self::I8),
            (DeviceScalar::I32, Some(16)) => Some(Self::I16),
            (DeviceScalar::U32, None) => Some(Self::U32),
            (DeviceScalar::U32, Some(8)) => Some(Self::U8),
            (DeviceScalar::U32, Some(16)) => Some(Self::U16),
            (DeviceScalar::I32 | DeviceScalar::U32, Some(_))
            | (DeviceScalar::F16 | DeviceScalar::F32 | DeviceScalar::F64, _) => None,
        }
    }

    /// The lane a vector `component` is held in: a vector holds only 32-bit
    /// components. `None` for a component that is no integer.
    pub(super) fn of_component(component: DeviceComponent) -> Option<Self> {
        match component {
            DeviceComponent::Number(DeviceScalar::I32) => Some(Self::I32),
            DeviceComponent::Number(DeviceScalar::U32) => Some(Self::U32),
            DeviceComponent::Number(DeviceScalar::F16 | DeviceScalar::F32 | DeviceScalar::F64)
            | DeviceComponent::Bool => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
        }
    }

    fn is_signed(self) -> bool {
        match self {
            Self::I8 | Self::I16 | Self::I32 => true,
            Self::U8 | Self::U16 | Self::U32 => false,
        }
    }

    /// The WGSL type of the 32-bit lane.
    fn wgsl_type(self) -> &'static str {
        if self.is_signed() {
            "i32"
        } else {
            "u32"
        }
    }

    /// The width of a lane narrower than 32 bits, or `None` for a full lane.
    fn narrow_bits(self) -> Option<u32> {
        match self {
            Self::I8 | Self::U8 => Some(8),
            Self::I16 | Self::U16 => Some(16),
            Self::I32 | Self::U32 => None,
        }
    }

    /// Zero in the lane's type, as a WGSL expression.
    fn zero(self) -> &'static str {
        if self.is_signed() {
            "0"
        } else {
            "0u"
        }
    }

    /// The lane an index of this lane's type is checked in.
    fn index_lane(self) -> IndexLane {
        if self.is_signed() {
            IndexLane::I32
        } else {
            IndexLane::U32
        }
    }

    /// The smallest value of the lane's type, as a WGSL expression: an
    /// operand of a comparison only, never of a built-in function, where a
    /// shader compiler may read the `i32` one as a wider type (see
    /// [`FloatCast::source`]).
    fn min_value(self) -> &'static str {
        match self {
            Self::I8 => "-128",
            Self::I16 => "-32768",
            Self::I32 => "-2147483648",
            Self::U8 | Self::U16 | Self::U32 => "0u",
        }
    }

    /// The largest value of the lane's type, as a WGSL expression.
    fn max_value(self) -> &'static str {
        match self {
            Self::I8 => "127",
            Self::I16 => "32767",
            Self::I32 => "2147483647",
            Self::U8 => "255u",
            Self::U16 => "65535u",
            Self::U32 => "4294967295u",
        }
    }

    /// The smallest value of the lane's type and the first integer past its
    /// largest, as floats: powers of two, which every float width holds
    /// exactly, so a truncated float lies in the type exactly when it is at
    /// least the first and below the second.
    fn float_bounds(self) -> (f64, f64) {
        let bits = self.narrow_bits().unwrap_or(32);
        let half = f64::from(bits - 1).exp2();
        if self.is_signed() {
            (-half, half)
        } else {
            (0.0, 2.0 * half)
        }
    }
}

/// A float scalar a device value is held in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FloatLane {
    F16,
    F32,
    F64,
}

impl FloatLane {
    /// The float lane of `scalar`, or `None` for an integer one.
    pub(super) fn of(scalar: DeviceScalar) -> Option<Self> {
        match scalar {
            DeviceScalar::F16 => Some(Self::F16),
            DeviceScalar::F32 => Some(Self::F32),
            DeviceScalar::F64 => Some(Self::F64),
            DeviceScalar::I32 | DeviceScalar::U32 => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// The value `a` of this lane, truncated toward zero in the width the
    /// helper compares in: an `f16` is widened to `f32` first, exactly, since
    /// the bounds of a 32-bit integer lie past `f16`'s range.
    fn truncated(self) -> &'static str {
        match self {
            Self::F16 => "trunc(f32(a))",
            Self::F32 | Self::F64 => "trunc(a)",
        }
    }

    /// The test that `a` is NaN. An `f16` or `f32` one is read from its bits,
    /// so a shader compiler that assumes no NaN, as Metal's fast math does,
    /// cannot fold the test away; WGSL has no bit view of an `f64`.
    fn nan_test(self) -> &'static str {
        match self {
            Self::F16 => "(bitcast<u32>(f32(a)) & 2147483647u) > 2139095040u",
            Self::F32 => "(bitcast<u32>(a) & 2147483647u) > 2139095040u",
            Self::F64 => "a != a",
        }
    }

    /// `value` as a literal of the width the helper compares in.
    fn literal(self, value: f64) -> String {
        match self {
            Self::F16 | Self::F32 => format!("{value:?}"),
            Self::F64 => format!("{value:?}lf"),
        }
    }
}

/// The conversion of a float to an integer: from `from` to a value held in
/// `to`, and whether the target holds more than `to` does, so a value past
/// `to` records the overflow fault rather than saturating there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FloatCast {
    from: FloatLane,
    to: IntLane,
    past_lane_faults: bool,
}

impl FloatCast {
    /// The target's part of the helper's name: the lane, or the 64-bit type
    /// held in it.
    fn target_name(self) -> &'static str {
        match (self.past_lane_faults, self.to.is_signed()) {
            (true, true) => "i64",
            (true, false) => "u64",
            (false, _) => self.to.name(),
        }
    }

    /// The definition of the helper `name`. It truncates, then returns the
    /// lane's bound for a value past either end and `0` for NaN, as the host's
    /// saturating conversion does. Only where the target holds more than the
    /// lane does a value past the lane, which the host would keep, record the
    /// fault.
    ///
    /// The lower bound is a power of two, so the float holds it exactly: the
    /// value is raised to it before WGSL converts, and the conversion gives
    /// the bound itself. Choosing the bound after the conversion instead
    /// would pass the smallest `i32` to `select` as a literal, which a shader
    /// compiler may write into its target as a wider type (`2147483648` fits
    /// no 32-bit `int`), and `select` of an `int` and a wider integer matches
    /// no overload there. The upper bound no float of the width may hold, so
    /// it is chosen after the conversion, from a literal every lane holds.
    /// WGSL's own conversion runs on every value, NaN and those past the upper
    /// bound included; WGSL gives each of them some value, which the selects
    /// then replace.
    fn source(self, name: &str) -> String {
        let (from, to) = (self.from, self.to);
        let ty = to.wgsl_type();
        let (low, high) = to.float_bounds();
        let (low, high) = (from.literal(low), from.literal(high));
        let below = format!("t < {low}");
        let above = format!("t >= {high}");
        let fault = if !self.past_lane_faults {
            String::new()
        } else if to.is_signed() {
            guard(
                &format!("!nan && ({below} || {above})"),
                GpuFault::IntegerOverflow,
            )
        } else {
            guard(&format!("!nan && ({above})"), GpuFault::IntegerOverflow)
        };
        format!(
            "fn {name}(a: {}) -> {ty} {{\n    \
             let t = {};\n    \
             let nan = {};\n\
             {fault}    \
             let low = {ty}(max(t, {low}));\n    \
             return select(select(low, {}, {above}), {}, nan);\n}}\n",
            from.name(),
            from.truncated(),
            from.nan_test(),
            to.max_value(),
            to.zero(),
        )
    }
}

/// A full 32-bit integer lane: the lane an index is checked in, and the lane
/// the device holds a 64-bit integer in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum IndexLane {
    I32,
    U32,
}

impl IndexLane {
    fn name(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::U32 => "u32",
        }
    }

    /// The test that index `i` lies in `0..len`. A signed index is compared
    /// as unsigned, where a negative one is at least `2^31`: no buffer a
    /// kernel binds holds that many 32-bit lanes, so it lies past any length.
    fn inside_condition(self) -> &'static str {
        match self {
            Self::I32 => "u32(i) < len",
            Self::U32 => "i < len",
        }
    }

    fn zero(self) -> &'static str {
        match self {
            Self::I32 => "0",
            Self::U32 => "0u",
        }
    }

    /// The lane of the same width and the other signedness.
    fn other(self) -> Self {
        match self {
            Self::I32 => Self::U32,
            Self::U32 => Self::I32,
        }
    }

    /// The test that `a`, a value of the [`other`](Self::other) lane, lies
    /// outside this lane: a `u32` past `i32`'s maximum, or a negative `i32`.
    fn outside_condition(self) -> &'static str {
        match self {
            Self::I32 => "a > 2147483647u",
            Self::U32 => "a < 0",
        }
    }
}

/// A WGSL helper function a kernel calls for one check, or for a value WGSL
/// has no constant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CheckedHelper {
    /// One checked integer operation at one width.
    Arith(ArithHelper),
    /// An index checked against its collection's length.
    Index(IndexLane),
    /// A warp shuffle of one type of value, checked against the lanes of its
    /// subgroup.
    Shuffle(ShuffleValue),
    /// A cast to a 64-bit integer held in this 32-bit lane, from a value of
    /// the other signedness, checked against the lane's range.
    WideCast(IndexLane),
    /// A float converted to an integer, saturating as the host does.
    FloatCast(FloatCast),
    /// Positive infinity, read from its bits.
    Infinity,
    /// The smallest `i32`, read from its bits.
    SmallestI32,
}

impl CheckedHelper {
    /// The helper for `arith` at `lane`, or `None` when the operation can
    /// neither overflow nor fault there: an unsigned magnitude always fits.
    pub(super) fn new(arith: CheckedArith, lane: IntLane) -> Option<Self> {
        let always_fits = arith == CheckedArith::Abs && !lane.is_signed();
        (!always_fits).then_some(Self::Arith(ArithHelper { arith, lane }))
    }

    /// The helper that checks an index computed in `lane`.
    pub(super) fn index(lane: IntLane) -> Self {
        Self::Index(lane.index_lane())
    }

    /// The helper a cast of an integer held in `from` to `target` is checked
    /// through, or `None` when the result always holds its value.
    ///
    /// The host holds an `int`, `i64` or `u64` in 64 bits, where a `u32` of
    /// `2^31` or more keeps its number and a negative value keeps its bits;
    /// the device holds them in a 32-bit lane that cannot. A cast to one of
    /// them from a value of the other signedness is checked, unless every
    /// value of the source fits: a `u8` or `u16`. A cast to 32 bits or
    /// fewer keeps its bits, as on the host, and is not checked.
    pub(super) fn wide_cast(from: IntLane, target: &TypeKind) -> Option<Self> {
        buffer_element_wire(target)?.conversion.checked_range()?;
        let to = IntLane::of(target)?;
        let always_fits = from.is_signed() == to.is_signed()
            || (!from.is_signed() && from.narrow_bits().is_some());
        (!always_fits).then_some(Self::WideCast(to.index_lane()))
    }

    /// The helper a float held in `from` converts to `target` through, or
    /// `None` when `target` is not a device integer.
    ///
    /// Every such cast is converted by a helper: WGSL's own conversion stops
    /// at the largest float below the bound of a 32-bit lane (`2147483520`
    /// for an `i32` from an `f32`, where the host gives `2147483647`) and
    /// gives no defined value for NaN.
    pub(super) fn float_cast(from: FloatLane, target: &TypeKind) -> Option<Self> {
        let to = IntLane::of(target)?;
        let past_lane_faults = buffer_element_wire(target)?
            .conversion
            .checked_range()
            .is_some();
        Some(Self::FloatCast(FloatCast {
            from,
            to,
            past_lane_faults,
        }))
    }

    /// Whether the helper can record a fault, and so needs the fault word.
    fn may_fault(self) -> bool {
        match self {
            Self::Arith(_) | Self::Index(_) | Self::Shuffle(_) | Self::WideCast(_) => true,
            Self::FloatCast(cast) => cast.past_lane_faults,
            Self::Infinity | Self::SmallestI32 => false,
        }
    }

    /// The helper's WGSL name. It begins with `_`, which no source name keeps,
    /// and holds `__`, which no function symbol's spelling holds unprefixed.
    pub(super) fn name(self) -> String {
        match self {
            Self::Arith(helper) => {
                format!("_checked_{}__{}", helper.arith.name(), helper.lane.name())
            }
            Self::Index(lane) => format!("_checked_index__{}", lane.name()),
            Self::Shuffle(value) => format!("_checked_shuffle_down__{}", value.name()),
            Self::WideCast(lane) => {
                format!("_checked_cast__{}_{}", lane.other().name(), lane.name())
            }
            Self::FloatCast(cast) => {
                format!("_checked_cast__{}_{}", cast.from.name(), cast.target_name())
            }
            Self::Infinity => "_float_infinity__f32".to_string(),
            Self::SmallestI32 => "_smallest_int__i32".to_string(),
        }
    }

    /// The helper's WGSL definition.
    fn source(self) -> String {
        match self {
            Self::Arith(helper) => helper.source(&self.name()),
            Self::Index(lane) => index_source(lane, &self.name()),
            Self::Shuffle(value) => shuffle_source(value, &self.name()),
            Self::WideCast(lane) => wide_cast_source(lane, &self.name()),
            Self::FloatCast(cast) => cast.source(&self.name()),
            Self::Infinity => infinity_source(&self.name()),
            Self::SmallestI32 => smallest_i32_source(&self.name()),
        }
    }
}

/// A value a warp shuffle moves between lanes: one scalar, or a vector of
/// `width` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ShuffleValue {
    scalar: WgslScalar,
    width: u8,
}

impl ShuffleValue {
    /// The shuffled value of a device scalar or vector `kind`; `None` for any
    /// other kind.
    pub(super) fn of(kind: &TypeKind) -> Option<Self> {
        if let Some((width, component)) = device_vector(kind) {
            return Some(Self {
                scalar: component.into(),
                width,
            });
        }
        let scalar = device_component(kind)?.into();
        Some(Self { scalar, width: 1 })
    }

    /// The value's part of a helper's name: `f32`, or `vec3f32`.
    fn name(self) -> String {
        match self.width {
            1 => self.scalar.name().to_string(),
            width => format!("vec{width}{}", self.scalar.name()),
        }
    }

    fn wgsl_type(self) -> String {
        match self.width {
            1 => self.scalar.name().to_string(),
            width => format!("vec{width}<{}>", self.scalar.name()),
        }
    }
}

/// The definition of the shuffle `name` of `value`, taking the offset `delta`
/// and the calling lane's index in its subgroup.
///
/// The running lanes are read from a ballot. When a lane `delta` places down
/// is running, the caller gets that lane's value; otherwise its own, so no
/// lane ever reads an unspecified value. A subgroup with no more running lanes
/// than `delta` has no lane any other is `delta` away from: the shuffle would
/// hand every lane its own value back, which is never what a program means,
/// so that records the fault. The shuffle itself runs on every lane, outside
/// any branch, as the subgroup operation requires.
fn shuffle_source(value: ShuffleValue, name: &str) -> String {
    let ty = value.wgsl_type();
    format!(
        "fn {name}(value: {ty}, delta: u32, lane: u32) -> {ty} {{\n    \
         let running = subgroupBallot(true);\n    \
         let lanes = countOneBits(running.x) + countOneBits(running.y) + \
         countOneBits(running.z) + countOneBits(running.w);\n    \
         if (lanes <= delta) {{\n        {}\n    }}\n    \
         let source = lane + delta;\n    \
         let served = source < 128u && \
         extractBits(running[min(source / 32u, 3u)], source % 32u, 1u) == 1u;\n    \
         return select(value, subgroupShuffleDown(value, delta), served);\n}}\n",
        raise(GpuFault::ShufflePastSubgroup),
    )
}

/// The definition of the index check `name` in `lane`: an index below the
/// length is returned as it is; any other records the fault and is replaced
/// by `0`. That stand-in may still lie outside an empty collection, where
/// WGSL's bounds rules keep the access inside the buffer; the program stops
/// at the host's next look either way.
/// The definition of the infinity helper `name`.
///
/// Infinity's bits are joined with a workgroup word. WGSL zeroes workgroup
/// memory before a kernel reads it, so the result is infinity, but the
/// zeroing ends at a barrier, past which no shader compiler can know the word
/// it reads: the value is not a constant it can fold. That matters where the
/// compiler assumes no infinity occurs, as Metal's fast math does: arithmetic
/// on an infinity it can prove is folded to an arbitrary number there (`0.0`
/// for `INF + x`), while one it reads at run time is computed as IEEE says.
fn infinity_source(name: &str) -> String {
    format!(
        "var<workgroup> {INFINITY_MASK}: u32;\n\n\
         fn {name}() -> f32 {{\n    \
         return bitcast<f32>({}u | {INFINITY_MASK});\n}}\n",
        f32::INFINITY.to_bits()
    )
}

/// The definition of the smallest-`i32` helper `name`: the value's bits
/// joined with a workgroup word WGSL zeroes, as [`infinity_source`] reads
/// infinity, so no shader compiler holds the value as a literal it may write
/// into its target as a wider type.
fn smallest_i32_source(name: &str) -> String {
    format!(
        "var<workgroup> {SMALLEST_I32_MASK}: u32;\n\n\
         fn {name}() -> i32 {{\n    \
         return bitcast<i32>({}u | {SMALLEST_I32_MASK});\n}}\n",
        i32::MIN.unsigned_abs()
    )
}

fn index_source(lane: IndexLane, name: &str) -> String {
    let ty = lane.name();
    format!(
        "fn {name}(i: {ty}, len: u32) -> {ty} {{\n    let inside = {};\n    if (!inside) {{\n        {}\n    }}\n    return select({}, i, inside);\n}}\n",
        lane.inside_condition(),
        raise(GpuFault::IndexOutOfBounds),
        lane.zero(),
    )
}

/// The definition of the cast `name` into `lane` from a value of the other
/// signedness: it records the overflow fault when the value lies outside the
/// lane, and returns the value's bits either way.
fn wide_cast_source(lane: IndexLane, name: &str) -> String {
    let (from, to) = (lane.other().name(), lane.name());
    format!(
        "fn {name}(a: {from}) -> {to} {{\n{}    return {to}(a);\n}}\n",
        guard(lane.outside_condition(), GpuFault::IntegerOverflow),
    )
}

/// One checked integer operation at one width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ArithHelper {
    arith: CheckedArith,
    lane: IntLane,
}

impl ArithHelper {
    /// The helper's WGSL definition, named `name`: the plain result, a guard
    /// recording a zero divisor, and one recording a result that does not
    /// fit. WGSL defines both a quotient by zero and `MIN / -1`, so the
    /// result is computed before either guard.
    fn source(self, name: &str) -> String {
        let ty = self.lane.wgsl_type();
        let params = match self.arith {
            CheckedArith::Neg | CheckedArith::Abs => format!("a: {ty}"),
            CheckedArith::Add
            | CheckedArith::Sub
            | CheckedArith::Mul
            | CheckedArith::Div
            | CheckedArith::Rem => format!("a: {ty}, b: {ty}"),
        };
        let zero_divisor = self
            .arith
            .zero_divisor_fault()
            .map(|fault| guard(&format!("b == {}", self.lane.zero()), fault));
        let overflow = self
            .overflow_condition()
            .map(|condition| guard(&condition, GpuFault::IntegerOverflow));
        format!(
            "fn {name}({params}) -> {ty} {{\n    let r = {};\n{}{}    return {};\n}}\n",
            self.result(),
            zero_divisor.unwrap_or_default(),
            overflow.unwrap_or_default(),
            self.returned(),
        )
    }

    /// The plain, possibly overflowed, result.
    fn result(self) -> &'static str {
        match (self.arith, self.lane.is_signed()) {
            (CheckedArith::Add, _) => "a + b",
            (CheckedArith::Sub, _) => "a - b",
            (CheckedArith::Mul, _) => "a * b",
            (CheckedArith::Div, _) => "a / b",
            (CheckedArith::Rem, _) => "a % b",
            (CheckedArith::Neg, true) => "-a",
            (CheckedArith::Neg, false) => "0u - a",
            (CheckedArith::Abs, _) => "abs(a)",
        }
    }

    /// The test that the true result does not fit the lane, or `None` when
    /// it always fits: an unsigned quotient, remainder or magnitude.
    fn overflow_condition(self) -> Option<String> {
        let min = self.lane.min_value();
        let condition = match (self.arith, self.lane.narrow_bits(), self.lane.is_signed()) {
            (CheckedArith::Div | CheckedArith::Rem | CheckedArith::Abs, _, false) => return None,
            (CheckedArith::Div | CheckedArith::Rem, _, true) => {
                format!("a == {min} && b == -1")
            }
            (_, Some(bits), _) => format!("{} != r", narrow_expr("r", bits)),
            (CheckedArith::Add, None, true) => "((a ^ r) & (b ^ r)) < 0".to_string(),
            (CheckedArith::Sub, None, true) => "((a ^ b) & (a ^ r)) < 0".to_string(),
            (CheckedArith::Mul, None, true) => format!(
                "(a == {min} && b == -1) || (b == {min} && a == -1) || (b != 0 && r / b != a)"
            ),
            (CheckedArith::Neg | CheckedArith::Abs, None, true) => format!("a == {min}"),
            (CheckedArith::Add, None, false) => "r < a".to_string(),
            (CheckedArith::Sub, None, false) => "a < b".to_string(),
            (CheckedArith::Mul, None, false) => "b != 0u && r / b != a".to_string(),
            (CheckedArith::Neg, None, false) => "a != 0u".to_string(),
        };
        Some(condition)
    }

    /// What the helper returns: the result, brought back to its own width
    /// when the lane is narrower than 32 bits.
    fn returned(self) -> String {
        match self.lane.narrow_bits() {
            Some(bits) => narrow_expr("r", bits),
            None => "r".to_string(),
        }
    }
}

/// A helper statement recording `fault` when `condition` holds.
fn guard(condition: &str, fault: GpuFault) -> String {
    format!(
        "    if ({condition}) {{\n        {}\n    }}\n",
        raise(fault)
    )
}

/// `expr`, a 32-bit lane value, brought to its low `bits` bits: sign-extended
/// for a signed lane, zero-extended for an unsigned one. `extractBits`, unlike
/// a shift pair, cannot overflow when naga folds it over a constant.
pub(super) fn narrow_expr(expr: &str, bits: u32) -> String {
    format!("extractBits({expr}, 0u, {bits}u)")
}

/// The definition of every helper in `helpers`, sorted by name, after the
/// declarations of the fault word and of the thread's word when one of them
/// can fault; empty when the module
/// calls none. A module whose helpers never fault declares no word, so the
/// host binds and reads none for it. Appended after the kernel code so no
/// line the source map records moves.
pub(super) fn checked_section(helpers: &BTreeSet<CheckedHelper>) -> String {
    let mut named: Vec<(String, CheckedHelper)> = helpers
        .iter()
        .map(|helper| (helper.name(), *helper))
        .collect();
    named.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut section = String::new();
    if may_fault(helpers) {
        section.push_str(FAULT_DECLARATION);
        section.push_str("\n\n");
        section.push_str(&format!("var<private> {THREAD_FAULTS}: u32;\n\n"));
    }
    for (_, helper) in named {
        section.push_str(&helper.source());
        section.push('\n');
    }
    section
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section_of(helpers: impl IntoIterator<Item = CheckedHelper>) -> String {
        checked_section(&helpers.into_iter().collect())
    }

    /// A float cast that saturates at its target's width never faults, so a
    /// module calling only such helpers declares no fault word for the host
    /// to bind and read.
    #[test]
    fn a_section_of_saturating_float_casts_declares_no_fault_word() {
        let casts = [TypeKind::U8, TypeKind::I16, TypeKind::I32, TypeKind::U32]
            .iter()
            .filter_map(|target| CheckedHelper::float_cast(FloatLane::F32, target));
        let section = section_of(casts);
        for target in ["u8", "i16", "i32", "u32"] {
            let definition = format!("fn _checked_cast__f32_{target}(");
            assert!(section.contains(&definition), "{section}");
        }
        assert!(!section.contains(FAULT_DECLARATION), "{section}");
        assert!(!section.contains("atomicOr"), "{section}");
    }

    /// Infinity is read through a word only the running kernel knows is
    /// zero, never written as a constant a shader compiler could fold, and
    /// computing it cannot fault.
    #[test]
    fn a_section_with_infinity_reads_it_through_the_zeroed_workgroup_word() {
        let section = section_of([CheckedHelper::Infinity]);
        assert!(
            section.contains(&format!("var<workgroup> {INFINITY_MASK}: u32;")),
            "{section}"
        );
        assert!(
            section.contains(&format!("bitcast<f32>(2139095040u | {INFINITY_MASK})")),
            "{section}"
        );
        assert!(!section.contains(FAULT_DECLARATION), "{section}");
    }

    /// The smallest `i32` is read through its own zeroed workgroup word, and
    /// computing it cannot fault.
    #[test]
    fn a_section_with_the_smallest_i32_reads_it_through_its_workgroup_word() {
        let section = section_of([CheckedHelper::SmallestI32]);
        assert!(
            section.contains(&format!("var<workgroup> {SMALLEST_I32_MASK}: u32;")),
            "{section}"
        );
        assert!(
            section.contains(&format!(
                "fn _smallest_int__i32() -> i32 {{\n    \
                 return bitcast<i32>(2147483648u | {SMALLEST_I32_MASK});\n}}"
            )),
            "{section}"
        );
        assert!(!section.contains(FAULT_DECLARATION), "{section}");
    }

    /// A cast to a type held in a narrower lane than the host's can fault, so
    /// its module declares the word.
    #[test]
    fn a_section_with_a_wide_float_cast_declares_the_fault_word() {
        for target in [TypeKind::Int, TypeKind::I64, TypeKind::U64] {
            let cast = CheckedHelper::float_cast(FloatLane::F32, &target);
            let section = section_of(cast);
            assert!(section.starts_with(FAULT_DECLARATION), "{section}");
        }
    }

    /// A helper that can fault records it in its thread's word, declared
    /// after the fault word; only an entry point's report writes the shared
    /// word.
    #[test]
    fn a_faulting_helper_records_its_fault_in_the_threads_word() {
        let section = section_of(CheckedHelper::new(CheckedArith::Add, IntLane::I32));
        let declarations = format!("{FAULT_DECLARATION}\n\nvar<private> {THREAD_FAULTS}: u32;\n\n");
        assert!(section.starts_with(&declarations), "{section}");
        assert!(
            section.contains(&format!("{THREAD_FAULTS} |= 1u;")),
            "{section}"
        );
        assert!(!section.contains("atomicOr"), "{section}");
    }

    /// A float cast has a helper only for a device integer target.
    #[test]
    fn a_float_cast_to_a_non_integer_has_no_helper() {
        for target in [TypeKind::F32, TypeKind::Boolean, TypeKind::I128] {
            assert_eq!(CheckedHelper::float_cast(FloatLane::F32, &target), None);
        }
    }
}
