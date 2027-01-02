// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A value compared at a place that holds an optional.
//!
//! An arm writes the value it compares with the same way whether the place it
//! is matched at holds a `T` or a `T?`: `5:` over an `int?` is the arm
//! `Some(5):`, and both spellings are one arm. The checker writes the present
//! variant around every such value, at the top of an arm and at any optional
//! place inside it, a tuple element or a payload, once per match, beside the
//! constants the arm names ([`super::constant_patterns`]). Every later reader
//! of the arm, coverage, the hygiene checks and MIR lowering included, reads
//! the present variant and never sees the shorter spelling.
//!
//! A value compared is a literal, a regular expression, a constant, or a
//! variant of an enum other than the optional, named through its enum. `None`
//! names the absent variant, and a name that binds, `_`, a tuple and a
//! pattern naming either variant of the optional are matched against the
//! optional itself, so none of them is rewritten.

use crate::ast::literal::Literal;
use crate::ast::pattern::Pattern;
use crate::ast::types::{Type, TypeKind};
use crate::type_checker::context::{Context, TypeDefinition};
use crate::type_checker::TypeChecker;

impl TypeChecker {
    /// `pattern`, matched at a place holding a `subject`, with every value it
    /// compares at a place holding an optional written inside the optional's
    /// present variant. A name in `equated`, a constant the arm's guard
    /// compares, is such a value too. `lifted` is set when anything is
    /// rewritten.
    pub(super) fn lifted_pattern(
        &self,
        pattern: Pattern,
        (subject, equated): (&Type, &[String]),
        lifted: &mut bool,
        context: &Context,
    ) -> Pattern {
        if let TypeKind::Option(payload) = &subject.kind {
            if self.is_compared_value(&pattern, equated) {
                *lifted = true;
                let held = self.lifted_pattern(pattern, (payload, equated), lifted, context);
                return self.present_pattern(held);
            }
        }
        match pattern {
            Pattern::Tuple(parts) => {
                let Some(types) = self.element_types(subject, parts.len()) else {
                    return Pattern::Tuple(parts);
                };
                Pattern::Tuple(self.lifted_patterns(parts, (&types, equated), lifted, context))
            }
            Pattern::EnumVariant(variant, payloads) => {
                let Some(types) = self.payload_types((&variant, payloads.len()), subject, context)
                else {
                    return Pattern::EnumVariant(variant, payloads);
                };
                let payloads = self.lifted_patterns(payloads, (&types, equated), lifted, context);
                Pattern::EnumVariant(variant, payloads)
            }
            Pattern::Literal(_)
            | Pattern::Identifier(_)
            | Pattern::PlaceBinding(_)
            | Pattern::Regex(_)
            | Pattern::Default
            | Pattern::Member(..) => pattern,
        }
    }

    /// Each of `patterns` lifted at the place holding the type beside it.
    fn lifted_patterns(
        &self,
        patterns: Vec<Pattern>,
        (types, equated): (&[Type], &[String]),
        lifted: &mut bool,
        context: &Context,
    ) -> Vec<Pattern> {
        (patterns.into_iter().zip(types))
            .map(|(pattern, ty)| self.lifted_pattern(pattern, (ty, equated), lifted, context))
            .collect()
    }

    /// Whether `pattern`, at a place holding an optional, compares with a
    /// value the optional holds rather than matching the optional itself: a
    /// literal other than `None`, a regular expression, a constant the guard
    /// compares (one of `equated`), or a variant of an enum other than the
    /// optional, named through its enum.
    pub(super) fn is_compared_value(&self, pattern: &Pattern, equated: &[String]) -> bool {
        match pattern {
            Pattern::Literal(literal) => !matches!(literal, Literal::None),
            Pattern::Regex(_) => true,
            Pattern::Identifier(name) => equated.contains(name),
            Pattern::Member(parent, _) => !self.names_optional_enum(parent),
            Pattern::EnumVariant(parent, _) => match &**parent {
                Pattern::Member(owner, _) => !self.names_optional_enum(owner),
                Pattern::Literal(_)
                | Pattern::Identifier(_)
                | Pattern::PlaceBinding(_)
                | Pattern::Tuple(_)
                | Pattern::Regex(_)
                | Pattern::Default
                | Pattern::EnumVariant(..) => false,
            },
            Pattern::PlaceBinding(_) | Pattern::Tuple(_) | Pattern::Default => false,
        }
    }

    /// Whether `owner`, the enum a member pattern is named through, is the
    /// optional's enum.
    fn names_optional_enum(&self, owner: &Pattern) -> bool {
        let Some(optional) = self.optional_enum() else {
            return false;
        };
        matches!(owner, Pattern::Identifier(name) if *name == optional.name)
    }

    /// `held` inside the optional's present variant, `Some(held)`; `held`
    /// itself when no enum is declared the optional, which is reported
    /// where the optional is first named.
    fn present_pattern(&self, held: Pattern) -> Pattern {
        let Some(optional) = self.optional_enum() else {
            return held;
        };
        let variant = Pattern::Identifier(optional.present_variant.clone());
        Pattern::EnumVariant(Box::new(variant), vec![held])
    }

    /// The types of the `count` elements of a tuple `subject`; `None` when it
    /// is not a tuple of that many, which checking the pattern reports.
    pub(super) fn element_types(&self, subject: &Type, count: usize) -> Option<Vec<Type>> {
        let TypeKind::Tuple(elements) = &subject.kind else {
            return None;
        };
        (elements.len() == count).then_some(())?;
        (elements.iter())
            .map(|element| self.extract_type_from_argument(element).ok())
            .collect()
    }

    /// The types of the `count` payloads the variant pattern `variant` takes
    /// at a place holding a `subject`; `None` when the pattern names no
    /// variant of the subject's type with that many, which checking the
    /// pattern reports.
    pub(super) fn payload_types(
        &self,
        (variant, count): (&Pattern, usize),
        subject: &Type,
        context: &Context,
    ) -> Option<Vec<Type>> {
        if let TypeKind::Option(payload) = &subject.kind {
            let is_present = self.is_option_some_pattern(variant) && count == 1;
            return is_present.then(|| vec![payload.as_ref().clone()]);
        }
        let Pattern::Member(owner, variant_name) = variant else {
            return None;
        };
        let Pattern::Identifier(enum_name) = &**owner else {
            return None;
        };
        let Some(TypeDefinition::Enum(definition)) = self.resolve_visible_type(enum_name, context)
        else {
            return None;
        };
        let written = definition.variants.get(variant_name)?;
        if written.len() != count || definition.has_unresolved_payload(variant_name) {
            return None;
        }
        let mapping = self.build_generic_mapping(enum_name, subject, definition);
        Some(
            (written.iter())
                .map(|ty| {
                    if mapping.is_empty() {
                        ty.clone()
                    } else {
                        self.substitute_type(ty, &mapping)
                    }
                })
                .collect(),
        )
    }
}
