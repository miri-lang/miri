// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a kernel's index depends on the thread coordinates.
//!
//! An index is read as an affine form over the coordinates that tell one
//! thread from another — a `forall` variable, `kernel.global_idx.x`,
//! `kernel.thread_idx.y`, `kernel.warp.lane_id`, … — each with a
//! coefficient, plus an offset the same for every thread. Coefficients and
//! offsets are polynomials ([`Poly`]) over the values every thread shares: a
//! literal, a parameter, a launch dimension (`kernel.block_dim.x`), a
//! captured binding, or a local the body computed from those. A local
//! computed from shared values by something no polynomial spells (`w / 2`)
//! is a shared value of its own, named fresh at each binding. Whether two
//! threads can meet at one element is the launch domain's question
//! ([`super::launch_domain`]); this module only reads the forms. A product
//! of two coordinate-dependent terms, a division or modulo of one, a call
//! or a buffer read is no affine form, nor is a cast to a type that may not
//! hold the value it casts ([`super::casts`]).
//!
//! A local keeps one form only while every path to a use gives it that
//! form. Where the paths of an `if` or a `match` meet, a local any of them
//! assigns is joined ([`Choice`]): when every thread takes the same path the
//! forms need only share their coordinate terms, and an offset that differs
//! between paths becomes a fresh shared value; when threads may part, the
//! forms must be equal, else the local is no affine form. A compound
//! assignment combines the local's form with its right side by its operator
//! (`k -= i` is `k - i`).
//!
//! A guard pins the threads that pass it ([`Derivations::pin_of`]): each
//! equality that holds on the path it guards ([`super::guard_conditions`]),
//! between a thread-dependent form and a value every thread shares, is read
//! as an equation over the coordinates, the form minus the value, zero for
//! every thread on that path. The
//! coordinates are a thread's own and never change, so the equation stays
//! true however the branch assigns the locals it was read from.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use super::casts::{within, CastTarget};
use super::poly::Poly;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::types::{GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT};

/// The members of `kernel` that are the same for every thread of a launch.
const UNIFORM_KERNEL_MEMBERS: [&str; 3] = [BLOCK_DIM_MEMBER, GRID_DIM_MEMBER, "size"];

/// The member of `kernel` holding a thread's block.
pub(super) const BLOCK_INDEX_MEMBER: &str = "block_idx";

/// The member of `kernel` holding a thread's place in its block.
pub(super) const THREAD_INDEX_MEMBER: &str = "thread_idx";

/// The member of `kernel` holding a thread's place in the whole launch.
pub(super) const GLOBAL_INDEX_MEMBER: &str = "global_idx";

/// The member of `kernel` holding how many threads a block runs.
pub(super) const BLOCK_DIM_MEMBER: &str = "block_dim";

/// The member of `kernel` holding how many blocks the launch runs.
pub(super) const GRID_DIM_MEMBER: &str = "grid_dim";

/// The member of `kernel` holding the thread's warp, whose lanes number
/// the threads of a block in order.
pub(super) const WARP_MEMBER: &str = "warp";

/// How the threads of a launch choose among the paths of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    /// Every thread takes the same path: what decides it is the same for
    /// every thread.
    Shared,
    /// Threads may take different paths.
    PerThread,
}

/// An index read as an affine form over the thread coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct IndexForm {
    /// Each coordinate the index depends on, with its coefficient, never zero.
    terms: BTreeMap<String, Poly>,
    /// The part every thread shares.
    offset: Poly,
    /// What a cast the index passed through needs of its operand for the
    /// index to be this form, judged where the coordinates' ranges are
    /// known ([`IndexForm::discharged`]).
    bounds: Vec<CastBound>,
}

/// A cast's operand, of form `form`, must lie between `low` and `high`, the
/// values the cast's target holds, for the cast to leave it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CastBound {
    form: IndexForm,
    low: i128,
    high: i128,
}

impl IndexForm {
    /// A value the same for every thread.
    pub(super) fn uniform(offset: Poly) -> Self {
        IndexForm {
            terms: BTreeMap::new(),
            offset,
            bounds: Vec::new(),
        }
    }

