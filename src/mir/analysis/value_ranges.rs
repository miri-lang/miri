// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The values each integer local of a device body may hold at each point,
//! as an inclusive range.
//!
//! A forward dataflow over intervals. A local of an integer type of at most
//! 64 bits is tracked; with nothing known it holds every value of its type
//! ([`IntegerLanes::held`]). A local whose address is taken is never
//! narrowed. What makes a range:
//!
//! - an integer constant, a whole-local copy;
//! - `+`, `-` and `*`, the program's or the wrapping ones, give the exact
//!   result's range when it lies inside the values the device computes the
//!   type in ([`IntegerLanes::computed`]), and the whole type otherwise: on a
//!   device a checked operation that overflows records the fault and goes on
//!   with the wrapped value, so no range here relies on the overflow
//!   stopping the program;
//! - `/` and `%` by a divisor at least 1, and `&` with an operand never
//!   negative;
//! - `min`, `max` and `clamp`, as the device computes them;
//! - an integer cast keeps the range when it fits the target's computed
//!   values;
//! - in a kernel, a thread's index within its workgroup lies below the
//!   workgroup size the kernel declares, and, when the kernel's grid is
//!   fixed at compile time ([`GpuBodyMetadata::grid_size`], the grid the
//!   launch dispatches and lowering already sizes the loop's guards by), a
//!   workgroup's index lies below that grid.
//!
//! A boolean local remembers what its being true or false says of the
//! integers its comparison read ([`Implied`]): `c = a < b` narrows `a` and
//! `b` on each outcome, `&`, `|`, `!` and a copy combine those, and a
//! constant rules one outcome out. A switch on the boolean narrows the
//! ranges along each edge, and an outcome ruled out leaves its edge
//! unreached; so `if 0 <= x and x < n`, which lowers to branches joining
//! into one switch, bounds `x` inside its body.
//!
//! Every write to a local forgets what was known of it, and every remembered
//! outcome naming it. Blocks are visited in reverse postorder until nothing
//! changes; at a block some later block branches back to, a bound that moves
//! goes at once to its type's limit, so a loop settles in two visits.
//!
//! [`GpuBodyMetadata::grid_size`]: crate::mir::GpuBodyMetadata::grid_size

use std::collections::{BTreeMap, HashSet};

use crate::ast::literal::Literal;
use crate::ast::math_intrinsic::MathIntrinsic;
use crate::mir::analysis::traversal::{address_taken, reverse_postorder, successors_of};
use crate::mir::backend::gpu::{integer_lanes, IntegerLanes};
use crate::mir::{
    BackendMetadata, BasicBlockData, BinOp, Body, Discriminant, ExecutionModel, GpuIntrinsic,
    Local, Operand, Rvalue, Statement, StatementKind, Terminator, TerminatorKind, UnOp,
};

/// The integers from `lo` to `hi`, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub lo: i128,
    pub hi: i128,
}

impl Range {
    pub fn new(lo: i128, hi: i128) -> Option<Self> {
        (lo <= hi).then_some(Self { lo, hi })
    }

    fn point(value: i128) -> Self {
        Self {
            lo: value,
            hi: value,
        }
    }

    fn of((lo, hi): (i128, i128)) -> Self {
        Self { lo, hi }
    }

    /// Whether every value of `other` is one of `self`.
    pub fn contains(self, other: Range) -> bool {
        self.lo <= other.lo && other.hi <= self.hi
    }

