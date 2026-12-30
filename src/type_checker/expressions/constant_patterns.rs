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
//! instead, or in a test of the pattern naming it when the arm's patterns
//! bind a name where they differ ([`super::constant_guards`]).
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

use crate::ast::expression::Expression;
use crate::ast::match_visit::visit_matches_mut;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::types::Type;
use crate::ast::Program;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::expressions::compared_values::Compared;
use crate::type_checker::expressions::constant_guards::{guarded_arm, AlternativeTest, GuardedArm};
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
                tests: resolved.map_or(&[], |arm| &arm.tests),
                equated: resolved.and_then(|arm| arm.equated.as_ref()),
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
    /// The test each of `patterns` must pass besides its shape, one per
    /// pattern; empty when none has one.
    pub(crate) tests: &'a [Option<AlternativeTest>],
    /// The arm's patterns before the constants no pattern can spell became
    /// comparisons; `None` when it names none.
    pub(crate) equated: Option<&'a EquatedPatterns>,
}

impl<'a> ArmView<'a> {
    /// The patterns that match a value by their shape alone, with no test.
    pub(crate) fn untested_patterns(self) -> impl Iterator<Item = &'a Pattern> + 'a {
        let tests = self.tests;
        (self.patterns.iter().enumerate())
            .filter(move |(index, _)| tests.get(*index).is_none_or(Option::is_none))
            .map(|(_, pattern)| pattern)
    }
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
    /// The test each pattern puts on the bindings it compares, when the
    /// patterns compare in tests of their own rather than in `guard`.
    tests: Vec<Option<AlternativeTest>>,
    /// The arm's patterns before the constants no pattern can spell became
    /// comparisons; `None` when it names none.
    equated: Option<EquatedPatterns>,
}

/// The patterns of an arm naming a constant no pattern can spell, as they
/// compare before each such constant becomes a comparison in the arm's guard
/// or in a pattern's test.
#[derive(Debug, Clone)]
pub(crate) struct EquatedPatterns {
    /// One per written pattern, constants resolved and values compared at an
    /// optional place lifted, each constant no pattern can spell still named.
    pub(crate) patterns: Vec<Pattern>,
    /// The constants no pattern can spell the patterns name, each beside
    /// what it compares; `None` for one refused for holding no value.
    pub(crate) values: Vec<(String, Option<Compared>)>,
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
    /// The tests of each arm's patterns, by arm, for the matches with an arm
    /// whose patterns compare in tests of their own; kept once the arms are
    /// written, for the passes and the lowering that read them.
    tests: HashMap<usize, Vec<Vec<Option<AlternativeTest>>>>,
}

impl ComparedConstants {
    /// The constants the arms of the `match` `id` compare with.
    pub(crate) fn names_in(&self, id: usize) -> &[String] {
        self.names.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The test each pattern of the arm `arm` of the `match` `id` must pass
    /// besides its shape, one per pattern; empty when none has one.
    pub(crate) fn alternative_tests(&self, id: usize, arm: usize) -> &[Option<AlternativeTest>] {
        (self.tests.get(&id))
            .and_then(|arms| arms.get(arm))
            .map_or(&[], Vec::as_slice)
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
        let mut values = Vec::new();
        let compared: Vec<Pattern> = (branch.patterns.iter())
            .map(|pattern| {
                self.compared_pattern(pattern, (&mut resolved.names, &mut values), context)
            })
            .collect();
        let equated: Vec<String> = values.iter().map(|(name, _)| name.clone()).collect();
        let patterns: Vec<Pattern> = (compared.into_iter())
            .map(|pattern| {
                self.lifted_pattern(pattern, (subject, &equated), &mut resolved.lifted, context)
            })
            .collect();
        if equated.is_empty() {
            return ResolvedArm {
                patterns,
                guard: None,
                tests: Vec::new(),
                equated: None,
            };
        }
        let GuardedArm {
            patterns: guarded,
            guard,
            tests,
        } = guarded_arm((branch, &patterns), match_span, &equated, prefix);
        ResolvedArm {
            patterns: guarded,
            guard,
            tests,
            equated: Some(EquatedPatterns { patterns, values }),
        }
    }

    /// Records the arms of the `match` `id` as `resolved` gives them, when an
    /// arm differs from the one written.
    pub(super) fn record_constant_patterns(&mut self, id: usize, resolved: ResolvedArms) {
        if !resolved.is_rewritten() {
            return;
        }
        let compared = &mut self.compared_constants;
        if resolved.arms.iter().any(|arm| !arm.tests.is_empty()) {
            let tests = resolved.arms.iter().map(|arm| arm.tests.clone()).collect();
            compared.tests.insert(id, tests);
        }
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
    /// pattern can spell keeps its name, which is pushed onto `equated` too,
    /// beside the value it holds.
    fn compared_pattern(
        &mut self,
        pattern: &Pattern,
        (names, equated): (&mut Vec<String>, &mut Vec<(String, Option<Compared>)>),
        context: &Context,
    ) -> Pattern {
        match pattern {
            Pattern::Identifier(name) => {
                let Some(info) = self.visible_constant(name, context) else {
                    return pattern.clone();
                };
                names.push(name.clone());
                match constant_value(&info) {
                    Some(Compared::Pattern(value)) => value,
                    held @ (None
                    | Some(
                        Compared::Tuple(_) | Compared::Variant(..) | Compared::Array(_),
                    )) => {
                        equated.push((name.clone(), held));
                        pattern.clone()
                    }
                }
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
}

/// What the constant `info` describes compares: its literal, or the array
/// or tuple it holds; `None` for a constant already refused for having no
/// value. Only an array, or a tuple holding one, is no pattern.
fn constant_value(info: &SymbolInfo) -> Option<Compared> {
    if let Some(literal) = &info.value {
        return Some(Compared::Pattern(Pattern::Literal(literal.clone())));
    }
    Compared::held(info.aggregate_value.as_deref()?)
}
