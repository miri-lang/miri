// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The names a match arm's patterns bind.
//!
//! An arm written as alternatives, `A(x) | B(x)`, runs one body whichever
//! alternative matched, so every name the body can read has to be bound by
//! every alternative, and at one type. A name only some alternatives bind
//! would be read uninitialized on the others; a name bound at two types would
//! be read at the wrong one.

use std::collections::HashMap;

use crate::ast::expression::Expression;
use crate::ast::pattern::Pattern;
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::expressions::constant_patterns::ArmView;
use crate::type_checker::TypeChecker;

/// The names one pattern binds, with what each is bound as.
type Bindings = HashMap<String, SymbolInfo>;

impl TypeChecker {
    /// Check each pattern `arm` is matched by, with every constant it names
    /// resolved, against the subject and bind the names they introduce in the
    /// current scope: `cur` in `Some(var cur)` as a slot of the subject's
    /// payload ([`TypeChecker::check_place_bindings`]).
    ///
    /// Alternatives are checked one at a time, each in a scope of its own, so
    /// what one binds can be compared with what the others bind before the
    /// arm's body sees any of it. The test of a pattern is checked in that
    /// pattern's scope, and the fresh names it compares are the pattern's
    /// own, bound by no other.
    pub(crate) fn check_arm_patterns(
        &mut self,
        arm: ArmView<'_>,
        (subject, subject_type): (&Expression, &Type),
        match_span: Span,
        context: &mut Context,
    ) {
        let ArmView {
            branch,
            patterns,
            tests,
            ..
        } = arm;
        let mut arm_bindings: Option<Bindings> = None;
        for (index, pattern) in patterns.iter().enumerate() {
            // A pattern diagnostic points at the pattern the author wrote, not
            // at the `match` that holds it; the whole-match span stands in only
            // for a branch built programmatically, which has no source text.
            let pattern_span = branch.pattern_span(index).unwrap_or(match_span);
            context.enter_scope();
            let alternatives = patterns.len();
            let checked = (subject, subject_type, pattern);
            self.check_place_bindings(checked, alternatives, pattern_span, context);
            if arm.misfits.iter().any(|misfit| misfit.pattern == index) {
                self.refuse_misfits(arm, (index, pattern), pattern_span, context);
            } else {
                self.check_pattern(
                    pattern,
                    subject_type,
                    context,
                    pattern_span,
                    branch.is_mutable,
                );
            }
            self.record_slot_roots(subject, pattern, context);
            let test = tests.get(index).and_then(Option::as_ref);
            if let Some(test) = test {
                self.check_match_guard(&test.condition, context);
            }
            let bindings = context.scopes.last_mut().map(std::mem::take);
            context.exit_scope();
            let mut bindings = bindings.unwrap_or_default();
            for name in test.iter().flat_map(|test| &test.names) {
                bindings.remove(name);
            }
            match &arm_bindings {
                None => arm_bindings = Some(bindings),
                Some(first) => {
                    self.check_alternative_bindings(first, &bindings, pattern_span, context)
                }
            }
        }
        for (name, info) in arm_bindings.unwrap_or_default() {
            context.define(name, info);
        }
    }

    /// Refuse `pattern`, the one at `index` of `arm`, spanning `span`, for
    /// each constant it names whose type its place cannot hold. Its names
    /// are bound at the error type, so their uses say nothing more.
    fn refuse_misfits(
        &mut self,
        arm: ArmView<'_>,
        (index, pattern): (usize, &Pattern),
        span: Span,
        context: &mut Context,
    ) {
        for misfit in arm.misfits.iter().filter(|misfit| misfit.pattern == index) {
            self.refuse_pattern_type(&misfit.place, &misfit.constant, span);
        }
        self.bind_unresolved_pattern_names(
            std::slice::from_ref(pattern),
            arm.branch.is_mutable,
            context,
        );
    }

    /// Report each name bound by only one of `first` and `other`, and each
    /// name the two bind at different types.
    fn check_alternative_bindings(
        &mut self,
        first: &Bindings,
        other: &Bindings,
        span: Span,
        context: &Context,
    ) {
        // `_` discards the value it stands for, so it binds nothing to agree on.
        let mut names: Vec<&String> = first
            .keys()
            .chain(other.keys())
            .filter(|name| name.as_str() != "_")
            .collect();
        names.sort();
        names.dedup();
        for name in names {
            match (first.get(name), other.get(name)) {
                (Some(a), Some(b)) => {
                    self.check_alternative_binding_type(name, a, b, span, context)
                }
                (Some(_), None) | (None, Some(_)) => self.report_error(
                    DiagnosticCode::TypPatternMatch,
                    format!(
                        "'{name}' is bound in some alternatives of this arm but not in all of them"
                    ),
                    span,
                ),
                (None, None) => {}
            }
        }
    }

    /// Report `name` when the two alternatives bind it at different types.
    fn check_alternative_binding_type(
        &mut self,
        name: &str,
        first: &SymbolInfo,
        other: &SymbolInfo,
        span: Span,
        context: &Context,
    ) {
        let is_unresolved = |info: &SymbolInfo| matches!(info.ty.kind, TypeKind::Error);
        if is_unresolved(first) || is_unresolved(other) {
            return;
        }
        let agree = self.are_compatible(&first.ty, &other.ty, context)
            && self.are_compatible(&other.ty, &first.ty, context);
        if !agree {
            self.report_error(
                DiagnosticCode::TypPatternMatch,
                format!(
                    "'{name}' is bound at {} in one alternative of this arm and at {} in another",
                    spelled(&first.ty),
                    spelled(&other.ty)
                ),
                span,
            );
        }
    }
}