    /// The coordinate `name` itself.
    pub(super) fn coordinate(name: &str) -> Self {
        IndexForm {
            terms: BTreeMap::from([(name.to_string(), Poly::constant(1))]),
            offset: Poly::default(),
            bounds: Vec::new(),
        }
    }

    /// The form a cast leaves unchanged only where it lies within `target`,
    /// the values the cast's target holds.
    pub(super) fn bounded(mut self, (low, high): (i128, i128)) -> IndexForm {
        let form = IndexForm {
            bounds: Vec::new(),
            ..self.clone()
        };
        let bound = CastBound { form, low, high };
        if !self.bounds.contains(&bound) {
            self.bounds.push(bound);
        }
        self
    }

    /// Whether the form passed through a cast whose bound is still to be
    /// judged.
    pub(super) fn is_bounded(&self) -> bool {
        !self.bounds.is_empty()
    }

    /// The form with every cast bound judged over the coordinates' ranges
    /// `ranges`; `None` when a bound may not hold there.
    pub(super) fn discharged(&self, ranges: &HashMap<String, (i128, i128)>) -> Option<IndexForm> {
        let holds = |bound: &CastBound| {
            (bound.form.range_over(ranges))
                .is_some_and(|range| within(range, (bound.low, bound.high)))
        };
        (self.bounds.iter().all(holds)).then(|| IndexForm {
            bounds: Vec::new(),
            ..self.clone()
        })
    }

    /// The least and greatest value the form takes over the coordinates'
    /// ranges `ranges`; `None` when a coefficient, the offset or a range is
    /// no number, or on overflow.
    pub(super) fn range_over(
        &self,
        ranges: &HashMap<String, (i128, i128)>,
    ) -> Option<(i128, i128)> {
        let offset = self.offset.as_constant()?;
        let (mut low, mut high) = (offset, offset);
        for (name, coefficient) in &self.terms {
            let coefficient = coefficient.as_constant()?;
            let (first, last) = ranges.get(name)?;
            let (a, b) = (
                coefficient.checked_mul(*first)?,
                coefficient.checked_mul(*last)?,
            );
            low = low.checked_add(a.min(b))?;
            high = high.checked_add(a.max(b))?;
        }
        Some((low, high))
    }

    /// The coordinates the index depends on, with their coefficients.
    pub(super) fn terms(&self) -> &BTreeMap<String, Poly> {
        &self.terms
    }

    /// The part of the index every thread shares.
    pub(super) fn offset(&self) -> &Poly {
        &self.offset
    }

    /// The coefficient of `coordinate`, zero when the index does not use it.
    pub(super) fn coefficient(&self, coordinate: &str) -> Poly {
        self.terms.get(coordinate).cloned().unwrap_or_default()
    }

