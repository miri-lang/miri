// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The type the branches of an `if` or a `match` read as a value are held at.
//!
//! The branches agree on a type among themselves where they can. Where they
//! cannot and the value goes to a place that declares a type, each branch is
//! a value stored in that place: a bare value beside a `None` is wrapped for
//! the optional declared there, a narrower number is widened, and two
//! subclasses meet at the declared base class. A branch the place cannot hold
//! is refused against the declaration, as it would be were it stored alone.

use crate::ast::factory::make_type;
use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind, Statement};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::collections::{
    fill_open_arguments, holder_candidates, is_bare_none, value_spelling,
};
use crate::type_checker::expressions::position_joins::JoinedPart;
use crate::type_checker::expressions::types::{
    yielded_expression, yielded_expressions, yielded_span,
};
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::TypeChecker;

/// One branch of an `if` or a `match` read as a value.
pub(crate) struct BranchValue<'e> {
    /// The expression the branch is typed by, or `None` for a branch ending
    /// on an `if` statement, whose own branches were held at its type.
    value: Option<&'e Expression>,
    /// Every expression the branch yields its value through.
    yielded: Vec<&'e Expression>,
    ty: Type,
    span: Span,
}

impl<'e> BranchValue<'e> {
    /// The assignment the branch ends on, which yields no value.
    fn assignment(&self) -> Option<&'e Expression> {
        self.value
            .filter(|value| matches!(value.node, ExpressionKind::Assignment(..)))
    }

    /// The branch `value`, typed `ty`, of a conditional expression.
    pub(crate) fn of_expression(value: &'e Expression, ty: Type) -> Self {
        Self {
            value: Some(value),
            yielded: vec![value],
            ty,
            span: value.span,
        }
    }

    /// The branch whose body is `body`, which yields a value of `ty`.
    pub(crate) fn of_statement(body: &'e Statement, ty: Type) -> Self {
        Self {
            value: yielded_expression(body),
            yielded: yielded_expressions(body),
            ty,
            span: yielded_span(body),
        }
    }
}

