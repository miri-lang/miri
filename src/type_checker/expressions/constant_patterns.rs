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
//! A float an arm compares is written at the width of the place it is
//! matched at, in the same walk, as a number stored there is: `0.1:` over an
//! `f32` compares with the `f32` nearest 0.1, and so does a constant declared
//! without a type. A constant declared with a type keeps it, so one the place
//! cannot hold is refused, as storing it there is.
//!
//! A value an arm compares at a place holding an optional is written inside
//! the optional's present variant in the same pass
//! ([`super::optional_arms`]), after the constants are resolved and before a
//! constant no pattern can spell becomes its guard.

use std::collections::HashMap;

use crate::ast::expression::Expression;
use crate::ast::literal::Literal;
use crate::ast::match_visit::visit_matches_mut;
use crate::ast::pattern::{MatchBranch, Pattern};
use crate::ast::types::{Type, TypeKind};
use crate::ast::Program;
use crate::error::syntax::Span;
use crate::type_checker::context::{Context, SymbolInfo};
use crate::type_checker::expressions::compared_values::Compared;
use crate::type_checker::expressions::constant_guards::{guarded_arm, AlternativeTest, GuardedArm};
use crate::type_checker::float_literal_ranges::float_width_holds;
use crate::type_checker::float_literals::{is_float_width, width_for_target};
use crate::type_checker::source_arithmetic::takes_width;
use crate::type_checker::statements::constant_operators::held_at;
use crate::type_checker::TypeChecker;

/// A match's arms as the checker reads them: each branch beside the patterns
/// it is matched by and its guard, a name that names a constant replaced by
/// its value or compared in the guard, a float written at the width of its
/// place, and a value compared at an optional place written inside the
/// present variant.
#[derive(Clone, Copy)]
pub(crate) struct Arms<'a> {
    pub(crate) branches: &'a [MatchBranch],
    /// Every branch as resolved, in order, when an arm differs from the one
    /// written.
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
                misfits: resolved.map_or(&[], |arm| &arm.misfits),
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
    /// The constants the arm names whose type their place cannot hold.
    pub(crate) misfits: &'a [ConstantMisfit],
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
    /// The constants the arm names whose type their place cannot hold.
    misfits: Vec<ConstantMisfit>,
}

/// A float an arm compares by naming a constant whose type is wider than the
/// place it is compared at, as a constant declared `f64` is over an `f32`: it
/// keeps its type, so the arm is refused.
#[derive(Debug, Clone)]
pub(crate) struct ConstantMisfit {
    /// Which of the arm's patterns names it.
    pub(crate) pattern: usize,
    /// The type of the place.
    pub(crate) place: Type,
    /// The type of the constant's value there.
    pub(crate) constant: Type,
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

/// The matches with an arm that differs from the one written, by the id of
/// each `match`.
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
    /// written inside the present variant, or a float its place's width
    /// rounds.
    rewritten: bool,
}

impl ResolvedArms {
    /// Whether an arm differs from the one written: it names a constant,
    /// compares a value at an optional place or rounds a float.
    fn is_rewritten(&self) -> bool {
        self.rewritten || !self.names.is_empty()
    }

    /// Every arm as resolved, when one differs from the one written.
    pub(crate) fn compared(&self) -> Option<&[ResolvedArm]> {
        self.is_rewritten().then_some(self.arms.as_slice())
    }
}

/// What resolving the patterns of one arm finds.
#[derive(Default)]
struct ArmConstants {
    /// Every constant named.
    names: Vec<String>,
    /// The constants no pattern can spell, each beside what it compares.
    equated: Vec<(String, Option<Compared>)>,
    misfits: Vec<ConstantMisfit>,
    /// Whether a float the arm writes is rounded to its place's width.
    rounded: bool,
}

