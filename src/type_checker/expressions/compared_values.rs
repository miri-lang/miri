// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a match arm's pattern compares, arrays included.
//!
//! A pattern spells every value it compares except an array, which no
//! pattern can write: a constant holding one compares with `==` instead
//! ([`super::constant_guards`]). [`Compared`] writes such a value out
//! element by element beside the patterns around it, so the value a constant
//! holds is read once, when its name is resolved, and arms comparing the
//! same arrays can be told apart from arms comparing different ones.

use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::pattern::Pattern;

/// What a pattern compares: a pattern, or, where an array is compared, the
/// shape around the arrays with each array written out element by element.
/// A tuple or a variant is taken apart only when an array is inside it, so
/// one value has one spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Compared {
    Pattern(Pattern),
    Tuple(Vec<Compared>),
    /// A variant, by its path, and its payloads.
    Variant(Box<Pattern>, Vec<Compared>),
    Array(Vec<Compared>),
}

impl Compared {
    /// The tuple of `parts`, a pattern when no array is inside it.
    pub(crate) fn tuple(parts: Vec<Compared>) -> Self {
        match patterns_of(&parts) {
            Some(patterns) => Self::Pattern(Pattern::Tuple(patterns)),
            None => Self::Tuple(parts),
        }
    }

    /// The variant `path` holding `payloads`, a pattern when no array is
    /// inside it.
    pub(crate) fn variant(path: Box<Pattern>, payloads: Vec<Compared>) -> Self {
        match patterns_of(&payloads) {
            Some(patterns) => Self::Pattern(Pattern::EnumVariant(path, patterns)),
            None => Self::Variant(path, payloads),
        }
    }

    /// What a constant holding `value` compares, `value` being written as
    /// its literals: a literal, an array, or a tuple of them; `None` for
    /// anything else.
    pub(crate) fn held(value: &Expression) -> Option<Self> {
        let items =
            |items: &[Expression]| -> Option<Vec<Self>> { items.iter().map(Self::held).collect() };
        match &value.node {
            ExpressionKind::Literal(literal) => {
                Some(Self::Pattern(Pattern::Literal(literal.clone())))
            }
            ExpressionKind::Tuple(parts) => items(parts).map(Self::tuple),
            ExpressionKind::Array(elements, _) | ExpressionKind::List(elements) => {
                items(elements).map(Self::Array)
            }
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
}

/// The pattern each of `parts` is, when none of them holds an array.
fn patterns_of(parts: &[Compared]) -> Option<Vec<Pattern>> {
    (parts.iter())
        .map(|part| match part {
            Compared::Pattern(pattern) => Some(pattern.clone()),
            Compared::Tuple(_) | Compared::Variant(..) | Compared::Array(_) => None,
        })
        .collect()
}
