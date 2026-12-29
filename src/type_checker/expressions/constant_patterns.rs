// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name in a match arm that names a constant.
//!
//! A bare name in a pattern binds the value it stands for, unless it names a
//! `const` in scope: then the arm compares the value with the constant, as
//! the literal the constant holds would, at any depth and in any alternative.
//! The name is resolved once, when its `match` is checked, exactly as an
//! expression reading it there would be, so a constant another module
//! exports compares wherever the program imported it.
//!
//! The decision is written into the arms once every body is checked
//! ([`TypeChecker::write_constant_patterns`]): the name becomes the value it
//! compares with, so every later reader of the arm, MIR lowering included,
//! reads a literal pattern and never resolves the name again.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::match_visit::visit_matches_mut;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::Program;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::TypeChecker;

/// A match's arms as the checker reads them: each branch beside the patterns
/// it is matched by, a name that names a constant replaced by its value.
#[derive(Clone, Copy)]
pub(crate) struct Arms<'a> {
    pub(crate) branches: &'a [MatchBranch],
    /// The patterns of every branch, in order, when an arm names a constant.
    compared: Option<&'a [Vec<Pattern>]>,
}

impl<'a> Arms<'a> {
    pub(crate) fn new(branches: &'a [MatchBranch], compared: Option<&'a [Vec<Pattern>]>) -> Self {
        Self { branches, compared }
    }

    /// Each branch beside the patterns it is matched by.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'a MatchBranch, &'a [Pattern])> + 'a {
        let compared = self.compared;
        self.branches
            .iter()
            .enumerate()
            .map(move |(index, branch)| {
                let patterns = compared
                    .and_then(|compared| compared.get(index))
                    .map_or(branch.patterns.as_slice(), Vec::as_slice);
                (branch, patterns)
            })
    }
}

/// The matches whose arms name a constant, by the id of each `match`.
#[derive(Debug, Default)]
pub(crate) struct ComparedConstants {
    /// Every arm's patterns, each name that names a constant replaced by the
    /// constant's value.
    patterns: HashMap<usize, Vec<Vec<Pattern>>>,
    /// The constants the arms name, which the hygiene checks still count as
    /// read once the names are replaced.
    names: HashMap<usize, Vec<String>>,
}

impl ComparedConstants {
    /// The constants the arms of the `match` `id` compare with.
    pub(crate) fn names_in(&self, id: usize) -> &[String] {
        self.names.get(&id).map_or(&[], Vec::as_slice)
    }
}

/// The arms of one `match` with every constant they name resolved.
#[derive(Default)]
pub(crate) struct ResolvedArms {
    patterns: Vec<Vec<Pattern>>,
    names: Vec<String>,
}

impl ResolvedArms {
    /// The patterns of every arm, when one names a constant.
    pub(crate) fn compared(&self) -> Option<&[Vec<Pattern>]> {
        (!self.names.is_empty()).then_some(self.patterns.as_slice())
    }
}

impl TypeChecker {
    /// The arms of `branches` with every name that names a constant in
    /// scope replaced by the constant's value. A constant holding a value no
    /// pattern can compare with, an array, is refused at its arm and left
    /// to bind, so nothing else is reported through it.
    pub(super) fn resolve_constant_patterns(
        &mut self,
        branches: &[MatchBranch],
        match_span: Span,
        context: &Context,
    ) -> ResolvedArms {
        let mut resolved = ResolvedArms::default();
        for branch in branches {
            let patterns = (branch.patterns.iter().enumerate())
                .map(|(index, pattern)| {
                    let span = branch.pattern_span(index).unwrap_or(match_span);
                    self.compared_pattern(pattern, (span, &mut resolved.names), context)
                })
                .collect();
            resolved.patterns.push(patterns);
        }
        resolved
    }

    /// Records the arms of the `match` `id` as `resolved` gives them, when an
    /// arm names a constant.
    pub(super) fn record_constant_patterns(&mut self, id: usize, resolved: ResolvedArms) {
        if resolved.names.is_empty() {
            return;
        }
        let compared = &mut self.compared_constants;
        compared.patterns.insert(id, resolved.patterns);
        compared.names.insert(id, resolved.names);
    }