    /// The form one launch gives the index: each name `values` gives a
    /// number replaced by it, and each coordinate in `at_zero`, which the
    /// launch runs over one value only, dropped, in each cast bound too.
    /// `None` on overflow.
    pub(super) fn at_launch(
        &self,
        values: &HashMap<String, i128>,
        at_zero: &HashSet<String>,
    ) -> Option<IndexForm> {
        let mut terms = BTreeMap::new();
        for (name, coefficient) in &self.terms {
            let coefficient = coefficient.substituted(values)?;
            if !at_zero.contains(name) && !coefficient.is_zero() {
                terms.insert(name.clone(), coefficient);
            }
        }
        let offset = self.offset.substituted(values)?;
        let bounds = (self.bounds.iter())
            .map(|bound| {
                Some(CastBound {
                    form: bound.form.at_launch(values, at_zero)?,
                    ..bound.clone()
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(IndexForm {
            terms,
            offset,
            bounds,
        })
    }

    /// `self` plus `other` times `sign`; `None` on overflow.
    pub(super) fn plus(self, other: IndexForm, sign: i128) -> Option<IndexForm> {
        let bounds = bounds_of([&self, &other]);
        let mut terms = self.terms;
        for (name, coefficient) in other.terms {
            let own = terms.remove(&name).unwrap_or_default();
            let summed = own.plus(&coefficient, sign)?;
            if !summed.is_zero() {
                terms.insert(name, summed);
            }
        }
        let offset = self.offset.plus(&other.offset, sign)?;
        Some(IndexForm {
            terms,
            offset,
            bounds,
        })
    }

    /// The value the index takes at the thread whose coordinates `values`
    /// gives; `None` when a coordinate has no value there, or on overflow.
    pub(super) fn evaluated(&self, values: &HashMap<&str, &Poly>) -> Option<Poly> {
        let mut value = self.offset.clone();
        for (name, coefficient) in &self.terms {
            let coordinate = values.get(name.as_str())?;
            value = value.plus(&coefficient.times(coordinate)?, 1)?;
        }
        Some(value)
    }

    /// The equation `self == 0` spelled with its first coefficient positive,
    /// so `i == 0` and `0 == i` read alike.
    fn normalized(self) -> Option<IndexForm> {
        let leading = self.terms.values().next()?.leading_sign();
        if leading < 0 {
            self.times(IndexForm::uniform(Poly::constant(-1)))
        } else {
            Some(self)
        }
    }

    /// `self` times `other`; `None` when both depend on a coordinate.
    fn times(self, other: IndexForm) -> Option<IndexForm> {
        let bounds = bounds_of([&self, &other]);
        let (scale, form) = match (self.terms.is_empty(), other.terms.is_empty()) {
            (true, _) => (self.offset, other),
            (false, true) => (other.offset, self),
            (false, false) => return None,
        };
        let mut terms = BTreeMap::new();
        for (name, coefficient) in form.terms {
            let scaled = coefficient.times(&scale)?;
            if !scaled.is_zero() {
                terms.insert(name, scaled);
            }
        }
        let offset = form.offset.times(&scale)?;
        Some(IndexForm {
            terms,
            offset,
            bounds,
        })
    }

    /// The form a local has where paths giving it `forms` meet, the threads
    /// choosing among them by `choice`; `fresh` names a shared value of no
    /// known spelling. `None` when it has none.
    fn joined(
        forms: &[IndexForm],
        choice: Choice,
        fresh: impl FnOnce() -> Poly,
    ) -> Option<IndexForm> {
        let (first, rest) = forms.split_first()?;
        if rest.iter().all(|form| form == first) {
            return Some(first.clone());
        }
        match choice {
            Choice::PerThread => None,
            Choice::Shared => {
                (rest.iter().all(|form| form.terms == first.terms)).then(|| IndexForm {
                    terms: first.terms.clone(),
                    offset: fresh(),
                    bounds: bounds_of(forms),
                })
            }
        }
    }
}

/// What a kernel body knows about its locals while its accesses are
/// checked: the ones that have no affine form (a buffer read, a nested
/// loop's variable, a place an `out` argument wrote), and the form of each
/// other local. A name in neither is a value the body did not compute, the
/// same for every thread and named by itself.
#[derive(Debug, Default, Clone)]
pub(super) struct Derivations {
    tainted: HashSet<String>,
    forms: HashMap<String, IndexForm>,
    /// The integer constants the body names (`const`s, and `let`s the host
    /// bound to a literal), read as their numbers.
    constants: Rc<HashMap<String, i128>>,
    /// How many fresh shared values have been named, counted across every
    /// copy so that two paths never name two values alike.
    fresh: Rc<Cell<u32>>,
    /// Each cast the walk has reached, by the id of the cast expression;
    /// a cast not recorded keeps no form.
    casts: Rc<RefCell<HashMap<usize, CastTarget>>>,
    /// The least and greatest value of each coordinate whose range the
    /// walk knows as numbers; `None` where the ranges are known only at each
    /// launch (a `gpu fn`), which then judges each cast's bound.
    ranges: Option<Rc<HashMap<String, (i128, i128)>>>,
}

impl Derivations {
    /// Derivations for a body naming the integer `constants`.
    pub(super) fn with_constants(constants: HashMap<String, i128>) -> Self {
        Derivations {
            constants: Rc::new(constants),
            ..Derivations::default()
        }
    }

    /// Knows each coordinate `ranges` names to run between its two numbers.
    pub(super) fn bound_coordinates(&mut self, ranges: HashMap<String, (i128, i128)>) {
        self.ranges = Some(Rc::new(ranges));
    }

    /// Records the cast expression `id` as `cast`, for its form to be read.
    pub(super) fn record_cast(&self, id: usize, cast: CastTarget) {
        self.casts.borrow_mut().insert(id, cast);
    }

    /// Marks `name` as no affine form; `true` when it was not marked before.
    pub(super) fn insert(&mut self, name: String) -> bool {
        self.forms.remove(&name);
        self.tainted.insert(name)
    }

    /// Clears the mark on `name`.
    pub(super) fn remove(&mut self, name: &str) {
        self.tainted.remove(name);
    }

    /// Marks every name `names` lists.
    pub(super) fn extend(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            self.insert(name);
        }
    }

    /// Binds `name` to the form of `value`. A value every thread shares that
    /// no form spells (`w / 2`) becomes a fresh shared value; any other
    /// value with no form marks `name`.
    pub(super) fn bind(&mut self, name: &str, value: &Expression) {
        let form = self.form_bound_to(name, value);
        self.set(name, form);
    }

    /// The form `name` takes bound to `value` here: see [`Self::bind`].
    fn form_bound_to(&self, name: &str, value: &Expression) -> Option<IndexForm> {
        (self.form_of(value)).or_else(|| (self.is_uniform(value)).then(|| self.fresh_form(name)))
    }

    /// What the body of a function a call here reaches knows on entry:
    /// each parameter `arguments` binds takes the form its argument has
    /// here, read as [`Self::bind`] reads a value, and every name in
    /// `outside`, the other parameters and each name the body reads from
    /// outside it, is no affine form. A name of this walk means nothing
    /// there. The fresh values, the casts and the coordinate ranges are
    /// this walk's, since the body's forms are over the same coordinates.
    pub(super) fn for_callee<'a>(
        &self,
        arguments: impl IntoIterator<Item = (&'a str, &'a Expression)>,
        outside: impl IntoIterator<Item = String>,
    ) -> Derivations {
        let mut callee = Derivations {
            tainted: HashSet::new(),
            forms: HashMap::new(),
            constants: Rc::default(),
            fresh: Rc::clone(&self.fresh),
            casts: Rc::clone(&self.casts),
            ranges: self.ranges.clone(),
        };
        callee.extend(outside);
        for (name, argument) in arguments {
            callee.set(name, self.form_bound_to(name, argument));
        }
        callee
    }

    /// Binds `name` to its own form combined with `value`'s by `op`, as a
    /// compound assignment (`name op= value`) does.
    pub(super) fn bind_compound(&mut self, name: &str, op: BinaryOp, value: &Expression) {
        let own_is_uniform = self
            .form_of_name(name)
            .is_some_and(|form| form.terms.is_empty());
        let form = (self.form_of_name(name).zip(self.form_of(value)))
            .and_then(|(own, value)| combined(own, op, value))
            .or_else(|| (own_is_uniform && self.is_uniform(value)).then(|| self.fresh_form(name)));
        self.set(name, form);
    }

    /// Binds `name` to a fresh value every thread shares: a pattern binding
    /// of a value every thread shares.
    pub(super) fn bind_uniform(&mut self, name: &str) {
        let form = self.fresh_form(name);
        self.set(name, Some(form));
    }

    /// Binds `name` to `form`, or marks it when there is none.
    fn set(&mut self, name: &str, form: Option<IndexForm>) {
        match form {
            Some(form) => {
                self.tainted.remove(name);
                self.forms.insert(name.to_string(), form);
            }
            None => {
                self.insert(name.to_string());
            }
        }
    }

    /// A fresh shared value bound under `name`, spelled `name@n`.
    fn fresh_form(&self, name: &str) -> IndexForm {
        IndexForm::uniform(self.fresh_symbol(name))
    }

    /// A shared value no other is named like, spelled after `name`: a bound
    /// the body cannot name.
    pub(super) fn fresh_value(&self, name: &str) -> Poly {
        self.fresh_symbol(name)
    }

    /// A shared value no other is named like, spelled after `name`.
    fn fresh_symbol(&self, name: &str) -> Poly {
        let count = self.fresh.get() + 1;
        self.fresh.set(count);
        Poly::symbol(&format!("{name}@{count}"))
    }

    /// Rebinds each of `names` to the form it has where the paths that left
    /// `outcomes` meet, the threads choosing among them by `choice`. A name
    /// no path assigns keeps the binding it had before them.
    pub(super) fn join<'n>(
        &mut self,
        outcomes: &[Derivations],
        names: impl IntoIterator<Item = &'n String>,
        choice: Choice,
    ) {
        for name in names {
            let forms: Option<Vec<IndexForm>> = outcomes
                .iter()
                .map(|path| path.form_of_name(name))
                .collect();
            let form = forms
                .and_then(|forms| IndexForm::joined(&forms, choice, || self.fresh_symbol(name)));
            self.set(name, form);
        }
    }

    /// Whether `expr` is the same for every thread: built from literals,
    /// launch dimensions and locals no coordinate feeds, by any operator.
    pub(super) fn is_uniform(&self, expr: &Expression) -> bool {
        if let ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Logical(lhs, _, rhs) =
            &expr.node
        {
            return self.is_uniform(lhs) && self.is_uniform(rhs);
        }
        if let ExpressionKind::Unary(_, inner) | ExpressionKind::Cast(inner, _) = &expr.node {
            return self.is_uniform(inner);
        }
        if let ExpressionKind::Literal(_) = &expr.node {
            return true;
        }
        self.form_of(expr).is_some_and(|form| form.terms.is_empty())
    }

    /// The equation `lhs == rhs` makes true for every thread that passes it,
    /// read over the coordinates: `lhs - rhs`, zero there. `None` when
    /// `lhs` has no form or the equation leaves every coordinate out.
    pub(super) fn pin_of(&self, lhs: &Expression, rhs: IndexForm) -> Option<IndexForm> {
        (self.form_of(lhs)?.plus(rhs, -1))
            .filter(|pin| !pin.terms.is_empty())
            .and_then(IndexForm::normalized)
    }

    /// The shared value `expr` is, when every thread computes the same one.
    pub(super) fn shared_value(&self, expr: &Expression) -> Option<Poly> {
        let form = self.form_of(expr)?;
        form.terms.is_empty().then_some(form.offset)
    }

    /// Binds each of `names` to a coordinate of its own: the variables of a
    /// `forall` pass.
    pub(super) fn bind_coordinates<'n>(&mut self, names: impl IntoIterator<Item = &'n String>) {
        for name in names {
            self.forms.insert(name.clone(), IndexForm::coordinate(name));
        }
    }

