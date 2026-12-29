// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Checks that every index a device body marks [`Bounds::Proven`] lies
//! inside the fixed-size array it indexes, and that every `+`, `-` or `*` it
//! spells as fitting ([`fitting_operator`]) keeps its exact result inside
//! the values the device computes its destination's type in.
//!
//! Code generation emits a proven index without the check that records an
//! index outside the array's declared length, so a mark nothing proves
//! reaches past the end; it emits a fitting operation as the plain operator,
//! so one nothing proves wraps with no fault. The wrapping arithmetic a
//! program or lowering writes means to wrap and is not judged. The check
//! re-derives, from the body alone, the interval each integer local may
//! hold, by a dataflow of its own:
//!
//! - an integer local of at most 64 bits whose address is never taken holds
//!   any value of its type until something narrows it;
//! - a constant or a copy gives its value; `+`, `-` and `*`, checked or
//!   wrapping, give the exact interval only when it lies inside the values
//!   the device computes the type in, since an overflowing device operation
//!   goes on with the wrapped value; `/` and `%` by a divisor at least 1,
//!   `&` with an operand at least 0, `min`, `max`, `clamp`, and an integer
//!   cast whose interval the target computes, give theirs; in a kernel, a
//!   thread's index in its workgroup lies below the declared workgroup size,
//!   and a workgroup's index below a grid fixed at compile time;
//! - a boolean local keeps what each of its outcomes says of the integers
//!   compared into it, through `&`, `|`, `!`, copies and constants, and a
//!   switch on it narrows each edge; an outcome that cannot happen leaves
//!   its edge unreached;
//! - a write forgets its destination and every outcome naming it.
//!
//! Blocks are visited in reverse postorder until nothing changes; at a block
//! a later one branches back to, a bound that moves goes to its type's
//! limit and the boolean outcomes are forgotten.
//!
//! [`Bounds::Proven`]: crate::mir::Bounds::Proven

use std::collections::HashMap;

use super::VerificationViolation;
use crate::ast::literal::Literal;
use crate::ast::math_intrinsic::MathIntrinsic;
use crate::ast::types::TypeKind;
use crate::mir::analysis::traversal::{address_taken, reverse_postorder};
use crate::mir::backend::gpu::{fixed_array_length, integer_lanes, IntegerLanes};
use crate::mir::proven_indexes::proven_indexes;
use crate::mir::{
    fitting_operator, BackendMetadata, BasicBlock, BasicBlockData, BinOp, Body, Discriminant,
    ExecutionModel, GpuIntrinsic, InBounds, Local, Operand, Place, Rvalue, StatementKind,
    Terminator, TerminatorKind, UnOp,
};

type Interval = (i128, i128);

/// The intervals an outcome leaves locals in; `None` when it cannot happen.
type Claim = Option<HashMap<usize, Interval>>;

/// The intervals of the locals narrowed below their type, and the claims of
/// each boolean: `(when true, when false)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Known {
    narrowed: HashMap<usize, Interval>,
    claims: HashMap<usize, (Claim, Claim)>,
}

/// Every proven index of the device body `body` its intervals do not keep
/// inside the fixed-size array it indexes.
pub fn verify_kernel_in_bounds(body: &Body) -> Vec<VerificationViolation> {
    let proofs = proven_indexes(body);
    if proofs.is_empty() {
        return Vec::new();
    }
    let check = Check::of(body);
    let entries = check.entries();
    (proofs.iter())
        .filter_map(|proof| {
            let reason = check.failure(proof, &entries)?;
            Some(VerificationViolation {
                local: proof.collection,
                local_name: proof.collection.to_string(),
                message: format!(
                    "`{}[{}]` at {}[{}] in a device body is recorded in bounds, but {reason}",
                    proof.collection, proof.index, proof.block, proof.position
                ),
            })
        })
        .collect()
}