impl TypeChecker {
    /// The arms of `branches`, the arms of the `match` `id` over a
    /// `subject`, with every name that names a constant in scope replaced by
    /// the constant's value, or compared in the arm's guard when no pattern
    /// can spell its value, and every value compared at an optional place
    /// written inside the present variant.
    ///
    /// A `match` checked again, as a body checked once more, reads each arm
    /// whose guard compares a constant as it was first given, so the
    /// comparison keeps the expressions whose types were recorded.
    pub(super) fn resolve_constant_patterns(
        &self,
        (id, branches): (usize, &[MatchBranch]),
        (match_span, subject): (Span, &Type),
        context: &Context,
    ) -> ResolvedArms {
        let mut resolved = ResolvedArms::default();
        for (index, branch) in branches.iter().enumerate() {
            let prefix = format!("$compared{id}_{index}_");
            let arm = self.resolved_arm(
                branch,
                (match_span, subject, &prefix),
                &mut resolved,
                context,
            );
            let first_given = (self.compared_constants.arms.get(&id))
                .and_then(|arms| arms.get(index))
                .filter(|given| given.equated.is_some());
            resolved.arms.push(match first_given {
                Some(given) => ResolvedArm {
                    misfits: arm.misfits,
                    ..given.clone()
                },
                None => arm,
            });
        }
        resolved
    }

    /// `branch`, an arm over a `subject`, with every name that names a
    /// constant resolved, each pushed onto the names `resolved` holds, and
    /// every value compared at an optional place lifted into the present
    /// variant; a fresh binding the guard compares is named `prefix` and a
    /// number.
    fn resolved_arm(
        &self,
        branch: &MatchBranch,
        (match_span, subject, prefix): (Span, &Type, &str),
        resolved: &mut ResolvedArms,
        context: &Context,
    ) -> ResolvedArm {
        let mut named = ArmConstants::default();
        let compared: Vec<Pattern> = (branch.patterns.iter().enumerate())
            .map(|(index, pattern)| {
                self.compared_pattern(pattern, (index, Some(subject)), &mut named, context)
            })
            .collect();
        let ArmConstants {
            names,
            equated: values,
            misfits,
            rounded,
        } = named;
        resolved.names.extend(names);
        resolved.rewritten |= rounded;
        let equated: Vec<String> = values.iter().map(|(name, _)| name.clone()).collect();
        let patterns: Vec<Pattern> = (compared.into_iter())
            .map(|pattern| {
                self.lifted_pattern(
                    pattern,
                    (subject, &equated),
                    &mut resolved.rewritten,
                    context,
                )
            })
            .collect();
        if equated.is_empty() {
            return ResolvedArm {
                patterns,
                guard: None,
                tests: Vec::new(),
                equated: None,
                misfits,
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
            misfits,
        }
    }

    /// Records the arms of the `match` `id` as `resolved` gives them, when an
    /// arm differs from the one written.
    pub(super) fn record_constant_patterns(&mut self, id: usize, resolved: ResolvedArms) {
        let compared = &mut self.compared_constants;
        if !resolved.is_rewritten() {
            compared.arms.remove(&id);
            return;
        }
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

    /// `pattern`, the arm's pattern `index` or a part of it, matched at a
    /// place holding a `place` (`None` when checking the pattern reports it
    /// fits no such place), with every name in it that names a constant
    /// replaced by the constant's value and every float written at the
    /// place's width. Each such name is pushed onto `named`; a constant no
    /// pattern can spell keeps its name, which `named` equates with the value
    /// it holds.
    fn compared_pattern(
        &self,
        pattern: &Pattern,
        (index, place): (usize, Option<&Type>),
        named: &mut ArmConstants,
        context: &Context,
    ) -> Pattern {
        let place = place.map(|place| self.compared_place(pattern, place));
        match pattern {
            Pattern::Identifier(name) => {
                let Some(info) = self.visible_constant(name, context) else {
                    return pattern.clone();
                };
                named.names.push(name.clone());
                match constant_value(&info) {
                    Some(Compared::Pattern(value)) => match place {
                        Some(place) => {
                            self.constant_at((&info, value), (index, place), named, context)
                        }
                        None => value,
                    },
                    held @ (None
                    | Some(
                        Compared::Tuple(_) | Compared::Variant(..) | Compared::Array(_),
                    )) => {
                        named.equated.push((name.clone(), held));
                        pattern.clone()
                    }
                }
            }
            Pattern::Literal(literal) => {
                let written = place.map_or_else(
                    || literal.clone(),
                    |place| float_at(literal, &place.kind, context),
                );
                named.rounded |= written != *literal;
                Pattern::Literal(written)
            }
            Pattern::Tuple(parts) => {
                let types = place.and_then(|place| self.element_types(place, parts.len()));
                Pattern::Tuple(self.compared_parts(parts, (index, types), named, context))
            }
            Pattern::EnumVariant(variant, payloads) => {
                let types = place.and_then(|place| {
                    self.payload_types((variant, payloads.len()), place, context)
                });
                Pattern::EnumVariant(
                    variant.clone(),
                    self.compared_parts(payloads, (index, types), named, context),
                )
            }
            Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => pattern.clone(),
        }
    }

    /// Each of `parts` of the arm's pattern `index` as
    /// [`Self::compared_pattern`] resolves it at the type beside it.
    fn compared_parts(
        &self,
        parts: &[Pattern],
        (index, types): (usize, Option<Vec<Type>>),
        named: &mut ArmConstants,
        context: &Context,
    ) -> Vec<Pattern> {
        (parts.iter().enumerate())
            .map(|(position, part)| {
                let place = types.as_ref().and_then(|types| types.get(position));
                self.compared_pattern(part, (index, place), named, context)
            })
            .collect()
    }

    /// The type `pattern` is compared at where a `place` is held: what an
    /// optional holds, for a value compared with it.
    fn compared_place<'t>(&self, pattern: &Pattern, place: &'t Type) -> &'t Type {
        match &place.kind {
            TypeKind::Option(payload) if self.is_compared_value(pattern, &[]) => {
                self.compared_place(pattern, payload)
            }
            _ => place,
        }
    }