    /// The affine form of `expr` over the thread coordinates; `None` for an
    /// expression that is none.
    pub(super) fn form_of(&self, expr: &Expression) -> Option<IndexForm> {
        match &expr.node {
            ExpressionKind::Literal(Literal::Integer(value)) => {
                Some(IndexForm::uniform(Poly::constant(value.to_i128())))
            }
            ExpressionKind::Identifier(name, _) => self.form_of_name(name),
            ExpressionKind::Member(..) => kernel_member_form(expr),
            ExpressionKind::Cast(inner, _) => self.cast_form(expr.id, self.form_of(inner)?),
            ExpressionKind::Unary(UnaryOp::Plus, inner) => self.form_of(inner),
            ExpressionKind::Unary(UnaryOp::Negate, inner) => {
                let negated = IndexForm::uniform(Poly::constant(-1));
                self.form_of(inner)?.times(negated)
            }
            ExpressionKind::Binary(lhs, op, rhs) => {
                combined(self.form_of(lhs)?, *op, self.form_of(rhs)?)
            }
            _ => None,
        }
    }

    /// The form of the cast expression `id` of a value of form `form`: the
    /// form itself where the cast keeps it, judged over the ranges the walk
    /// knows, or bounded by the cast's target where they are known only at
    /// each launch; else, for a value every thread shares, a shared value
    /// named after the cast; else none.
    fn cast_form(&self, id: usize, form: IndexForm) -> Option<IndexForm> {
        let casts = self.casts.borrow();
        let cast = casts.get(&id);
        if cast.is_some_and(CastTarget::holds_every_source_value) {
            return Some(form);
        }
        if let Some(target) = cast.and_then(CastTarget::target_range) {
            if let Some(ranges) = &self.ranges {
                if form
                    .range_over(ranges)
                    .is_some_and(|range| within(range, target))
                {
                    return Some(form);
                }
            } else if !form.terms.is_empty() {
                return Some(form.bounded(target));
            }
        }
        (form.terms.is_empty()).then(|| IndexForm::uniform(Poly::symbol(&format!("cast@{id}"))))
    }