    fn hull(self, other: Range) -> Range {
        Range {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn meet(self, other: Range) -> Option<Range> {
        Range::new(self.lo.max(other.lo), self.hi.min(other.hi))
    }

    /// The smallest range holding every value of `corners`.
    fn spanning(corners: [Option<i128>; 4]) -> Option<Range> {
        let mut values = corners.into_iter();
        let first = values.next().flatten()?;
        values.try_fold(Range::point(first), |range, value| {
            value.map(|value| range.hull(Range::point(value)))
        })
    }
}

/// The ranges an outcome of a boolean leaves its integers in; `None` when
/// that outcome cannot happen.
type Outcome = Option<Vec<(usize, Range)>>;

/// What each outcome of a boolean local says of the integers it compared.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Implied {
    when_true: Outcome,
    when_false: Outcome,
}

impl Implied {
    const UNKNOWN: Implied = Implied {
        when_true: Some(Vec::new()),
        when_false: Some(Vec::new()),
    };

    fn mentions(&self, local: usize) -> bool {
        [&self.when_true, &self.when_false]
            .into_iter()
            .flatten()
            .any(|ranges| ranges.iter().any(|(named, _)| *named == local))
    }

    fn negated(self) -> Implied {
        Implied {
            when_true: self.when_false,
            when_false: self.when_true,
        }
    }
}

/// What is known at a program point: each tracked local's range, by local
/// index (`None` for a local not tracked), and what the boolean locals
/// imply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    ranges: Vec<Option<Range>>,
    implied: BTreeMap<usize, Implied>,
}

impl Values {
    /// The range of the local `local`, if it is tracked.
    pub fn of(&self, local: Local) -> Option<Range> {
        self.ranges.get(local.0).copied().flatten()
    }

    fn joined(&self, other: &Values) -> Values {
        let ranges = (self.ranges.iter().zip(&other.ranges))
            .map(|(left, right)| Some(left.as_ref()?.hull(*right.as_ref()?)))
            .collect();
        let implied = (self.implied.iter())
            .filter_map(|(local, mine)| {
                let theirs = other.implied.get(local)?;
                let implied = Implied {
                    when_true: joined_outcome(&mine.when_true, &theirs.when_true),
                    when_false: joined_outcome(&mine.when_false, &theirs.when_false),
                };
                Some((*local, implied))
            })
            .collect();
        Values { ranges, implied }
    }

    /// `self` with `outcome` holding; `None` when it cannot.
    fn narrowed(mut self, outcome: &Outcome) -> Option<Values> {
        for (local, range) in outcome.as_ref()? {
            let slot = self.ranges.get_mut(*local)?;
            if let Some(known) = slot {
                *known = known.meet(*range)?;
            }
        }
        Some(self)
    }
}

/// Either side's ranges where the other's outcome cannot happen, else the
/// locals both name, each in the hull of its two ranges.
fn joined_outcome(left: &Outcome, right: &Outcome) -> Outcome {
    let (Some(left), Some(right)) = (left, right) else {
        return left.clone().or_else(|| right.clone());
    };
    Some(
        (left.iter())
            .filter_map(|(local, mine)| {
                let theirs = right.iter().find(|(named, _)| named == local)?;
                Some((*local, mine.hull(theirs.1)))
            })
            .collect(),
    )
}

/// Both outcomes at once: each local named by either, in the meet of its
/// ranges; `None` when one cannot happen or two ranges do not meet.
fn conjoined(left: &Outcome, right: &Outcome) -> Outcome {
    let mut ranges = left.clone()?;
    for (local, range) in right.as_ref()? {
        match ranges.iter_mut().find(|(named, _)| named == local) {
            Some((_, known)) => *known = known.meet(*range)?,
            None => ranges.push((*local, *range)),
        }
    }
    Some(ranges)
}

/// A kernel's workgroup size and, when fixed at compile time, its grid.
#[derive(Debug, Clone, Copy)]
struct Launch {
    workgroup: [u32; 3],
    grid: Option<[u32; 3]>,
}

/// The value ranges of one device body, with what is decided once for it.
pub struct ValueRanges<'a> {
    body: &'a Body,
    lanes: Vec<Option<IntegerLanes>>,
    is_bool: Vec<bool>,
    launch: Option<Launch>,
}