/// Every `+`, `-` or `*` the device body `body` spells as fitting whose
/// result its intervals do not keep inside the values the device computes
/// it in. A host body runs a fitting operation as the checked operator, so
/// nothing there rests on the proof.
pub fn verify_kernel_fitting(body: &Body) -> Vec<VerificationViolation> {
    let sites = fitting_sites(body);
    if sites.is_empty() || !body.is_gpu() {
        return Vec::new();
    }
    let check = Check::of(body);
    let entries = check.entries();
    (sites.iter())
        .filter_map(|site| {
            let reason = check.unfit(site, &entries)?;
            Some(VerificationViolation {
                local: site.dest.local,
                local_name: site.dest.local.to_string(),
                message: format!(
                    "`{}` into `{}` at {}[{}] in a device body is recorded to fit, but {reason}",
                    site.intrinsic, site.dest, site.block, site.position
                ),
            })
        })
        .collect()
}

/// A statement spelling the checked `op` as fitting: where it stands, the
/// place it writes, the intrinsic and its operands.
struct Fitting<'b> {
    block: BasicBlock,
    position: usize,
    dest: &'b Place,
    intrinsic: MathIntrinsic,
    op: BinOp,
    operands: &'b [Operand],
}

/// Every statement of `body` spelling an operation as fitting.
fn fitting_sites(body: &Body) -> Vec<Fitting<'_>> {
    let statements = (body.basic_blocks.iter().enumerate()).flat_map(|(block, data)| {
        (data.statements.iter().enumerate()).map(move |(position, s)| (block, position, s))
    });
    statements
        .filter_map(|(block, position, statement)| {
            let (StatementKind::Assign(dest, rvalue) | StatementKind::Reassign(dest, rvalue)) =
                &statement.kind
            else {
                return None;
            };
            let Rvalue::MathIntrinsic(intrinsic, operands) = rvalue else {
                return None;
            };
            Some(Fitting {
                block: BasicBlock(block),
                position,
                dest,
                intrinsic: *intrinsic,
                op: fitting_operator(*intrinsic)?,
                operands,
            })
        })
        .collect()
}

struct Check<'a> {
    body: &'a Body,
    lanes: HashMap<usize, IntegerLanes>,
    booleans: Vec<bool>,
    workgroup: Option<[u32; 3]>,
    grid: Option<[u32; 3]>,
}

impl<'a> Check<'a> {
    fn of(body: &'a Body) -> Self {
        let taken = address_taken(body);
        let free = |index: usize| !taken.contains(&Local(index));
        let lanes = (body.local_decls.iter().enumerate())
            .filter(|(index, _)| free(*index))
            .filter_map(|(index, decl)| Some((index, integer_lanes(&decl.ty.kind)?)))
            .collect();
        let booleans = (body.local_decls.iter().enumerate())
            .map(|(index, decl)| free(index) && decl.ty.kind == TypeKind::Boolean)
            .collect();
        let metadata = match &body.backend_metadata {
            Some(BackendMetadata::Gpu(metadata))
                if body.execution_model == ExecutionModel::GpuKernel =>
            {
                Some(metadata)
            }
            Some(BackendMetadata::Gpu(_)) | None => None,
        };
        Self {
            body,
            lanes,
            booleans,
            workgroup: metadata.and_then(|metadata| metadata.workgroup_size),
            grid: metadata.and_then(|metadata| metadata.workgroup_size.and(metadata.grid_size)),
        }
    }

    /// Why `proof` does not hold, if it does not.
    fn failure(&self, proof: &InBounds, entries: &[Option<Known>]) -> Option<String> {
        let length = (self.body.local_decls.get(proof.collection.0))
            .and_then(|decl| fixed_array_length(&decl.ty.kind));
        let Some(length) = length else {
            return Some(format!("`{}` is no fixed-size array", proof.collection));
        };
        let known = match self.known_before(proof.block, proof.position, entries) {
            Ok(known) => known,
            Err(reason) => return Some(reason),
        };
        let (lo, hi) = self.interval(proof.index.0, &known)?;
        (lo < 0 || hi >= length).then(|| {
            format!(
                "`{}` may hold {lo} to {hi}, and `{}` has {length} elements",
                proof.index, proof.collection
            )
        })
    }