    /// `value`, the pattern the constant `info` describes compares as, at a
    /// `place` the arm's pattern `index` holds. A number declared without a
    /// type takes the place's width; any other constant keeps its type, and
    /// one the place cannot hold is pushed onto the misfits of `named`.
    fn constant_at(
        &self,
        (info, value): (&SymbolInfo, Pattern),
        (index, place): (usize, &Type),
        named: &mut ArmConstants,
        context: &Context,
    ) -> Pattern {
        let place = self.compared_place(&value, place);
        if let Pattern::Literal(literal) = &value {
            if takes_width(info, &place.kind, context) {
                return Pattern::Literal(float_at(literal, &place.kind, context));
            }
        }
        self.note_misfits((&value, &info.ty), (index, place), named, context);
        value
    }

    /// Pushes onto the misfits of `named` each float of `value`, the pattern
    /// a constant of type `constant` compares as, that the type at the same
    /// position of `place` cannot hold.
    fn note_misfits(
        &self,
        (value, constant): (&Pattern, &Type),
        (index, place): (usize, &Type),
        named: &mut ArmConstants,
        context: &Context,
    ) {
        match value {
            Pattern::Literal(Literal::Float(_))
                if is_float_width(&place.kind) && !self.holds_float(place, constant, context) =>
            {
                named.misfits.push(ConstantMisfit {
                    pattern: index,
                    place: place.clone(),
                    constant: constant.clone(),
                });
            }
            Pattern::Tuple(parts) => {
                let types = (self.element_types(constant, parts.len()))
                    .zip(self.element_types(place, parts.len()));
                let Some((constants, places)) = types else {
                    return;
                };
                for (part, types) in parts.iter().zip(constants.iter().zip(&places)) {
                    let (constant, place) = types;
                    let place = self.compared_place(part, place);
                    self.note_misfits((part, constant), (index, place), named, context);
                }
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..)
            | Pattern::EnumVariant(..) => {}
        }
    }

    /// Whether a `place` holds every float of type `constant`. Device code
    /// has no `f64`, so no place there holds one.
    fn holds_float(&self, place: &Type, constant: &Type, context: &Context) -> bool {
        let on_target = matches!(constant.kind, TypeKind::Float)
            || width_for_target(&constant.kind, context) == constant.kind;
        on_target && self.are_compatible(place, constant, context)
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

/// `literal`, a number the source writes, as it compares at a place holding a
/// `place`: a float rounded to the width the target holds it at, as storing
/// it there rounds it. One that width would round to infinity is kept as
/// written, which checking the pattern refuses, and so is any other literal.
fn float_at(literal: &Literal, place: &TypeKind, context: &Context) -> Literal {
    let width = width_for_target(place, context);
    match literal {
        Literal::Float(value)
            if is_float_width(&width) && float_width_holds(&width, value.value()) =>
        {
            held_at(&width, literal.clone())
        }
        _ => literal.clone(),
    }
}