impl<'a> ValueRanges<'a> {
    pub fn of(body: &'a Body) -> Self {
        let pinned = address_taken(body);
        let lanes = (body.local_decls.iter().enumerate())
            .map(|(index, decl)| {
                integer_lanes(&decl.ty.kind).filter(|_| !pinned.contains(&Local(index)))
            })
            .collect();
        let is_bool = (body.local_decls.iter().enumerate())
            .map(|(index, decl)| {
                matches!(decl.ty.kind, crate::ast::types::TypeKind::Boolean)
                    && !pinned.contains(&Local(index))
            })
            .collect();
        Self {
            body,
            lanes,
            is_bool,
            launch: launch_of(body),
        }
    }

    /// What holds on entry to each block; `None` for a block never reached.
    pub fn entries(&self) -> Vec<Option<Values>> {
        let count = self.body.basic_blocks.len();
        let order = reverse_postorder(self.body);
        let mut rank = vec![usize::MAX; count];
        for (position, block) in order.iter().enumerate() {
            rank[*block] = position;
        }
        let mut entries: Vec<Option<Values>> = vec![None; count];
        let mut exits: Vec<Vec<(usize, Option<Values>)>> = vec![Vec::new(); count];
        let predecessors = predecessors(self.body);
        let is_header: Vec<bool> = (0..count)
            .map(|block| (predecessors[block].iter()).any(|pred| rank[*pred] >= rank[block]))
            .collect();
        loop {
            let mut changed = false;
            for &block in &order {
                let incoming = self.incoming(block, &predecessors[block], &exits);
                let next = match (&entries[block], incoming) {
                    (Some(old), Some(new)) if is_header[block] => Some(self.widened(old, &new)),
                    (_, incoming) => incoming,
                };
                if next != entries[block] {
                    entries[block] = next;
                    changed = true;
                }
                exits[block] = match (&entries[block], self.body.basic_blocks.get(block)) {
                    (Some(entry), Some(data)) => self.exits(data, entry.clone()),
                    (None, _) | (_, None) => Vec::new(),
                };
            }
            if !changed {
                return entries;
            }
        }
    }

    /// What every edge into `block` carries, joined; the entry block also
    /// starts with nothing known.
    fn incoming(
        &self,
        block: usize,
        predecessors: &[usize],
        exits: &[Vec<(usize, Option<Values>)>],
    ) -> Option<Values> {
        let start = (block == 0).then(|| self.unknown());
        let carried = (predecessors.iter())
            .flat_map(|pred| exits.get(*pred).into_iter().flatten())
            .filter(|(target, _)| *target == block)
            .filter_map(|(_, values)| values.as_ref());
        start
            .into_iter()
            .chain(carried.cloned())
            .reduce(|joined, values| joined.joined(&values))
    }

    /// `new` joined into `old`, each bound that moved sent to its type's
    /// limit, and nothing remembered of booleans.
    fn widened(&self, old: &Values, new: &Values) -> Values {
        let mut joined = old.joined(new);
        for (local, slot) in joined.ranges.iter_mut().enumerate() {
            let (Some(range), Some(before), Some(lanes)) =
                (slot.as_mut(), old.ranges[local], self.lane(local))
            else {
                continue;
            };
            if range.lo < before.lo {
                range.lo = lanes.held.0;
            }
            if range.hi > before.hi {
                range.hi = lanes.held.1;
            }
        }
        joined.implied.clear();
        joined
    }

    /// Nothing known: every tracked local holds any value of its type.
    fn unknown(&self) -> Values {
        Values {
            ranges: (self.lanes.iter())
                .map(|lanes| lanes.map(|lanes| Range::of(lanes.held)))
                .collect(),
            implied: BTreeMap::new(),
        }
    }

    fn lane(&self, local: usize) -> Option<IntegerLanes> {
        self.lanes.get(local).copied().flatten()
    }