    /// Why the fitting operation `site` may leave the values the device
    /// computes its result in, if it may.
    fn unfit(&self, site: &Fitting<'_>, entries: &[Option<Known>]) -> Option<String> {
        let decl = (site.dest.projection.is_empty())
            .then(|| self.body.local_decls.get(site.dest.local.0))
            .flatten();
        let Some((decl, lanes)) = decl.and_then(|d| Some((d, integer_lanes(&d.ty.kind)?))) else {
            return Some(format!("`{}` is no integer local", site.dest));
        };
        let known = match self.known_before(site.block, site.position, entries) {
            Ok(known) => known,
            Err(reason) => return Some(reason),
        };
        let [lhs, rhs] = site.operands else {
            return Some("it takes no two operands".to_string());
        };
        let bounded = |operand: &Operand| self.operand(operand, &known);
        let (Some(a), Some(b)) = (bounded(lhs), bounded(rhs)) else {
            return Some("an operand holds a value no interval bounds".to_string());
        };
        let Some((lo, hi)) = exact(site.op, a, b) else {
            return Some("its result is unbounded".to_string());
        };
        let (least, greatest) = lanes.computed;
        (lo < least || hi > greatest).then(|| {
            format!(
                "its result may be {lo} to {hi}, and the device computes `{}` in {least} to {greatest}",
                decl.ty
            )
        })
    }

    /// What holds just before the statement at `position` of `block`, or why
    /// nothing does.
    fn known_before(
        &self,
        block: BasicBlock,
        position: usize,
        entries: &[Option<Known>],
    ) -> Result<Known, String> {
        let (Some(Some(mut known)), Some(data)) = (
            entries.get(block.0).cloned(),
            self.body.basic_blocks.get(block.0),
        ) else {
            return Err("its block is never reached".to_string());
        };
        for statement in data.statements.iter().take(position) {
            self.statement(&statement.kind, &mut known);
        }
        Ok(known)
    }

    /// The interval of the tracked local `local`; `None` for one not tracked.
    fn interval(&self, local: usize, known: &Known) -> Option<Interval> {
        let lanes = self.lanes.get(&local)?;
        Some(known.narrowed.get(&local).copied().unwrap_or(lanes.held))
    }

    fn entries(&self) -> Vec<Option<Known>> {
        let count = self.body.basic_blocks.len();
        let order = reverse_postorder(self.body);
        let mut place = vec![usize::MAX; count];
        for (position, block) in order.iter().enumerate() {
            place[*block] = position;
        }
        let mut into: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (block, data) in self.body.basic_blocks.iter().enumerate() {
            let successors = data.terminator.iter().flat_map(Terminator::successors);
            for successor in successors {
                if let Some(list) = into.get_mut(successor.0).filter(|l| !l.contains(&block)) {
                    list.push(block);
                }
            }
        }
        let mut entries: Vec<Option<Known>> = vec![None; count];
        let mut leaving: Vec<Vec<(usize, Option<Known>)>> = vec![Vec::new(); count];
        loop {
            let mut changed = false;
            for &block in &order {
                let looped = into[block].iter().any(|pred| place[*pred] >= place[block]);
                let arriving = self.arriving(block, &into[block], &leaving);
                let next = match (&entries[block], arriving) {
                    (Some(before), Some(after)) if looped => Some(self.widen(before, &after)),
                    (_, arriving) => arriving,
                };
                changed |= next != entries[block];
                entries[block] = next;
                leaving[block] = match (&entries[block], self.body.basic_blocks.get(block)) {
                    (Some(known), Some(data)) => self.leave(data, known.clone()),
                    (None, _) | (_, None) => Vec::new(),
                };
            }
            if !changed {
                return entries;
            }
        }
    }

    fn arriving(
        &self,
        block: usize,
        preds: &[usize],
        leaving: &[Vec<(usize, Option<Known>)>],
    ) -> Option<Known> {
        let mut result = (block == 0).then(Known::default);
        for pred in preds {
            for (target, known) in leaving.get(*pred).into_iter().flatten() {
                let Some(known) = known.as_ref().filter(|_| *target == block) else {
                    continue;
                };
                result = Some(match result {
                    None => known.clone(),
                    Some(so_far) => merge(&so_far, known),
                });
            }
        }
        result
    }