    /// The form of the local or parameter `name`: its binding, else the
    /// constant's number, else the shared value of that name.
    fn form_of_name(&self, name: &str) -> Option<IndexForm> {
        if self.tainted.contains(name) {
            return None;
        }
        if let Some(form) = self.forms.get(name) {
            return Some(form.clone());
        }
        let value =
            (self.constants.get(name)).map_or_else(|| Poly::symbol(name), |n| Poly::constant(*n));
        Some(IndexForm::uniform(value))
    }
}

/// The cast bounds of every one of `forms`, each once.
fn bounds_of<'f>(forms: impl IntoIterator<Item = &'f IndexForm>) -> Vec<CastBound> {
    let mut bounds: Vec<CastBound> = Vec::new();
    for bound in forms.into_iter().flat_map(|form| &form.bounds) {
        if !bounds.contains(bound) {
            bounds.push(bound.clone());
        }
    }
    bounds
}

/// `lhs` combined with `rhs` by `op`; `None` for an operator no affine form
/// survives (a division, a modulo, a comparison).
fn combined(lhs: IndexForm, op: BinaryOp, rhs: IndexForm) -> Option<IndexForm> {
    match op {
        BinaryOp::Add => lhs.plus(rhs, 1),
        BinaryOp::Sub => lhs.plus(rhs, -1),
        BinaryOp::Mul => lhs.times(rhs),
        _ => None,
    }
}