    /// Each successor of `data` with what holds on the edge to it.
    fn exits(&self, data: &BasicBlockData, mut values: Values) -> Vec<(usize, Option<Values>)> {
        for statement in &data.statements {
            self.step(statement, &mut values);
        }
        let Some(terminator) = &data.terminator else {
            return Vec::new();
        };
        for written in terminator.written_places() {
            self.forget(written.local.0, &mut values);
        }
        self.edges(terminator, values)
    }

    fn edges(&self, terminator: &Terminator, values: Values) -> Vec<(usize, Option<Values>)> {
        let TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } = &terminator.kind
        else {
            return (terminator.successors().into_iter())
                .map(|target| (target.0, Some(values.clone())))
                .collect();
        };
        let implied = (discr.bare_local()).and_then(|local| values.implied.get(&local.0).cloned());
        let Some(implied) = implied else {
            return successors_of_switch(targets, otherwise.0, &values);
        };
        let along = |value: Discriminant| {
            if value == Discriminant::bool_true() {
                values.clone().narrowed(&implied.when_true)
            } else if value == Discriminant::bool_false() {
                values.clone().narrowed(&implied.when_false)
            } else {
                None
            }
        };
        let mut edges: Vec<(usize, Option<Values>)> = (targets.iter())
            .map(|(value, target)| (target.0, along(*value)))
            .collect();
        let otherwise_values = match targets.as_slice() {
            [(value, _)] if *value == Discriminant::bool_true() => {
                along(Discriminant::bool_false())
            }
            [(value, _)] if *value == Discriminant::bool_false() => {
                along(Discriminant::bool_true())
            }
            [..] => Some(values.clone()),
        };
        edges.push((otherwise.0, otherwise_values));
        edges
    }

    /// `values` after `statement`.
    pub fn step(&self, statement: &Statement, values: &mut Values) {
        match &statement.kind {
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue) => {
                if place.projection.is_empty() {
                    self.assign(place.local.0, rvalue, values);
                }
            }
            StatementKind::StorageLive(place) | StatementKind::StorageDead(place, _) => {
                self.forget(place.local.0, values);
            }
            StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => {}
        }
    }

    fn assign(&self, dest: usize, rvalue: &Rvalue, values: &mut Values) {
        let range = self.lane(dest).and_then(|lanes| {
            let range = self.evaluate(rvalue, lanes, values)?;
            Range::of(lanes.held).contains(range).then_some(range)
        });
        let implied = (self.is_bool.get(dest).copied().unwrap_or(false))
            .then(|| self.implication(rvalue, values))
            .flatten();
        self.forget(dest, values);
        if let (Some(range), Some(slot)) = (range, values.ranges.get_mut(dest)) {
            *slot = Some(range);
        }
        if let Some(implied) = implied {
            values.implied.insert(dest, implied);
        }
    }

    /// `values` once `local` may hold anything: its range is its type's, and
    /// every outcome naming it, and its own, is forgotten.
    fn forget(&self, local: usize, values: &mut Values) {
        if let (Some(slot), Some(lanes)) = (values.ranges.get_mut(local), self.lane(local)) {
            *slot = Some(Range::of(lanes.held));
        }
        values.implied.remove(&local);
        values.implied.retain(|_, implied| !implied.mentions(local));
    }

    /// The range of `operand` in `values`: an integer constant's value or a
    /// tracked whole local's range.
    pub fn range(&self, operand: &Operand, values: &Values) -> Option<Range> {
        if let Operand::Constant(constant) = operand {
            let Literal::Integer(value) = &constant.literal else {
                return None;
            };
            return value.as_i128().map(Range::point);
        }
        values.of(operand.bare_local()?)
    }

    /// The exact result of the program's `op` on two operands, when the
    /// device computes it without leaving `lanes` — the result a checked
    /// operation would never fault on.
    pub fn fitting(
        &self,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        lanes: IntegerLanes,
        values: &Values,
    ) -> Option<Range> {
        let exact = arithmetic(op, self.range(lhs, values)?, self.range(rhs, values)?)?;
        Range::of(lanes.computed).contains(exact).then_some(exact)
    }

    fn evaluate(&self, rvalue: &Rvalue, lanes: IntegerLanes, values: &Values) -> Option<Range> {
        match rvalue {
            Rvalue::Use(operand) => self.range(operand, values),
            Rvalue::BinaryOp(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), lhs, rhs) => {
                self.fitting(*op, lhs, rhs, lanes, values)
            }
            Rvalue::BinaryOp(op, lhs, rhs) => {
                arithmetic(*op, self.range(lhs, values)?, self.range(rhs, values)?)
            }
            Rvalue::MathIntrinsic(intrinsic, args) => {
                self.intrinsic(*intrinsic, args, lanes, values)
            }
            Rvalue::Cast(operand, _) => {
                let range = self.range(operand, values)?;
                Range::of(lanes.computed).contains(range).then_some(range)
            }
            Rvalue::GpuIntrinsic(intrinsic) => {
                self.launch.and_then(|launch| launch.range(intrinsic))
            }
            Rvalue::UnaryOp(..)
            | Rvalue::Ref(_)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::Aggregate(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => None,
        }
    }

    fn intrinsic(
        &self,
        intrinsic: MathIntrinsic,
        args: &[Operand],
        lanes: IntegerLanes,
        values: &Values,
    ) -> Option<Range> {
        let ranges: Vec<Range> = (args.iter())
            .map(|arg| self.range(arg, values))
            .collect::<Option<_>>()?;
        let wrapping = |op: BinOp| match ranges.as_slice() {
            [lhs, rhs] => arithmetic(op, *lhs, *rhs)
                .filter(|exact| Range::of(lanes.computed).contains(*exact)),
            [..] => None,
        };
        let pair = |combine: fn(Range, Range) -> Range| match ranges.as_slice() {
            [lhs, rhs] => Some(combine(*lhs, *rhs)),
            [..] => None,
        };
        match intrinsic {
            MathIntrinsic::WrappingAdd | MathIntrinsic::FittingAdd => wrapping(BinOp::Add),
            MathIntrinsic::WrappingSub | MathIntrinsic::FittingSub => wrapping(BinOp::Sub),
            MathIntrinsic::WrappingMul | MathIntrinsic::FittingMul => wrapping(BinOp::Mul),
            MathIntrinsic::Min => pair(smaller),
            MathIntrinsic::Max => pair(larger),
            // WGSL defines an integer `clamp` as `min(max(e, low), high)`, but
            // a backend may emit its target's own `clamp`, which leaves bounds
            // that cross undefined. Narrow only when they cannot cross; else
            // the result is one of the three operands.
            MathIntrinsic::Clamp => match ranges.as_slice() {
                [value, low, high] if low.hi <= high.lo => {
                    Some(smaller(larger(*value, *low), *high))
                }
                [value, low, high] => Some(value.hull(*low).hull(*high)),
                [..] => None,
            },
            MathIntrinsic::Abs
            | MathIntrinsic::Pow
            | MathIntrinsic::Sqrt
            | MathIntrinsic::Floor
            | MathIntrinsic::Ceil
            | MathIntrinsic::Round
            | MathIntrinsic::Sin
            | MathIntrinsic::Cos
            | MathIntrinsic::Tan
            | MathIntrinsic::Ln
            | MathIntrinsic::Exp
            | MathIntrinsic::Tanh
            | MathIntrinsic::Exp2
            | MathIntrinsic::Log2
            | MathIntrinsic::Atan2
            | MathIntrinsic::Fract
            | MathIntrinsic::Mix
            | MathIntrinsic::Smoothstep
            | MathIntrinsic::Step
            | MathIntrinsic::Sign
            | MathIntrinsic::VecDot
            | MathIntrinsic::VecLength
            | MathIntrinsic::VecNormalize
            | MathIntrinsic::VecCross
            | MathIntrinsic::VecReflect
            | MathIntrinsic::VecMix
            | MathIntrinsic::VecFloor
            | MathIntrinsic::VecCeil
            | MathIntrinsic::VecFract
            | MathIntrinsic::VecSqrt
            | MathIntrinsic::VecAbs
            | MathIntrinsic::VecMin
            | MathIntrinsic::VecMax
            | MathIntrinsic::VecClamp => None,
        }
    }

    /// What each outcome of the boolean `rvalue` says of the integers it
    /// reads.
    fn implication(&self, rvalue: &Rvalue, values: &Values) -> Option<Implied> {
        let implied_by = |operand: &Operand| match operand {
            Operand::Constant(constant) => match constant.literal {
                Literal::Boolean(value) => Some(Implied {
                    when_true: value.then(Vec::new),
                    when_false: (!value).then(Vec::new),
                }),
                Literal::Integer(_)
                | Literal::Float(_)
                | Literal::String(_)
                | Literal::Identifier(_)
                | Literal::Regex(_)
                | Literal::None => None,
            },
            Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => {
                values.implied.get(&operand.bare_local()?.0).cloned()
            }
        };
        let either = |operand: &Operand| implied_by(operand).unwrap_or(Implied::UNKNOWN);
        match rvalue {
            Rvalue::Use(operand) => implied_by(operand),
            Rvalue::UnaryOp(UnOp::Not, operand) => implied_by(operand).map(Implied::negated),
            Rvalue::BinaryOp(BinOp::BitAnd, lhs, rhs) => Some(Implied {
                when_true: conjoined(&either(lhs).when_true, &either(rhs).when_true),
                when_false: Some(Vec::new()),
            }),
            Rvalue::BinaryOp(BinOp::BitOr, lhs, rhs) => Some(Implied {
                when_true: Some(Vec::new()),
                when_false: conjoined(&either(lhs).when_false, &either(rhs).when_false),
            }),
            Rvalue::BinaryOp(op, lhs, rhs) => self.comparison(*op, lhs, rhs, values),
            Rvalue::UnaryOp(..)
            | Rvalue::Ref(_)
            | Rvalue::Cast(..)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::GpuIntrinsic(_)
            | Rvalue::MathIntrinsic(..)
            | Rvalue::Aggregate(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => None,
        }
    }

    /// What `lhs op rhs`, an ordering or an equality, says of each operand
    /// that is a tracked local on either outcome.
    fn comparison(
        &self,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        values: &Values,
    ) -> Option<Implied> {
        let (a, b) = (self.range(lhs, values)?, self.range(rhs, values)?);
        let ordered = |below: Range, above: Range, margin: i128, swapped: bool| {
            let cap = above
                .hi
                .checked_sub(margin)
                .map_or(below.hi, |cap| below.hi.min(cap));
            let floor = below
                .lo
                .checked_add(margin)
                .map_or(above.lo, |floor| above.lo.max(floor));
            let low = Range::new(below.lo, cap);
            let high = Range::new(floor, above.hi);
            let (left, right) = if swapped { (high, low) } else { (low, high) };
            self.outcome(lhs, left, rhs, right)
        };
        let equal = || {
            let both = a.meet(b);
            self.outcome(lhs, both, rhs, both)
        };
        let (when_true, when_false) = match op {
            BinOp::Lt => (ordered(a, b, 1, false), ordered(b, a, 0, true)),
            BinOp::Le => (ordered(a, b, 0, false), ordered(b, a, 1, true)),
            BinOp::Gt => (ordered(b, a, 1, true), ordered(a, b, 0, false)),
            BinOp::Ge => (ordered(b, a, 0, true), ordered(a, b, 1, false)),
            BinOp::Eq => (equal(), Some(Vec::new())),
            BinOp::Ne => (Some(Vec::new()), equal()),
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Offset => return None,
        };
        Some(Implied {
            when_true,
            when_false,
        })
    }

    /// The outcome leaving `lhs` in `left` and `rhs` in `right`, each named
    /// when it is a tracked local; `None` when either range is empty.
    fn outcome(
        &self,
        lhs: &Operand,
        left: Option<Range>,
        rhs: &Operand,
        right: Option<Range>,
    ) -> Outcome {
        let (left, right) = (left?, right?);
        let named = [(lhs, left), (rhs, right)]
            .into_iter()
            .filter_map(|(operand, range)| {
                let local = operand.bare_local()?.0;
                self.lane(local).map(|_| (local, range))
            });
        let mut ranges: Vec<(usize, Range)> = Vec::new();
        for (local, range) in named {
            match ranges.iter_mut().find(|(seen, _)| *seen == local) {
                Some((_, known)) => *known = known.meet(range)?,
                None => ranges.push((local, range)),
            }
        }
        Some(ranges)
    }
}