/// The type a refused branch does not yield, and what settled it.
enum Expected<'t> {
    /// The place the value goes to declares it.
    Declared(&'t Type),
    /// No place declares one, and the other branches agree on it.
    Agreed(&'t Type),
}

/// A branch, by its position, that does not yield the type the branches
/// before it agreed on.
struct Disagreement {
    position: usize,
    agreed: Type,
}

impl TypeChecker {
    /// The type `branches` are held at, each value recorded at it. Branches
    /// that yield nothing are skipped; if every one does, the type is Void.
    /// A branch ending on an assignment yields nothing either, and is
    /// refused for reading the assignment's value rather than for its type.
    ///
    /// `format_message` words a refusal from the type expected and the type
    /// found, at the span of the branch refused.
    pub(crate) fn join_branches(
        &mut self,
        mut branches: Vec<BranchValue<'_>>,
        format_message: impl Fn(&str, &str) -> String,
        context: &mut Context,
    ) -> Type {
        for assignment in branches.iter().filter_map(|branch| branch.assignment()) {
            self.refuse_assigning_branch(assignment);
        }
        branches.retain(|branch| {
            !matches!(branch.ty.kind, TypeKind::Void) && branch.assignment().is_none()
        });
        let declared = (context.declared_literal.clone())
            .filter(|declared| !matches!(declared.kind, TypeKind::Void));
        if let Some(declared) = &declared {
            self.settle_branch_numbers(&mut branches, declared, context);
        }
        let (agreed, disagreements) =
            self.agreed_branch_type(&branches, declared.is_some(), context);
        let joined = match declared {
            Some(declared) if !disagreements.is_empty() => {
                self.hold_branches_at(&branches, &declared, &format_message, context);
                declared
            }
            Some(_) | None if disagreements.is_empty() => agreed,
            Some(_) | None => {
                let parts: Vec<JoinedPart<'_>> = (branches.iter())
                    .map(|branch| (branch.value, &branch.ty))
                    .collect();
                if let Some(joined) = self.hold_at_position_join(&parts, context) {
                    joined
                } else {
                    for Disagreement { position, agreed } in &disagreements {
                        self.refuse_branch_type(
                            Expected::Agreed(agreed),
                            &branches[*position],
                            &format_message,
                        );
                    }
                    agreed
                }
            }
        };
        let yielded: Vec<&Expression> = (branches.iter())
            .flat_map(|branch| branch.yielded.iter().copied())
            .collect();
        self.record_joined_values(&yielded, &joined, context);
        joined
    }

    /// Records each number literal a branch is, where an optional is
    /// `declared`, at the width of the payload it is wrapped as, and each
    /// number written in the source a branch is, where a number width is
    /// `declared`, at that width, as each would be stored there alone: a
    /// fraction, an untyped `const` or arithmetic of such numbers beside an
    /// `f32` value is then an `f32` whichever branch comes first.
    ///
    /// TODO: a branch that is a present value of a number (`Some(5)`) is not
    /// settled here, so `let y i8? = if c: Some(5) else: Some(1)` is refused
    /// as an `int?`, though `let y i8? = Some(5)` is accepted.
    fn settle_branch_numbers(
        &mut self,
        branches: &mut [BranchValue<'_>],
        declared: &Type,
        context: &Context,
    ) {
        let TypeKind::Option(payload) = &declared.kind else {
            self.settle_written_numbers_at(branches, declared, context);
            return;
        };
        for branch in branches {
            let Some(value) = branch.value else {
                continue;
            };
            if self.literal_takes_width(value, &branch.ty, payload) {
                self.record_literal_at_width(value, &branch.ty, payload, context);
                if let Some(settled) = self.get_type(value.id) {
                    branch.ty = settled.clone();
                }
            }
        }
    }

    /// Records each of `branches` that is a number written in the source at
    /// `width`, the number type of the place the value goes to, through the
    /// walks a value stored there alone takes; a branch they leave alone, a
    /// value that already has a width above all, keeps its type.
    fn settle_written_numbers_at(
        &mut self,
        branches: &mut [BranchValue<'_>],
        width: &Type,
        context: &Context,
    ) {
        for branch in branches {
            let Some(value) = branch.value else {
                continue;
            };
            let settled = (self.widen_int_literals(value, width, &branch.ty, context))
                .or_else(|| self.narrow_float_literals(value, width, &branch.ty, context));
            if let Some(settled) = settled {
                branch.ty = settled;
            }
        }
    }

    /// The type `branches` agree on among themselves, and each branch that
    /// does not yield it.
    ///
    /// The first branch that names a type seeds it: a bare `None` names no
    /// payload, so the first other branch seeds it wherever the `None`
    /// stands, and the `None` is that optional's absent value. Where no type
    /// is declared and the seed does not hold every branch, the first branch
    /// whose type does is the type they agree on: `7` then `Some(2)` agree on
    /// `int?` as `Some(2)` then `7` do, a subclass then its base class on the
    /// base, an `f32` then a `float` on `float`.
    fn agreed_branch_type(
        &self,
        branches: &[BranchValue<'_>],
        is_declared: bool,
        context: &Context,
    ) -> (Type, Vec<Disagreement>) {
        let seed = (branches.iter())
            .find(|branch| !is_bare_none(&branch.ty))
            .or(branches.first());
        let Some(seed) = seed else {
            return (make_type(TypeKind::Void), Vec::new());
        };
        let from_seed = self.agreed_from(seed, branches, context);
        if from_seed.1.is_empty() || is_declared {
            return from_seed;
        }
        (holder_candidates(branches.iter().map(|branch| &branch.ty)).into_iter())
            .map(|holder| self.agreed_from(&branches[holder], branches, context))
            .find(|(_, disagreements)| disagreements.is_empty())
            .unwrap_or(from_seed)
    }

    /// The type `branches` agree on, seeded by `seed`'s, and each branch that
    /// does not yield it.
    fn agreed_from(
        &self,
        seed: &BranchValue<'_>,
        branches: &[BranchValue<'_>],
        context: &Context,
    ) -> (Type, Vec<Disagreement>) {
        let mut agreed = seed.ty.clone();
        let mut disagreements = Vec::new();
        for (position, branch) in branches.iter().enumerate() {
            if !self.are_compatible(&agreed, &branch.ty, context) {
                disagreements.push(Disagreement {
                    position,
                    agreed: agreed.clone(),
                });
            }
            // A branch built by a variant constructor binds only what its
            // payload names (`E.L(s)` is an `E<String, B>`); the other
            // branches bind the rest, and the value the whole expression
            // yields is laid out at all of them. A bare `None` names no
            // payload, so it binds nothing: the `T` of a `T?` stays open.
            if !is_bare_none(&branch.ty) {
                agreed = fill_open_arguments(&agreed, &branch.ty);
            }
        }
        (agreed, disagreements)
    }

    /// Holds each of `branches` at `declared`, the type of the place the value
    /// goes to, and refuses each the place cannot hold.
    fn hold_branches_at(
        &mut self,
        branches: &[BranchValue<'_>],
        declared: &Type,
        format_message: &impl Fn(&str, &str) -> String,
        context: &mut Context,
    ) {
        for branch in branches {
            if !self.part_is_held_at(branch.value, &branch.ty, declared, context) {
                self.refuse_branch_type(Expected::Declared(declared), branch, format_message);
            }
        }
    }

    /// Whether the place `declared` is the type of can hold `value`, typed
    /// `ty`, recorded at the width or type arguments it is built at there.
    /// A `value` of `None` is a branch ending on an `if` statement, held only
    /// where its type already is.
    pub(crate) fn part_is_held_at(
        &mut self,
        value: Option<&Expression>,
        ty: &Type,
        declared: &Type,
        context: &mut Context,
    ) -> bool {
        let holder = Self::lifted_part_holder(ty, declared);
        if self.are_compatible(holder, ty, context) {
            return true;
        }
        let Some(value) = value else {
            return false;
        };
        if self.part_fits_declared(value, ty, declared, context) {
            self.record_lifted_part(value, ty, declared, context);
            return true;
        }
        self.accepts_value_at(holder, ty, Some(value), context)
    }

    /// Refuses `branch` where the whole expression yields `expected`. A bare
    /// `None` beside a bare value no place declares a type for is repaired by
    /// making the value optional, never by naming the `void?` a `None` is
    /// typed alone.
    fn refuse_branch_type(
        &mut self,
        expected: Expected<'_>,
        branch: &BranchValue<'_>,
        format_message: &impl Fn(&str, &str) -> String,
    ) {
        let (expected, repair) = match expected {
            Expected::Declared(declared) => (
                declared,
                format!(
                    "which goes to a place declared `{}`, so make this one yield a value it \
                     can hold",
                    spelled(declared)
                ),
            ),
            Expected::Agreed(agreed) if is_bare_none(&branch.ty) => (
                agreed,
                format!(
                    "so write the other branches' values as `Some(..)`, and the whole \
                     expression is then `{}?`",
                    spelled(agreed)
                ),
            ),
            Expected::Agreed(agreed) => (
                agreed,
                format!("so make this one yield a `{}` too", spelled(agreed)),
            ),
        };
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format_message(&value_spelling(expected), &value_spelling(&branch.ty)),
            branch.span,
            TypeSides::of(expected, &branch.ty),
            format!("every branch yields the value of the whole expression, {repair}"),
        );
    }
}
