// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How a kernel write's index depends on the thread coordinates.
//!
//! An index is read as an affine form over the coordinates that tell one
//! thread from another — a `forall` variable, `kernel.global_idx.x`,
//! `kernel.thread_idx.y`, `kernel.warp.lane_id`, … — each with a
//! coefficient, plus a term that is the same for every thread. A write is
//! one per thread only when some coordinate keeps a coefficient that is not
//! zero: a literal, a launch dimension (`kernel.block_dim.x`), a local no
//! coordinate feeds, or a combination where the coordinate cancels out
//! (`i * 0`, `i - i`) has every thread write the same element.
//!
//! A coefficient is known when it is built from literals alone, and
//! symbolic when a uniform value scales the coordinate (`y * width`): a
//! symbolic coefficient is taken as nonzero, and adding two terms of one
//! coordinate where either is symbolic gives up, since they may cancel. A
//! product of two coordinate-dependent terms, a division, a modulo, a call
//! or a buffer read is no affine form, and its write is refused.
//!
//! A local keeps one form only while every path to a use gives it that
//! form. Where the paths of an `if` or a `match` meet, a local any of them
//! assigns is joined ([`Choice`]): when every thread takes the same path the
//! forms need only share their coordinate terms; when threads may part, the
//! forms must be equal and built from literals alone, else the local is no
//! affine form. A compound assignment combines the local's form with its
//! right side by its operator (`k -= i` is `k - i`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::literal::Literal;
use crate::ast::operator::{BinaryOp, UnaryOp};
use crate::ast::types::{GPU_CONTEXT_DEPRECATED_IDENT, KERNEL_CONTEXT_IDENT};

/// The members of `kernel` that are the same for every thread of a launch.
const UNIFORM_KERNEL_MEMBERS: [&str; 3] = ["block_dim", "grid_dim", "size"];

/// How one coordinate scales an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coefficient {
    /// A coefficient built from literals alone, never zero once recorded.
    Known(i128),
    /// A coefficient a uniform value scales, taken as nonzero.
    Symbolic,
}

/// The part of an index that is the same for every thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uniform {
    /// A value built from literals alone.
    Known(i128),
    /// A value no literal pins: a parameter, a launch dimension, a local.
    Unknown,
}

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IndexForm {
    terms: BTreeMap<String, Coefficient>,
    uniform: Uniform,
}

impl IndexForm {
    /// A value the same for every thread.
    fn uniform(uniform: Uniform) -> Self {
        IndexForm {
            terms: BTreeMap::new(),
            uniform,
        }
    }

    /// The coordinate `name` itself.
    pub(super) fn coordinate(name: &str) -> Self {
        IndexForm {
            terms: BTreeMap::from([(name.to_string(), Coefficient::Known(1))]),
            uniform: Uniform::Known(0),
        }
    }

    /// Whether a write at this index is one per thread: some coordinate
    /// keeps a coefficient.
    fn is_one_per_thread(&self) -> bool {
        !self.terms.is_empty()
    }

    /// Whether every part of the form is built from literals alone, so two
    /// equal forms are the same value on every thread.
    fn is_exact(&self) -> bool {
        matches!(self.uniform, Uniform::Known(_))
            && (self.terms.values()).all(|c| matches!(c, Coefficient::Known(_)))
    }

    /// The form a local has where paths giving it `forms` meet, the threads
    /// choosing among them by `choice`; `None` when it has none.
    fn joined(forms: &[IndexForm], choice: Choice) -> Option<IndexForm> {
        let (first, rest) = forms.split_first()?;
        match choice {
            Choice::PerThread => {
                (first.is_exact() && rest.iter().all(|form| form == first)).then(|| first.clone())
            }
            Choice::Shared => {
                if rest.iter().any(|form| form.terms != first.terms) {
                    return None;
                }
                let same_uniform = rest.iter().all(|form| form.uniform == first.uniform);
                Some(IndexForm {
                    terms: first.terms.clone(),
                    uniform: if same_uniform {
                        first.uniform
                    } else {
                        Uniform::Unknown
                    },
                })
            }
        }
    }

    /// `self` plus `other` times `sign`; `None` when two terms of one
    /// coordinate may cancel.
    fn plus(self, other: IndexForm, sign: i128) -> Option<IndexForm> {
        let mut terms = self.terms;
        for (name, coefficient) in other.terms {
            let scaled = scaled(coefficient, Uniform::Known(sign))?;
            let summed = match (terms.remove(&name), scaled) {
                (None, added) => Some(added),
                (Some(Coefficient::Known(a)), Coefficient::Known(b)) => {
                    let sum = a.checked_add(b)?;
                    (sum != 0).then_some(Coefficient::Known(sum))
                }
                (Some(_), _) => return None,
            };
            if let Some(summed) = summed {
                terms.insert(name, summed);
            }
        }
        let uniform = match (self.uniform, other.uniform) {
            (Uniform::Known(a), Uniform::Known(b)) => (b.checked_mul(sign))
                .and_then(|b| a.checked_add(b))
                .map_or(Uniform::Unknown, Uniform::Known),
            _ => Uniform::Unknown,
        };
        Some(IndexForm { terms, uniform })
    }