/// The form of a member access rooted at the `kernel` context. A thread
/// is told apart by its block and its place in the block, each a coordinate
/// (`kernel.block_idx.x`, `kernel.thread_idx.x`); its global position is
/// the two combined, `block_idx * block_dim + thread_idx`. A launch
/// dimension (`kernel.block_dim.x`) is a shared value. A warp lane is no
/// form: how many lanes a warp holds is the device's, so lanes repeat
/// across the warps of a block. `None` for any other member access.
fn kernel_member_form(expr: &Expression) -> Option<IndexForm> {
    let path = kernel_member_path(expr)?;
    let spelled = |member: &str, axis: &str| format!("{KERNEL_CONTEXT_IDENT}.{member}.{axis}");
    if (path.iter()).any(|member| UNIFORM_KERNEL_MEMBERS.contains(member)) {
        let name = format!("{KERNEL_CONTEXT_IDENT}.{}", path.join("."));
        return Some(IndexForm::uniform(Poly::symbol(&name)));
    }
    let [member, axis] = path.as_slice() else {
        return None;
    };
    if *member == GLOBAL_INDEX_MEMBER {
        let block = IndexForm::coordinate(&spelled(BLOCK_INDEX_MEMBER, axis));
        let width = IndexForm::uniform(Poly::symbol(&spelled(BLOCK_DIM_MEMBER, axis)));
        let thread = IndexForm::coordinate(&spelled(THREAD_INDEX_MEMBER, axis));
        return block.times(width)?.plus(thread, 1);
    }
    [BLOCK_INDEX_MEMBER, THREAD_INDEX_MEMBER]
        .contains(member)
        .then(|| IndexForm::coordinate(&spelled(member, axis)))
}

/// The members a member access rooted at the `kernel` context names, outermost
/// first; `None` when it is rooted elsewhere.
pub(super) fn kernel_member_path(expr: &Expression) -> Option<Vec<&str>> {
    match &expr.node {
        ExpressionKind::Identifier(name, _)
            if name == KERNEL_CONTEXT_IDENT || name == GPU_CONTEXT_DEPRECATED_IDENT =>
        {
            Some(Vec::new())
        }
        ExpressionKind::Member(object, member) => {
            let ExpressionKind::Identifier(member, _) = &member.node else {
                return None;
            };
            let mut path = kernel_member_path(object)?;
            path.push(member);
            Some(path)
        }
        _ => None,
    }
}

/// Whether `expr` is a call on the kernel context (`kernel.barrier()`,
/// `kernel.warp.shuffle_down(v, 1)`), which the threads of a launch make
/// together.
pub(super) fn is_kernel_operation(expr: &Expression) -> bool {
    matches!(&expr.node, ExpressionKind::Call(callee, _) if kernel_member_path(callee).is_some())
}
