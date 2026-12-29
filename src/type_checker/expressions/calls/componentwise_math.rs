// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A scalar math function applied to each component of a compiler-known
//! vector: `floor`, `ceil`, `fract`, `sqrt`, `abs`, `min`, `max` and `clamp`.
//!
//! The call is typed at the vector. Every other argument is the same vector
//! or a number, which applies to every component, as an arithmetic operator
//! reads a number beside a vector. A vector whose component the scalar
//! function does not take is left to the scalar signature, which refuses it
//! for the reason it refuses that component: `floor` of a `Vec2<i32>` as
//! `floor` of an `i32`.

use crate::ast::factory::make_type;
use crate::ast::math_intrinsic::ComponentwiseForm;
use crate::ast::types::{Type, TypeKind};
use crate::ast::Expression;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::operators::vector_shape;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The type of a call of a math function with a vector it applies to each
    /// component of: the vector's. `None` when the callee is no such
    /// function, the call passes it no vector where it takes one, or the
    /// vector's component is no type the scalar function takes; the call is
    /// then checked against the function's own signature.
    pub(super) fn try_infer_componentwise_math_call(
        &mut self,
        func: &Expression,
        positional_args: &[(&Expression, Type)],
        span: Span,
    ) -> Option<Type> {
        let intrinsic = self.math_intrinsic_callee(func)?;
        let form = intrinsic.componentwise()?;
        if positional_args.len() != form.arity {
            return None;
        }
        let vector_ty = positional_args
            .iter()
            .take(form.vector_positions)
            .map(|(_, ty)| ty)
            .find(|ty| vector_shape(ty).is_some())?;
        let (_, component) = vector_shape(vector_ty)?;
        if !self.takes_component(form, component) {
            return None;
        }
        let function = intrinsic.to_string();
        let role = PartnerRole::beside(form, &function);
        let partners_hold = positional_args
            .iter()
            .all(|(_, partner)| self.check_vector_partner(role, partner, vector_ty, span));
        Some(if partners_hold {
            vector_ty.clone()
        } else {
            make_type(TypeKind::Error)
        })
    }

    /// Whether the scalar function `form` describes takes a `component`: a
    /// float for a function on floats only, any number otherwise.
    fn takes_component(&self, form: ComponentwiseForm, component: &TypeKind) -> bool {
        if form.floats_only {
            Self::is_float_kind(component)
        } else {
            self.is_numeric_type(component)
        }
    }

    /// Whether `partner` may stand beside a `vector_type` in `role`: a
    /// number, which applies to every component alike, or a vector of the
    /// same type, whose component applies to the component at its index.
    /// Reports any other argument and answers `false`; an argument whose type
    /// is not settled yet is left to the check that settles it.
    pub(super) fn check_vector_partner(
        &mut self,
        role: PartnerRole<'_>,
        partner: &Type,
        vector_type: &Type,
        span: Span,
    ) -> bool {
        let is_partner = vector_shape(partner) == vector_shape(vector_type)
            || self.is_numeric(partner)
            || crate::ast::types::is_unresolved(&partner.kind)
            || matches!(partner.kind, TypeKind::Generic(..));
        if !is_partner {
            let message = role.refusal(&spelled(vector_type), &spelled(partner));
            self.report_error(DiagnosticCode::TypVectorBuiltin, message, span);
        }
        is_partner
    }
}

/// The argument standing beside a vector in a call that applies to each of
/// its components, as a refusal of it names it.
#[derive(Clone, Copy)]
pub(super) enum PartnerRole<'f> {
    /// The weight of `mix`.
    MixWeight,
    /// A bound of the function named, beside the vector it bounds.
    Bound(&'f str),
    /// The other argument of the function named, which takes two of one
    /// kind.
    OtherArgument(&'f str),
}

impl<'f> PartnerRole<'f> {
    /// The role of the arguments beside the vector in a call of `function`,
    /// which applies to each component as `form` says.
    fn beside(form: ComponentwiseForm, function: &'f str) -> Self {
        if form.vector_positions > 1 {
            Self::OtherArgument(function)
        } else {
            Self::Bound(function)
        }
    }

    /// The refusal of a `partner` standing in this role beside a `vector`.
    fn refusal(self, vector: &str, partner: &str) -> String {
        match self {
            Self::MixWeight => {
                format!("mix expects its weight to be a number or a {vector}, got {partner}")
            }
            Self::Bound(function) => {
                format!("{function} expects each bound to be a number or a {vector}, got {partner}")
            }
            Self::OtherArgument(function) => format!(
                "{function} expects its other argument to be a number or a {vector}, got {partner}"
            ),
        }
    }
}