    /// `self` times `other`; `None` when both depend on a coordinate.
    fn times(self, other: IndexForm) -> Option<IndexForm> {
        let (scaling, form) = match (self.terms.is_empty(), other.terms.is_empty()) {
            (true, _) => (self.uniform, other),
            (false, true) => (other.uniform, self),
            (false, false) => return None,
        };
        let mut terms = BTreeMap::new();
        for (name, coefficient) in form.terms {
            if scaling == Uniform::Known(0) {
                continue;
            }
            terms.insert(name, scaled(coefficient, scaling)?);
        }
        let uniform = match (form.uniform, scaling) {
            (Uniform::Known(a), Uniform::Known(b)) => {
                a.checked_mul(b).map_or(Uniform::Unknown, Uniform::Known)
            }
            _ => Uniform::Unknown,
        };
        Some(IndexForm { terms, uniform })
    }
}

/// `coefficient` scaled by `by`, a nonzero factor; `None` on overflow.
fn scaled(coefficient: Coefficient, by: Uniform) -> Option<Coefficient> {
    match (coefficient, by) {
        (Coefficient::Known(a), Uniform::Known(b)) => a.checked_mul(b).map(Coefficient::Known),
        (Coefficient::Known(_) | Coefficient::Symbolic, _) => Some(Coefficient::Symbolic),
    }
}

/// What a kernel body knows about its locals while its writes are checked:
/// the ones not one per thread in any sense a form can say (a buffer read, a
/// nested loop's variable, a place an `out` argument wrote), and the form of
/// each other local bound to an index expression. A name in neither is a
/// value the body did not compute, the same for every thread.
#[derive(Debug, Default, Clone)]
pub(super) struct Derivations {
    tainted: HashSet<String>,
    forms: HashMap<String, IndexForm>,
}

impl Derivations {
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

    /// Binds `name` to the form of `value`, or marks it when `value` has none.
    pub(super) fn bind(&mut self, name: &str, value: &Expression) {
        let form = self.form_of(value);
        self.set(name, form);
    }

    /// Binds `name` to its own form combined with `value`'s by `op`, as a
    /// compound assignment (`name op= value`) does.
    pub(super) fn bind_compound(&mut self, name: &str, op: BinaryOp, value: &Expression) {
        let form = (self.form_of_name(name).zip(self.form_of(value)))
            .and_then(|(own, value)| combined(own, op, value));
        self.set(name, form);
    }

    /// Binds `name` to a value the same for every thread that no literal
    /// pins: a pattern binding of a value every thread shares.
    pub(super) fn bind_uniform(&mut self, name: &str) {
        self.set(name, Some(IndexForm::uniform(Uniform::Unknown)));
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
            let form = forms.and_then(|forms| IndexForm::joined(&forms, choice));
            self.set(name, form);
        }
    }

    /// Whether `expr` is the same for every thread: built from literals,
    /// launch dimensions and locals no coordinate feeds.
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

    /// Binds each of `names` to a coordinate of its own: the variables of a
    /// `forall` pass.
    pub(super) fn bind_coordinates<'n>(&mut self, names: impl IntoIterator<Item = &'n String>) {
        for name in names {
            self.forms.insert(name.clone(), IndexForm::coordinate(name));
        }
    }

    /// Whether a write at `index` is one per thread.
    pub(super) fn is_one_per_thread(&self, index: &Expression) -> bool {
        self.form_of(index)
            .is_some_and(|form| form.is_one_per_thread())
    }

    /// The affine form of `expr` over the thread coordinates; `None` for an
    /// expression that is none.
    fn form_of(&self, expr: &Expression) -> Option<IndexForm> {
        match &expr.node {
            ExpressionKind::Literal(Literal::Integer(value)) => {
                Some(IndexForm::uniform(Uniform::Known(value.to_i128())))
            }
            ExpressionKind::Identifier(name, _) => self.form_of_name(name),
            ExpressionKind::Member(..) => kernel_member_form(expr),
            ExpressionKind::Cast(inner, _) => self.form_of(inner),
            ExpressionKind::Unary(UnaryOp::Plus, inner) => self.form_of(inner),
            ExpressionKind::Unary(UnaryOp::Negate, inner) => {
                let negated = IndexForm::uniform(Uniform::Known(-1));
                self.form_of(inner)?.times(negated)
            }
            ExpressionKind::Binary(lhs, op, rhs) => {
                combined(self.form_of(lhs)?, *op, self.form_of(rhs)?)
            }
            _ => None,
        }
    }

    /// The form of the local or parameter `name`.
    fn form_of_name(&self, name: &str) -> Option<IndexForm> {
        if self.tainted.contains(name) {
            return None;
        }
        Some(
            (self.forms.get(name).cloned()).unwrap_or_else(|| IndexForm::uniform(Uniform::Unknown)),
        )
    }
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

/// The form of a member access rooted at the `kernel` context: a coordinate
/// of its own for a thread's position (`kernel.global_idx.x`), a uniform
/// value for a launch dimension (`kernel.block_dim.x`); `None` for any other
/// member access.
fn kernel_member_form(expr: &Expression) -> Option<IndexForm> {
    let path = kernel_member_path(expr)?;
    let is_uniform = (path.iter()).any(|member| UNIFORM_KERNEL_MEMBERS.contains(member));
    Some(if is_uniform {
        IndexForm::uniform(Uniform::Unknown)
    } else {
        IndexForm::coordinate(&format!("kernel.{}", path.join(".")))
    })
}

/// The members a member access rooted at the `kernel` context names, outermost
/// first; `None` when it is rooted elsewhere.
fn kernel_member_path(expr: &Expression) -> Option<Vec<&str>> {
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