impl Launch {
    /// The values `intrinsic` reads in a kernel launched so.
    fn range(self, intrinsic: &GpuIntrinsic) -> Option<Range> {
        let below = |extent: u32| Range::new(0, i128::from(extent) - 1);
        match intrinsic {
            GpuIntrinsic::ThreadIdx(dim) => below(self.workgroup[*dim as usize]),
            GpuIntrinsic::BlockDim(dim) => Some(Range::point(self.workgroup[*dim as usize].into())),
            GpuIntrinsic::BlockIdx(dim) => below(self.grid?[*dim as usize]),
            // The web driver dispatches at least one workgroup on each axis.
            GpuIntrinsic::GridDim(dim) => {
                Some(Range::point(self.grid?[*dim as usize].max(1).into()))
            }
            GpuIntrinsic::GlobalIdx(_)
            | GpuIntrinsic::SyncThreads
            | GpuIntrinsic::WarpSize
            | GpuIntrinsic::LaneId
            | GpuIntrinsic::ShuffleDown(..) => None,
        }
    }
}

/// The workgroup size and fixed grid of a kernel body; `None` for any
/// other body, which any kernel may call.
fn launch_of(body: &Body) -> Option<Launch> {
    if body.execution_model != ExecutionModel::GpuKernel {
        return None;
    }
    let Some(BackendMetadata::Gpu(metadata)) = &body.backend_metadata else {
        return None;
    };
    Some(Launch {
        workgroup: metadata.workgroup_size?,
        grid: metadata.grid_size,
    })
}

