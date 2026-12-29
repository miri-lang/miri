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
//! A constant holding an array, or a tuple holding one, has no literal a
//! pattern could write; its arm compares with `==` in the arm's guard
//! instead ([`super::constant_guards`]).
//!
//! The decision is written into the arms once every body is checked
//! ([`TypeChecker::write_constant_patterns`]): the name becomes the value it
//! compares with, or a binding the guard compares, so every later reader of
//! the arm, MIR lowering included, reads a literal pattern or a guard and
//! never resolves the name again.
//!
//! A value an arm compares at a place holding an optional is written inside
//! the optional's present variant in the same pass
//! ([`super::optional_arms`]), after the constants are resolved and before a
//! constant no pattern can spell becomes its guard.

use std::collections::HashMap;

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::match_visit::visit_matches_mut;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::types::Type;
use crate::ast::Program;
use crate::diagnostics::DiagnosticCode;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::expressions::constant_guards::{guarded_arm, GuardedArm};
use crate::type_checker::TypeChecker;

/// A match's arms as the checker reads them: each branch beside the patterns
/// it is matched by and its guard, a name that names a constant replaced by
/// its value or compared in the guard, and a value compared at an optional
/// place written inside the present variant.
#[derive(Clone, Copy)]
pub(crate) struct Arms<'a> {
    pub(crate) branches: &'a [MatchBranch],
    /// Every branch as resolved, in order, when an arm names a constant or
    /// compares a value at an optional place.
    compared: Option<&'a [ResolvedArm]>,
}

impl<'a> Arms<'a> {
    pub(crate) fn new(branches: &'a [MatchBranch], compared: Option<&'a [ResolvedArm]>) -> Self {
        Self { branches, compared }
    }

    /// Each branch beside the patterns it is matched by and its guard.
    pub(crate) fn iter(&self) -> impl Iterator<Item = ArmView<'a>> + 'a {
        let compared = self.compared;
        (self.branches.iter().enumerate()).map(move |(index, branch)| {
            let resolved = compared.and_then(|compared| compared.get(index));
            ArmView {
                branch,
                patterns: resolved.map_or(branch.patterns.as_slice(), |arm| &arm.patterns),
                guard: (resolved.and_then(|arm| arm.guard.as_deref())).or(branch.guard.as_deref()),
            }
        })
    }
}

/// One arm as the checker reads it.
#[derive(Clone, Copy)]
pub(crate) struct ArmView<'a> {
    pub(crate) branch: &'a MatchBranch,
    /// The patterns the arm is matched by.
    pub(crate) patterns: &'a [Pattern],
    /// The guard the arm must pass, comparisons with constants included.
    pub(crate) guard: Option<&'a Expression>,
}

/// One arm with every constant it names resolved.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedArm {
    /// The arm's patterns, each name that names a constant replaced by the
    /// constant's value or by a binding its guard compares, and each value
    /// compared at an optional place inside the present variant.
    patterns: Vec<Pattern>,
    /// The guard comparing those bindings, then the arm's own; `None` when
    /// the arm keeps the guard it was written with.
    guard: Option<Box<Expression>>,
}

/// The matches whose arms name a constant or compare a value at an optional
/// place, by the id of each `match`.
#[derive(Debug, Default)]
pub(crate) struct ComparedConstants {
    /// Every arm as resolved.
    arms: HashMap<usize, Vec<ResolvedArm>>,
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
    arms: Vec<ResolvedArm>,
    names: Vec<String>,
    /// Whether an arm compares a value at an optional place, so it is
    /// written inside the present variant.
    lifted: bool,
}

impl ResolvedArms {
    /// Whether an arm differs from the one written: it names a constant or
    /// compares a value at an optional place.
    fn is_rewritten(&self) -> bool {
        self.lifted || !self.names.is_empty()
    }

    /// Every arm as resolved, when one differs from the one written.
    pub(crate) fn compared(&self) -> Option<&[ResolvedArm]> {
        self.is_rewritten().then_some(self.arms.as_slice())
    }
}

impl TypeChecker {
    /// The arms of `branches`, the arms of the `match` `id` over a
    /// `subject`, with every name that names a constant in scope replaced by
    /// the constant's value, or compared in the arm's guard when no pattern
    /// can spell its value, and every value compared at an optional place
    /// written inside the present variant.
    ///
    /// A `match` checked again, as a body checked once more, reads the arms
    /// it was first given, so the comparisons it guards with keep the
    /// expressions whose types were recorded.
    pub(super) fn resolve_constant_patterns(
        &mut self,
        (id, branches): (usize, &[MatchBranch]),
        (match_span, subject): (Span, &Type),
        context: &Context,
    ) -> ResolvedArms {
        let compared = &self.compared_constants;
        if let Some(arms) = compared.arms.get(&id) {
            let names = compared.names.get(&id).cloned().unwrap_or_default();
            return ResolvedArms {
                arms: arms.clone(),
                names,
                lifted: true,
            };
        }
        let mut resolved = ResolvedArms::default();
        for (index, branch) in branches.iter().enumerate() {
            let prefix = format!("$compared{id}_{index}_");
            let arm = self.resolved_arm(
                branch,
                (match_span, subject, &prefix),
                &mut resolved,
                context,
            );
            resolved.arms.push(arm);
        }
        resolved
    }

