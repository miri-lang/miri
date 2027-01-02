// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The arguments of a call and the `out` marks written before them.
//!
//! A mark belongs to the call and not to the value it stands before: `out k`
//! hands `k` to the call, and the value handed is `k` whether or not the mark
//! is there. Keeping the marks beside the values lets every pass that reads an
//! argument read the value as written, while the parser, the formatter and the
//! type checker, which ask about the spelling, read the marks. A named
//! argument is marked after its name, `count: out k`, and the mark is the
//! call's there too: the argument is `count: k` either way.

use std::hash::{Hash, Hasher};
use std::ops::{Deref, DerefMut};

use crate::ast::expression::{Expression, ExpressionKind};
use crate::error::syntax::Span;

/// An `out` written before the value of one of a call's arguments.
#[derive(Debug, Clone, Copy)]
struct OutMark {
    /// The position, among the arguments as written, of the one it marks.
    position: usize,
    /// Where the word `out` stands.
    keyword: Span,
}

/// A call's arguments in the order they are written, and which of them the
/// call marks `out`. Reads as the slice of its values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CallArguments {
    values: Vec<Expression>,
    out_marks: Vec<OutMark>,
}

impl CallArguments {
    /// Appends the argument `value`, marked by an `out` standing at `keyword`
    /// when the call marks it: before it, or after its name when it is named.
    pub fn push(&mut self, value: Expression, keyword: Option<Span>) {
        if let Some(keyword) = keyword {
            self.out_marks.push(OutMark {
                position: self.values.len(),
                keyword,
            });
        }
        self.values.push(value);
    }

    /// The values handed over, in the order they are written.
    pub fn as_slice(&self) -> &[Expression] {
        &self.values
    }

    /// Where the `out` marking the argument written at `position` stands, or
    /// `None` when the call does not mark that argument.
    pub fn out_mark(&self, position: usize) -> Option<Span> {
        (self.out_marks.iter())
            .find(|mark| mark.position == position)
            .map(|mark| mark.keyword)
    }

    /// The value each argument hands over, in the order they are written, with
    /// what the call spells before it: nothing, `out `, `count: ` or
    /// `count: out `.
    pub fn spelled_values(&self) -> impl Iterator<Item = (String, &Expression)> {
        self.values.iter().enumerate().map(|(position, argument)| {
            let out = self.out_mark(position).map_or("", |_| "out ");
            if let ExpressionKind::NamedArgument(name, value) = &argument.node {
                (format!("{name}: {out}"), value.as_ref())
            } else {
                (out.to_string(), argument)
            }
        })
    }
}

/// Arguments none of which the call marks.
impl From<Vec<Expression>> for CallArguments {
    fn from(values: Vec<Expression>) -> Self {
        Self {
            values,
            out_marks: Vec::new(),
        }
    }
}

impl Deref for CallArguments {
    type Target = [Expression];

    fn deref(&self) -> &[Expression] {
        &self.values
    }
}

impl DerefMut for CallArguments {
    fn deref_mut(&mut self) -> &mut [Expression] {
        &mut self.values
    }
}

impl<'a> IntoIterator for &'a CallArguments {
    type Item = &'a Expression;
    type IntoIter = std::slice::Iter<'a, Expression>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter()
    }
}

impl<'a> IntoIterator for &'a mut CallArguments {
    type Item = &'a mut Expression;
    type IntoIter = std::slice::IterMut<'a, Expression>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter_mut()
    }
}

/// Where a mark stands is a fact about the text, so it takes no part in
/// equality, as an expression's own span takes none.
impl PartialEq for OutMark {
    fn eq(&self, other: &Self) -> bool {
        self.position == other.position
    }
}

impl Eq for OutMark {}

impl Hash for OutMark {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.position.hash(state);
    }
}
