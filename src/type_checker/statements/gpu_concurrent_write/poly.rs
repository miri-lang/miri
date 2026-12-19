// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Polynomials over values the same for every thread of a launch.
//!
//! A kernel's index is a sum of thread coordinates, each scaled by a
//! coefficient, plus an offset. Coefficients and offsets are built from
//! literals and from named values every thread shares — a parameter, a
//! launch dimension, a captured binding, a local the body computed from
//! those — so each is a polynomial with integer coefficients over those
//! names. Keeping the names, rather than one "unknown", lets `w - w` cancel
//! and lets a stride `w` be compared with a range `0..w`.

use std::collections::{BTreeMap, HashMap};

/// A product of named values, its names sorted; empty for the constant term.
type Monomial = Vec<String>;

/// A polynomial with integer coefficients over named values every thread
/// shares. No coefficient is zero, so two equal values are equal polynomials
/// only when they are spelled alike up to arithmetic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(super) struct Poly {
    terms: BTreeMap<Monomial, i128>,
}

impl Poly {
    /// The constant `value`.
    pub(super) fn constant(value: i128) -> Self {
        let mut poly = Poly::default();
        poly.add_term(Vec::new(), value);
        poly
    }

    /// The named value `name`.
    pub(super) fn symbol(name: &str) -> Self {
        let mut poly = Poly::default();
        poly.add_term(vec![name.to_string()], 1);
        poly
    }

    /// Whether the polynomial is zero.
    pub(super) fn is_zero(&self) -> bool {
        self.terms.is_empty()
    }

    /// The value, when no named value appears in it.
    pub(super) fn as_constant(&self) -> Option<i128> {
        if self.terms.is_empty() {
            return Some(0);
        }
        (self.terms.len() == 1)
            .then(|| self.terms.get(&Vec::new()).copied())
            .flatten()
    }

    /// `self + sign * other`; `None` on overflow.
    pub(super) fn plus(&self, other: &Poly, sign: i128) -> Option<Poly> {
        let mut sum = self.clone();
        for (monomial, coefficient) in &other.terms {
            sum.add_checked(monomial.clone(), coefficient.checked_mul(sign)?)?;
        }
        Some(sum)
    }

    /// `self * other`; `None` on overflow.
    pub(super) fn times(&self, other: &Poly) -> Option<Poly> {
        let mut product = Poly::default();
        for (left, a) in &self.terms {
            for (right, b) in &other.terms {
                let mut monomial: Monomial = left.iter().chain(right).cloned().collect();
                monomial.sort();
                product.add_checked(monomial, a.checked_mul(*b)?)?;
            }
        }
        Some(product)
    }

    /// The sign of the term spelled first, `1` for zero: what tells `w`
    /// from `-w`.
    pub(super) fn leading_sign(&self) -> i128 {
        (self.terms.values().next_back()).map_or(1, |coefficient| coefficient.signum())
    }

    /// The polynomial with each name `values` gives a number replaced by
    /// it; `None` on overflow.
    pub(super) fn substituted(&self, values: &HashMap<String, i128>) -> Option<Poly> {
        let mut result = Poly::default();
        for (monomial, coefficient) in &self.terms {
            let mut scale = *coefficient;
            let mut kept: Monomial = Vec::new();
            for name in monomial {
                match values.get(name) {
                    Some(value) => scale = scale.checked_mul(*value)?,
                    None => kept.push(name.clone()),
                }
            }
            result.add_checked(kept, scale)?;
        }
        Some(result)
    }

    /// The least value the polynomial can take when each name in it is at
    /// least the bound `bounds` gives it; `None` when that is not known —
    /// a name with no bound, or a term whose coefficient is negative.
    pub(super) fn lower_bound(&self, bounds: &HashMap<String, i128>) -> Option<i128> {
        let mut least: i128 = 0;
        for (monomial, coefficient) in &self.terms {
            let mut value: i128 = 1;
            for name in monomial {
                let bound = *bounds.get(name)?;
                if bound < 0 {
                    return None;
                }
                value = value.checked_mul(bound)?;
            }
            if !monomial.is_empty() && *coefficient < 0 {
                return None;
            }
            least = least.checked_add(coefficient.checked_mul(value)?)?;
        }
        Some(least)
    }

    /// Every name the polynomial mentions.
    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.terms.keys().flatten().map(String::as_str)
    }

    /// The one name the polynomial adds to a constant (`w`, `w - 1`), with
    /// that constant; `None` for any other shape.
    pub(super) fn as_symbol_plus_constant(&self) -> Option<(&str, i128)> {
        let mut symbol = None;
        let mut constant = 0;
        for (monomial, coefficient) in &self.terms {
            if monomial.is_empty() {
                constant = *coefficient;
                continue;
            }
            let [name] = monomial.as_slice() else {
                return None;
            };
            if *coefficient != 1 || symbol.is_some() {
                return None;
            }
            symbol = Some(name.as_str());
        }
        symbol.map(|name| (name, constant))
    }

    /// The polynomial as source would spell it: `2 * w + 1`.
    pub(super) fn spelling(&self) -> String {
        if self.terms.is_empty() {
            return "0".to_string();
        }
        let mut spelled = String::new();
        for (index, (monomial, coefficient)) in self.terms.iter().rev().enumerate() {
            let magnitude = coefficient.unsigned_abs();
            let sign = match (index, *coefficient < 0) {
                (0, true) => "-",
                (0, false) => "",
                (_, true) => " - ",
                (_, false) => " + ",
            };
            let product = monomial.join(" * ");
            let term = match (monomial.is_empty(), magnitude) {
                (true, _) => magnitude.to_string(),
                (false, 1) => product,
                (false, _) => format!("{magnitude} * {product}"),
            };
            spelled.push_str(sign);
            spelled.push_str(&term);
        }
        spelled
    }

    /// Adds `coefficient` to `monomial`'s, dropping it when the sum is zero.
    fn add_term(&mut self, monomial: Monomial, coefficient: i128) {
        // Called on an empty polynomial only, where adding cannot overflow.
        let _ = self.add_checked(monomial, coefficient);
    }

    /// Adds `coefficient` to `monomial`'s; `None` on overflow.
    fn add_checked(&mut self, monomial: Monomial, coefficient: i128) -> Option<()> {
        let sum = (self.terms.get(&monomial).copied().unwrap_or(0)).checked_add(coefficient)?;
        if sum == 0 {
            self.terms.remove(&monomial);
        } else {
            self.terms.insert(monomial, sum);
        }
        Some(())
    }
}