/// Every edge of a switch on a value nothing is known of, carrying `values`.
fn successors_of_switch(
    targets: &[(Discriminant, crate::mir::BasicBlock)],
    otherwise: usize,
    values: &Values,
) -> Vec<(usize, Option<Values>)> {
    (targets.iter().map(|(_, target)| target.0))
        .chain(std::iter::once(otherwise))
        .map(|target| (target, Some(values.clone())))
        .collect()
}

/// The blocks branching to each block.
fn predecessors(body: &Body) -> Vec<Vec<usize>> {
    let mut into = vec![Vec::new(); body.basic_blocks.len()];
    for block in 0..body.basic_blocks.len() {
        let mut seen = HashSet::new();
        for successor in successors_of(body, block) {
            if seen.insert(successor) {
                if let Some(list) = into.get_mut(successor) {
                    list.push(block);
                }
            }
        }
    }
    into
}

/// The range of `min(a, b)` over `a` in `left` and `b` in `right`.
fn smaller(left: Range, right: Range) -> Range {
    Range {
        lo: left.lo.min(right.lo),
        hi: left.hi.min(right.hi),
    }
}

/// The range of `max(a, b)` over `a` in `left` and `b` in `right`.
fn larger(left: Range, right: Range) -> Range {
    Range {
        lo: left.lo.max(right.lo),
        hi: left.hi.max(right.hi),
    }
}