    /// Writes every recorded decision into the arms of `program` and of the
    /// modules it imports: each name that names a constant becomes the value
    /// it compares with.
    pub(crate) fn write_constant_patterns(&mut self, program: &mut Program) {
        let patterns = std::mem::take(&mut self.compared_constants.patterns);
        if patterns.is_empty() {
            return;
        }
        let mut write = |id: usize, branches: &mut [MatchBranch]| {
            let Some(arms) = patterns.get(&id) else {
                return;
            };
            for (branch, arm) in branches.iter_mut().zip(arms) {
                branch.patterns.clone_from(arm);
            }
        };
        visit_matches_mut(&mut program.body, &mut write);
        visit_matches_mut(&mut self.imported_statements, &mut write);
    }

    /// `pattern` with every name in it that names a constant replaced by the
    /// constant's value, each such name pushed onto `names`; a refusal points
    /// at `span`, the arm's pattern.
    fn compared_pattern(
        &mut self,
        pattern: &Pattern,
        (span, names): (Span, &mut Vec<String>),
        context: &Context,
    ) -> Pattern {
        match pattern {
            Pattern::Identifier(name) => {
                let Some(info) = self.visible_constant(name, context) else {
                    return pattern.clone();
                };
                let Some(value) = constant_pattern(&info) else {
                    self.refuse_uncomparable_constant(name, span);
                    return pattern.clone();
                };
                names.push(name.clone());
                value
            }
            Pattern::Tuple(parts) => Pattern::Tuple(
                (parts.iter())
                    .map(|part| self.compared_pattern(part, (span, &mut *names), context))
                    .collect(),
            ),
            Pattern::EnumVariant(variant, payloads) => Pattern::EnumVariant(
                variant.clone(),
                (payloads.iter())
                    .map(|payload| self.compared_pattern(payload, (span, &mut *names), context))
                    .collect(),
            ),
            Pattern::Literal(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => pattern.clone(),
        }
    }

    /// The constant `name` reads where it is written, as an expression
    /// reading it there would find it; `None` when it names something else,
    /// or a constant another module keeps private.
    fn visible_constant(&self, name: &str, context: &Context) -> Option<SymbolInfo> {
        let info = self.resolve_value_name(name, context)?;
        (info.is_constant && self.check_visibility(&info.visibility, &info.module))
            .then(|| info.clone())
    }

    /// Refuses the constant `name`, written as the pattern at `span`, whose
    /// value no pattern can compare with.
    fn refuse_uncomparable_constant(&mut self, name: &str, span: Span) {
        self.report_error_with_help(
            DiagnosticCode::TypPatternMatch,
            format!(
                "'{name}' names a constant holding an array, which a pattern cannot compare with"
            ),
            span,
            format!("compare in a guard instead: 'value if value == {name}'."),
        );
    }
}

/// The pattern comparing with the value the constant `info` describes holds:
/// its literal, or a tuple of them; `None` for an array, or a constant
/// already refused for having no value.
fn constant_pattern(info: &SymbolInfo) -> Option<Pattern> {
    if let Some(literal) = &info.value {
        return Some(Pattern::Literal(literal.clone()));
    }
    value_pattern(info.aggregate_value.as_deref()?)
}

/// The pattern comparing with `value`, a constant's value written as its
/// literals.
fn value_pattern(value: &Expression) -> Option<Pattern> {
    match &value.node {
        ExpressionKind::Literal(literal) => Some(Pattern::Literal(literal.clone())),
        ExpressionKind::Tuple(items) => items
            .iter()
            .map(value_pattern)
            .collect::<Option<_>>()
            .map(Pattern::Tuple),
        ExpressionKind::Identifier(..)
        | ExpressionKind::Binary(..)
        | ExpressionKind::Logical(..)
        | ExpressionKind::Unary(..)
        | ExpressionKind::Assignment(..)
        | ExpressionKind::Conditional(..)
        | ExpressionKind::Range(..)
        | ExpressionKind::Guard(..)
        | ExpressionKind::Member(..)
        | ExpressionKind::Index(..)
        | ExpressionKind::Call(..)
        | ExpressionKind::ImportPath(..)
        | ExpressionKind::Type(..)
        | ExpressionKind::GenericType(..)
        | ExpressionKind::TypeDeclaration(..)
        | ExpressionKind::EnumValue(..)
        | ExpressionKind::StructMember(..)
        | ExpressionKind::Lambda(..)
        | ExpressionKind::List(..)
        | ExpressionKind::Array(..)
        | ExpressionKind::Map(..)
        | ExpressionKind::Set(..)
        | ExpressionKind::Match(..)
        | ExpressionKind::FormattedString(..)
        | ExpressionKind::NamedArgument(..)
        | ExpressionKind::Super
        | ExpressionKind::Block(..)
        | ExpressionKind::Cast(..) => None,
    }
}