    /// `branch`, an arm over a `subject`, with every name that names a
    /// constant resolved, each pushed onto the names `resolved` holds, and
    /// every value compared at an optional place lifted into the present
    /// variant; a fresh binding the guard compares is named `prefix` and a
    /// number.
    fn resolved_arm(
        &mut self,
        branch: &MatchBranch,
        (match_span, subject, prefix): (Span, &Type, &str),
        resolved: &mut ResolvedArms,
        context: &Context,
    ) -> ResolvedArm {
        let mut equated = Vec::new();
        let compared: Vec<Pattern> = (branch.patterns.iter())
            .map(|pattern| {
                self.compared_pattern(pattern, (&mut resolved.names, &mut equated), context)
            })
            .collect();
        let patterns: Vec<Pattern> = (compared.into_iter())
            .map(|pattern| {
                self.lifted_pattern(pattern, (subject, &equated), &mut resolved.lifted, context)
            })
            .collect();
        if equated.is_empty() {
            return ResolvedArm {
                patterns,
                guard: None,
            };
        }
        match guarded_arm((branch, &patterns), match_span, &equated, prefix) {
            Some(GuardedArm { patterns, guard }) => ResolvedArm { patterns, guard },
            None => {
                let span = branch.pattern_span(0).unwrap_or(match_span);
                self.refuse_compared_alternatives(&equated, span);
                ResolvedArm {
                    patterns: (patterns.iter())
                        .map(|pattern| without_names(pattern, &equated))
                        .collect(),
                    guard: None,
                }
            }
        }
    }

    /// Records the arms of the `match` `id` as `resolved` gives them, when an
    /// arm differs from the one written.
    pub(super) fn record_constant_patterns(&mut self, id: usize, resolved: ResolvedArms) {
        if !resolved.is_rewritten() {
            return;
        }
        let compared = &mut self.compared_constants;
        compared.arms.insert(id, resolved.arms);
        compared.names.insert(id, resolved.names);
    }

    /// Writes every recorded decision into the arms of `program` and of the
    /// modules it imports: each name that names a constant becomes the value
    /// it compares with, and each value compared at an optional place is
    /// written inside the present variant.
    pub(crate) fn write_constant_patterns(&mut self, program: &mut Program) {
        let resolved = std::mem::take(&mut self.compared_constants.arms);
        if resolved.is_empty() {
            return;
        }
        let mut write = |id: usize, branches: &mut [MatchBranch]| {
            let Some(arms) = resolved.get(&id) else {
                return;
            };
            for (branch, arm) in branches.iter_mut().zip(arms) {
                branch.patterns.clone_from(&arm.patterns);
                branch.pattern_spans.truncate(arm.patterns.len());
                if let Some(guard) = &arm.guard {
                    branch.guard = Some(guard.clone());
                }
            }
        };
        visit_matches_mut(&mut program.body, &mut write);
        visit_matches_mut(&mut self.imported_statements, &mut write);
    }

    /// `pattern` with every name in it that names a constant replaced by the
    /// constant's value, each such name pushed onto `names`. A constant no
    /// pattern can spell keeps its name, which is pushed onto `equated` too.
    fn compared_pattern(
        &mut self,
        pattern: &Pattern,
        (names, equated): (&mut Vec<String>, &mut Vec<String>),
        context: &Context,
    ) -> Pattern {
        match pattern {
            Pattern::Identifier(name) => {
                let Some(info) = self.visible_constant(name, context) else {
                    return pattern.clone();
                };
                names.push(name.clone());
                constant_pattern(&info).unwrap_or_else(|| {
                    equated.push(name.clone());
                    pattern.clone()
                })
            }
            Pattern::Tuple(parts) => Pattern::Tuple(
                (parts.iter())
                    .map(|part| self.compared_pattern(part, (&mut *names, &mut *equated), context))
                    .collect(),
            ),
            Pattern::EnumVariant(variant, payloads) => Pattern::EnumVariant(
                variant.clone(),
                (payloads.iter())
                    .map(|payload| {
                        self.compared_pattern(payload, (&mut *names, &mut *equated), context)
                    })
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

    /// Refuses the arm at `span`, whose patterns name `equated`, constants
    /// compared in a guard, but bind a name at a place where the patterns
    /// differ, so no one guard can tell which pattern matched.
    fn refuse_compared_alternatives(&mut self, equated: &[String], span: Span) {
        let name = equated.first().map_or("", String::as_str);
        self.report_error_with_help(
            DiagnosticCode::TypPatternMatch,
            format!(
                "'{name}' names a constant holding an array in an arm of several patterns that \
                 bind names at places where the patterns differ, so the arm cannot tell which \
                 pattern compared equal"
            ),
            span,
            "give each pattern an arm of its own.".to_string(),
        );
    }
}

/// `pattern` with every name in `equated` discarded, for an arm already
/// refused, so nothing else is reported through it.
fn without_names(pattern: &Pattern, equated: &[String]) -> Pattern {
    match pattern {
        Pattern::Identifier(name) if equated.contains(name) => Pattern::Default,
        Pattern::Tuple(parts) => {
            Pattern::Tuple(parts.iter().map(|p| without_names(p, equated)).collect())
        }
        Pattern::EnumVariant(variant, payloads) => Pattern::EnumVariant(
            variant.clone(),
            payloads.iter().map(|p| without_names(p, equated)).collect(),
        ),
        Pattern::Literal(_)
        | Pattern::Identifier(_)
        | Pattern::PlaceBinding(_)
        | Pattern::Regex(_)
        | Pattern::Default
        | Pattern::Member(..) => pattern.clone(),
    }
}

/// The pattern comparing with the value the constant `info` describes holds:
/// its literal, or a tuple of them; `None` for an array or a tuple holding
/// one, which compare with `==`, or a constant already refused for having no
/// value.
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