/// The exact values `a op b` takes for `a` in `lhs` and `b` in `rhs`, as
/// mathematical integers: `+`, `-` and `*`; `/` and `%` truncating, by a
/// divisor at least 1; `&` with an operand never negative. `None` for any
/// other operator or operands.
pub fn arithmetic(op: BinOp, lhs: Range, rhs: Range) -> Option<Range> {
    match op {
        BinOp::Add => Range::new(lhs.lo.checked_add(rhs.lo)?, lhs.hi.checked_add(rhs.hi)?),
        BinOp::Sub => Range::new(lhs.lo.checked_sub(rhs.hi)?, lhs.hi.checked_sub(rhs.lo)?),
        BinOp::Mul => Range::spanning([
            lhs.lo.checked_mul(rhs.lo),
            lhs.lo.checked_mul(rhs.hi),
            lhs.hi.checked_mul(rhs.lo),
            lhs.hi.checked_mul(rhs.hi),
        ]),
        BinOp::Div if rhs.lo >= 1 => Range::spanning([
            Some(lhs.lo / rhs.lo),
            Some(lhs.lo / rhs.hi),
            Some(lhs.hi / rhs.lo),
            Some(lhs.hi / rhs.hi),
        ]),
        BinOp::Rem if rhs.lo >= 1 => {
            let most = rhs.hi - 1;
            let low = if lhs.lo >= 0 { 0 } else { lhs.lo.max(-most) };
            let high = if lhs.hi <= 0 { 0 } else { lhs.hi.min(most) };
            Range::new(low, high)
        }
        BinOp::BitAnd => match (lhs.lo >= 0, rhs.lo >= 0) {
            (true, true) => Range::new(0, lhs.hi.min(rhs.hi)),
            (true, false) => Range::new(0, lhs.hi),
            (false, true) => Range::new(0, rhs.hi),
            (false, false) => None,
        },
        BinOp::Div
        | BinOp::Rem
        | BinOp::BitXor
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

#[cfg(test)]
mod tests {
    use super::*;

    fn range(lo: i128, hi: i128) -> Range {
        Range { lo, hi }
    }

    #[test]
    fn test_a_remainder_of_a_value_never_negative_stays_below_its_divisor() {
        let rem = arithmetic(BinOp::Rem, range(0, 1000), range(4, 4));
        assert_eq!(rem, Some(range(0, 3)));
    }

    #[test]
    fn test_a_remainder_of_a_value_that_may_be_negative_takes_its_sign() {
        let rem = arithmetic(BinOp::Rem, range(-9, 2), range(4, 4));
        assert_eq!(rem, Some(range(-3, 2)));
    }

    #[test]
    fn test_a_remainder_by_a_divisor_that_may_be_zero_is_unknown() {
        assert_eq!(arithmetic(BinOp::Rem, range(0, 9), range(0, 4)), None);
    }

    #[test]
    fn test_a_product_spans_the_products_of_its_corners() {
        let product = arithmetic(BinOp::Mul, range(-2, 3), range(-5, 4));
        assert_eq!(product, Some(range(-15, 12)));
    }

    #[test]
    fn test_a_quotient_truncates_toward_zero() {
        let quotient = arithmetic(BinOp::Div, range(-7, 9), range(2, 4));
        assert_eq!(quotient, Some(range(-3, 4)));
    }

    #[test]
    fn test_a_mask_with_an_operand_never_negative_is_never_negative() {
        let masked = arithmetic(BinOp::BitAnd, range(i128::from(i32::MIN), -1), range(0, 7));
        assert_eq!(masked, Some(range(0, 7)));
    }

    #[test]
    fn test_a_mask_of_two_values_that_may_be_negative_is_unknown() {
        assert_eq!(arithmetic(BinOp::BitAnd, range(-1, 1), range(-1, 1)), None);
    }
}
