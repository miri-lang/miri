// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The one rule that builds a value at the type its position declares.
//!
//! A declaration, a branch or match arm read as a value, an operand of `==`
//! beside an optional, a constructor or call argument, a default parameter
//! value, a variant payload, a collection element and a returned value each
//! declare the type of the value written there. A number written in the
//! source has no width of its own, and a present value built from such
//! numbers (`Some(10)`) has none either, so each takes the declared one: the
//! number moves to the declared width, a bare value or a present value with
//! fewer optional layers than declared is built at the payload it is lifted
//! into, and a variant or a generic struct built in place from written
//! numbers is laid out at the declared type arguments. A value read from
//! elsewhere already has a layout, and is left as it is.

use crate::ast::types::{Type, TypeKind};
use crate::ast::{Expression, ExpressionKind, Literal};
use crate::type_checker::context::Context;
use crate::type_checker::expressions::collections::optional_depth;
use crate::type_checker::written_branches::branch_values;
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// The type `expr`, inferred as `inferred`, is built at where its
    /// position declares `declared`, recorded on `expr` and on every number
    /// written inside it; `None`, with nothing recorded, when nothing in
    /// `expr` takes a type from the declaration.
    ///
    /// An integer literal the declared width cannot hold is recorded at that
    /// width all the same, so the range check refuses it naming the declared
    /// type rather than a mismatch naming the `int` it was read at.
    pub(crate) fn build_at_declared(
        &mut self,
        expr: &Expression,
        inferred: &Type,
        declared: &Type,
        context: &Context,
    ) -> Option<Type> {
        if let Some(built) = self.record_literal_at_width(expr, inferred, declared, context) {
            return Some(built);
        }
        if let Some(values) = branch_values(expr) {
            return self.branches_built_at_declared(expr, &values, declared, context);
        }
        if let Some(built) = self.construction_at_declared(expr, declared, context) {
            return Some(built);
        }
        if let Some(widened) = self.literal_payloads_widen_to(declared, inferred, expr, context) {
            self.record_widened_payloads(expr, widened.clone(), context);
            return Some(widened);
        }
        // A value with fewer optional layers than declared is lifted into the
        // payload, so it is built there: `Some(10)` where an `Option<i8?>` is
        // declared is the `i8?` the outer optional wraps.
        match &declared.kind {
            TypeKind::Option(payload) if optional_depth(inferred) < optional_depth(declared) => {
                self.build_at_declared(expr, inferred, payload, context)
            }
            _ => None,
        }
    }

    /// The type the conditional or match `expr`, whose branches yield
    /// `values`, is built at where `declared` is declared: `declared` itself,
    /// recorded on `expr`, when one branch at least takes a type from the
    /// declaration and every other branch is held there as it is
    /// (`Some(10) if on else None` where an `i8?` is declared); `None` when
    /// no branch takes one, or one the declaration cannot hold.
    fn branches_built_at_declared(
        &mut self,
        expr: &Expression,
        values: &[&Expression],
        declared: &Type,
        context: &Context,
    ) -> Option<Type> {
        let mut is_built = false;
        for value in values {
            let own = self.get_type(value.id)?.clone();
            let held = match self.build_at_declared(value, &own, declared, context) {
                Some(built) => {
                    is_built = true;
                    built
                }
                None => own,
            };
            // A `None` the branch writes is the absent value of whatever
            // optional it is stored as, whichever the branches agreed on.
            let is_none = matches!(value.node, ExpressionKind::Literal(Literal::None))
                && matches!(declared.kind, TypeKind::Option(_));
            if !is_none && !self.are_compatible(declared, &held, context) {
                return None;
            }
        }
        if !is_built {
            return None;
        }
        let built = Type::new(declared.kind.clone(), expr.span);
        self.type_table.types.insert(expr.id, built.clone());
        Some(built)
    }
}