    fn widen(&self, before: &Known, after: &Known) -> Known {
        let mut merged = merge(before, after);
        for (local, (lo, hi)) in merged.narrowed.iter_mut() {
            let (Some(lanes), Some(&(old_lo, old_hi))) =
                (self.lanes.get(local), before.narrowed.get(local))
            else {
                continue;
            };
            if *lo < old_lo {
                *lo = lanes.held.0;
            }
            if *hi > old_hi {
                *hi = lanes.held.1;
            }
        }
        merged
            .narrowed
            .retain(|local, interval| self.lanes.get(local).map(|l| l.held) != Some(*interval));
        merged.claims.clear();
        merged
    }

    fn leave(&self, data: &BasicBlockData, mut known: Known) -> Vec<(usize, Option<Known>)> {
        for statement in &data.statements {
            self.statement(&statement.kind, &mut known);
        }
        let Some(terminator) = &data.terminator else {
            return Vec::new();
        };
        for written in terminator.written_places() {
            self.drop_local(written.local.0, &mut known);
        }
        let TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } = &terminator.kind
        else {
            let successors = terminator.successors().into_iter();
            return successors.map(|t| (t.0, Some(known.clone()))).collect();
        };
        let claim = (discr.bare_local()).and_then(|local| known.claims.get(&local.0).cloned());
        let take = |value: Discriminant| match &claim {
            None => Some(known.clone()),
            Some((yes, _)) if value == Discriminant::bool_true() => self.narrow(&known, yes),
            Some((_, no)) if value == Discriminant::bool_false() => self.narrow(&known, no),
            Some(_) => None,
        };
        let mut edges: Vec<(usize, Option<Known>)> = (targets.iter())
            .map(|(value, target)| (target.0, take(*value)))
            .collect();
        let rest = match (targets.as_slice(), &claim) {
            ([(value, _)], Some(_)) if *value == Discriminant::bool_true() => {
                take(Discriminant::bool_false())
            }
            ([(value, _)], Some(_)) if *value == Discriminant::bool_false() => {
                take(Discriminant::bool_true())
            }
            (_, _) => Some(known.clone()),
        };
        edges.push((otherwise.0, rest));
        edges
    }

    fn narrow(&self, known: &Known, claim: &Claim) -> Option<Known> {
        let mut known = known.clone();
        for (local, (lo, hi)) in claim.as_ref()? {
            let Some((was_lo, was_hi)) = self.interval(*local, &known) else {
                continue;
            };
            let both = ((*lo).max(was_lo), (*hi).min(was_hi));
            if both.0 > both.1 {
                return None;
            }
            known.narrowed.insert(*local, both);
        }
        Some(known)
    }

    fn statement(&self, kind: &StatementKind, known: &mut Known) {
        match kind {
            StatementKind::Assign(place, rvalue) | StatementKind::Reassign(place, rvalue)
                if place.projection.is_empty() =>
            {
                let dest = place.local.0;
                let interval = (self.lanes.get(&dest))
                    .and_then(|lanes| Some((lanes, self.value_of(rvalue, *lanes, known)?)))
                    .filter(|(lanes, (lo, hi))| lanes.held.0 <= *lo && *hi <= lanes.held.1);
                let claim = (self.booleans.get(dest) == Some(&true))
                    .then(|| self.claim_of(rvalue, known))
                    .flatten();
                self.drop_local(dest, known);
                if let Some((_, interval)) = interval.filter(|(lanes, value)| lanes.held != *value)
                {
                    known.narrowed.insert(dest, interval);
                }
                if let Some(claim) = claim {
                    known.claims.insert(dest, claim);
                }
            }
            StatementKind::StorageLive(place) | StatementKind::StorageDead(place, _) => {
                self.drop_local(place.local.0, known);
            }
            StatementKind::Assign(..)
            | StatementKind::Reassign(..)
            | StatementKind::IncRef(_)
            | StatementKind::DecRef(_)
            | StatementKind::Dealloc(_)
            | StatementKind::Nop
            | StatementKind::ReadHeader(_) => {}
        }
    }

    fn drop_local(&self, local: usize, known: &mut Known) {
        known.narrowed.remove(&local);
        known.claims.remove(&local);
        known.claims.retain(|_, (yes, no)| {
            ![yes, no]
                .into_iter()
                .flatten()
                .any(|claim| claim.contains_key(&local))
        });
    }

    fn operand(&self, operand: &Operand, known: &Known) -> Option<Interval> {
        match operand {
            Operand::Constant(constant) => match &constant.literal {
                Literal::Integer(value) => value.as_i128().map(|v| (v, v)),
                Literal::Float(_)
                | Literal::String(_)
                | Literal::Boolean(_)
                | Literal::Identifier(_)
                | Literal::Regex(_)
                | Literal::None => None,
            },
            Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => {
                self.interval(operand.bare_local()?.0, known)
            }
        }
    }

    fn value_of(&self, rvalue: &Rvalue, lanes: IntegerLanes, known: &Known) -> Option<Interval> {
        let computed = |(lo, hi): Interval| {
            (lanes.computed.0 <= lo && hi <= lanes.computed.1).then_some((lo, hi))
        };
        match rvalue {
            Rvalue::Use(operand) => self.operand(operand, known),
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let exact = exact(*op, self.operand(lhs, known)?, self.operand(rhs, known)?)?;
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul => computed(exact),
                    BinOp::Div
                    | BinOp::Rem
                    | BinOp::BitXor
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
                    | BinOp::Offset => Some(exact),
                }
            }
            Rvalue::MathIntrinsic(intrinsic, args) => {
                let values: Vec<Interval> = (args.iter())
                    .map(|arg| self.operand(arg, known))
                    .collect::<Option<_>>()?;
                math(*intrinsic, &values).and_then(|(value, wraps)| {
                    if wraps {
                        computed(value)
                    } else {
                        Some(value)
                    }
                })
            }
            Rvalue::Cast(operand, _) => computed(self.operand(operand, known)?),
            Rvalue::GpuIntrinsic(intrinsic) => self.launch_value(intrinsic),
            Rvalue::UnaryOp(..)
            | Rvalue::Ref(_)
            | Rvalue::Len(_)
            | Rvalue::SameClass(..)
            | Rvalue::Aggregate(..)
            | Rvalue::AtomicOp { .. }
            | Rvalue::ConstantTable(_) => None,
        }
    }

    fn launch_value(&self, intrinsic: &GpuIntrinsic) -> Option<Interval> {
        let workgroup = self.workgroup?;
        let last = |n: u32| (n >= 1).then(|| (0, i128::from(n) - 1));
        match intrinsic {
            GpuIntrinsic::ThreadIdx(d) => last(workgroup[*d as usize]),
            GpuIntrinsic::BlockDim(d) => {
                let n = i128::from(workgroup[*d as usize]);
                Some((n, n))
            }
            GpuIntrinsic::BlockIdx(d) => last(self.grid?[*d as usize]),
            GpuIntrinsic::GridDim(d) => {
                let n = i128::from(self.grid?[*d as usize].max(1));
                Some((n, n))
            }
            GpuIntrinsic::GlobalIdx(_)
            | GpuIntrinsic::SyncThreads
            | GpuIntrinsic::WarpSize
            | GpuIntrinsic::LaneId
            | GpuIntrinsic::ShuffleDown(..) => None,
        }
    }

    fn claim_of(&self, rvalue: &Rvalue, known: &Known) -> Option<(Claim, Claim)> {
        let of = |operand: &Operand| -> Option<(Claim, Claim)> {
            match operand {
                Operand::Constant(constant) => match constant.literal {
                    Literal::Boolean(true) => Some((Some(HashMap::new()), None)),
                    Literal::Boolean(false) => Some((None, Some(HashMap::new()))),
                    Literal::Integer(_)
                    | Literal::Float(_)
                    | Literal::String(_)
                    | Literal::Identifier(_)
                    | Literal::Regex(_)
                    | Literal::None => None,
                },
                Operand::Copy(_) | Operand::Move(_) | Operand::Function(_) => {
                    known.claims.get(&operand.bare_local()?.0).cloned()
                }
            }
        };
        let nothing = || (Some(HashMap::new()), Some(HashMap::new()));
        match rvalue {
            Rvalue::Use(operand) => of(operand),
            Rvalue::UnaryOp(UnOp::Not, operand) => of(operand).map(|(yes, no)| (no, yes)),
            Rvalue::BinaryOp(BinOp::BitAnd, lhs, rhs) => {
                let (left, right) = (
                    of(lhs).unwrap_or_else(nothing),
                    of(rhs).unwrap_or_else(nothing),
                );
                Some((both(&left.0, &right.0), Some(HashMap::new())))
            }
            Rvalue::BinaryOp(BinOp::BitOr, lhs, rhs) => {
                let (left, right) = (
                    of(lhs).unwrap_or_else(nothing),
                    of(rhs).unwrap_or_else(nothing),
                );
                Some((Some(HashMap::new()), both(&left.1, &right.1)))
            }
            Rvalue::BinaryOp(op, lhs, rhs) => self.compared(*op, lhs, rhs, known),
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

    /// The claims of `lhs op rhs`: for `a < b` (or `a <= b`), true leaves
    /// `a` no greater than `b`'s largest less one (less none) and `b` no
    /// smaller than `a`'s smallest plus one (plus none); false is the
    /// reverse order.
    fn compared(
        &self,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        known: &Known,
    ) -> Option<(Claim, Claim)> {
        let (a, b) = (self.operand(lhs, known)?, self.operand(rhs, known)?);
        let below = |strict: bool, flip: bool| {
            let gap = i128::from(strict);
            let ((small, large), (s_op, l_op)) = if flip {
                ((b, a), (rhs, lhs))
            } else {
                ((a, b), (lhs, rhs))
            };
            let cap = large
                .1
                .checked_sub(gap)
                .map_or(small.1, |cap| small.1.min(cap));
            let floor = small
                .0
                .checked_add(gap)
                .map_or(large.0, |floor| large.0.max(floor));
            self.claim([(s_op, (small.0, cap)), (l_op, (floor, large.1))])
        };
        let equal = || {
            let meet = (a.0.max(b.0), a.1.min(b.1));
            self.claim([(lhs, meet), (rhs, meet)])
        };
        let open = || Some(HashMap::new());
        Some(match op {
            BinOp::Lt => (below(true, false), below(false, true)),
            BinOp::Le => (below(false, false), below(true, true)),
            BinOp::Gt => (below(true, true), below(false, false)),
            BinOp::Ge => (below(false, true), below(true, false)),
            BinOp::Eq => (equal(), open()),
            BinOp::Ne => (open(), equal()),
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
        })
    }

    /// A claim of each operand's interval, kept for a tracked local; `None`
    /// when an interval is empty.
    fn claim(&self, parts: [(&Operand, Interval); 2]) -> Claim {
        let mut claim: HashMap<usize, Interval> = HashMap::new();
        for (operand, (lo, hi)) in parts {
            if lo > hi {
                return None;
            }
            let Some(local) = operand.bare_local().map(|l| l.0) else {
                continue;
            };
            if !self.lanes.contains_key(&local) {
                continue;
            }
            let both = match claim.get(&local) {
                Some(&(was_lo, was_hi)) => (lo.max(was_lo), hi.min(was_hi)),
                None => (lo, hi),
            };
            if both.0 > both.1 {
                return None;
            }
            claim.insert(local, both);
        }
        Some(claim)
    }
}

/// Both claims at once.
fn both(left: &Claim, right: &Claim) -> Claim {
    let mut claim = left.clone()?;
    for (local, &(lo, hi)) in right.as_ref()? {
        let joined = match claim.get(local) {
            Some(&(was_lo, was_hi)) => (lo.max(was_lo), hi.min(was_hi)),
            None => (lo, hi),
        };
        if joined.0 > joined.1 {
            return None;
        }
        claim.insert(*local, joined);
    }
    Some(claim)
}

/// What holds after either of `left` and `right`.
fn merge(left: &Known, right: &Known) -> Known {
    let narrowed = (left.narrowed.iter())
        .filter_map(|(local, &(lo, hi))| {
            let &(other_lo, other_hi) = right.narrowed.get(local)?;
            Some((*local, (lo.min(other_lo), hi.max(other_hi))))
        })
        .collect();
    let claims = (left.claims.iter())
        .filter_map(|(local, (yes, no))| {
            let (other_yes, other_no) = right.claims.get(local)?;
            Some((*local, (either(yes, other_yes), either(no, other_no))))
        })
        .collect();
    Known { narrowed, claims }
}

/// A claim holding after either of two: one that cannot happen gives way to
/// the other; else each local both name, over both intervals.
fn either(left: &Claim, right: &Claim) -> Claim {
    let (Some(left), Some(right)) = (left, right) else {
        return left.clone().or_else(|| right.clone());
    };
    Some(
        (left.iter())
            .filter_map(|(local, &(lo, hi))| {
                let &(other_lo, other_hi) = right.get(local)?;
                Some((*local, (lo.min(other_lo), hi.max(other_hi))))
            })
            .collect(),
    )
}

/// Every value `a op b` takes, over mathematical integers.
fn exact(op: BinOp, a: Interval, b: Interval) -> Option<Interval> {
    let span = |values: [Option<i128>; 4]| -> Option<Interval> {
        let values: Vec<i128> = values.into_iter().collect::<Option<_>>()?;
        Some((*values.iter().min()?, *values.iter().max()?))
    };
    let checked = |interval: Interval| (interval.0 <= interval.1).then_some(interval);
    match op {
        BinOp::Add => checked((a.0.checked_add(b.0)?, a.1.checked_add(b.1)?)),
        BinOp::Sub => checked((a.0.checked_sub(b.1)?, a.1.checked_sub(b.0)?)),
        BinOp::Mul => span([
            a.0.checked_mul(b.0),
            a.0.checked_mul(b.1),
            a.1.checked_mul(b.0),
            a.1.checked_mul(b.1),
        ]),
        BinOp::Div if b.0 >= 1 => span([
            Some(a.0 / b.0),
            Some(a.0 / b.1),
            Some(a.1 / b.0),
            Some(a.1 / b.1),
        ]),
        BinOp::Rem if b.0 >= 1 => {
            let largest = b.1 - 1;
            let lo = if a.0 < 0 { a.0.max(-largest) } else { 0 };
            let hi = if a.1 > 0 { a.1.min(largest) } else { 0 };
            checked((lo, hi))
        }
        BinOp::BitAnd if a.0 >= 0 || b.0 >= 0 => {
            let bound = |x: Interval| (x.0 >= 0).then_some(x.1);
            let hi = match (bound(a), bound(b)) {
                (Some(x), Some(y)) => x.min(y),
                (Some(x), None) | (None, Some(x)) => x,
                (None, None) => return None,
            };
            checked((0, hi))
        }
        BinOp::Div
        | BinOp::Rem
        | BinOp::BitXor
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

/// The interval a math intrinsic yields over `values`, and whether it is the
/// wrapping arithmetic, whose result counts only inside the computed lane.
fn math(intrinsic: MathIntrinsic, values: &[Interval]) -> Option<(Interval, bool)> {
    let pair = |op: BinOp| match values {
        [a, b] => exact(op, *a, *b).map(|value| (value, true)),
        [..] => None,
    };
    let min = |a: Interval, b: Interval| (a.0.min(b.0), a.1.min(b.1));
    let max = |a: Interval, b: Interval| (a.0.max(b.0), a.1.max(b.1));
    match (intrinsic, values) {
        (MathIntrinsic::WrappingAdd, _) => pair(BinOp::Add),
        (MathIntrinsic::WrappingSub, _) => pair(BinOp::Sub),
        (MathIntrinsic::WrappingMul, _) => pair(BinOp::Mul),
        (MathIntrinsic::FittingAdd, _) => pair(BinOp::Add),
        (MathIntrinsic::FittingSub, _) => pair(BinOp::Sub),
        (MathIntrinsic::FittingMul, _) => pair(BinOp::Mul),
        (MathIntrinsic::Min, [a, b]) => Some((min(*a, *b), false)),
        (MathIntrinsic::Max, [a, b]) => Some((max(*a, *b), false)),
        (MathIntrinsic::Clamp, [x, lo, hi]) if lo.1 <= hi.0 => {
            Some((min(max(*x, *lo), *hi), false))
        }
        (MathIntrinsic::Clamp, [x, lo, hi]) => {
            Some(((x.0.min(lo.0).min(hi.0), x.1.max(lo.1).max(hi.1)), false))
        }
        (
            MathIntrinsic::Min
            | MathIntrinsic::Max
            | MathIntrinsic::Clamp
            | MathIntrinsic::Abs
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
            | MathIntrinsic::VecClamp,
            _,
        ) => None,
    }
}
