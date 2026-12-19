// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which casts keep the form of the value they cast.
//!
//! A cast changes a value its target type does not hold: a narrowing cast
//! wraps (`256 as u8` is 0), so `out[i as u8]` over `0..512` is not `out[i]`.
//! A cast keeps the form of its operand only where the target holds every
//! value the operand can take: every value of the type cast from, or every
//! value the form takes over the ranges of the coordinates the walk knows
//! ([`super::thread_indexes::Derivations::range_of`]). `int` is 32 bits on
//! the device and 64 on the host, so cast from it spans 64 bits and cast to
//! it only 32. A float target holds no form.

use crate::ast::types::{Type, TypeKind};
use crate::type_checker::source_arithmetic::integer_fits_width;

/// What the walk needs to know of one cast to judge whether it keeps a
/// form: whether its target holds every value of its source, and the
/// target, to judge a known range against.
#[derive(Debug, Clone)]
pub(super) struct CastTarget {
    holds_every_source_value: bool,
    target: TypeKind,
}

impl CastTarget {
    /// The cast from `source` to `target`, `source_bits` wide when the
    /// source is an integer of known width.
    pub(super) fn new(source: &Type, target: &Type, source_bits: Option<u8>) -> CastTarget {
        let holds_every_source_value = source.kind == target.kind
            || (source_bits.and_then(|bits| extremes(&source.kind, bits)))
                .is_some_and(|(low, high)| holds(&target.kind, low) && holds(&target.kind, high));
        CastTarget {
            holds_every_source_value,
            target: target.kind.clone(),
        }
    }

    /// Whether the cast leaves its operand unchanged, the operand taking
    /// the values `range` gives when it is known.
    pub(super) fn keeps(&self, range: impl FnOnce() -> Option<(i128, i128)>) -> bool {
        self.holds_every_source_value
            || range()
                .is_some_and(|(low, high)| holds(&self.target, low) && holds(&self.target, high))
    }
}

/// Whether `width` holds `value` on every target: `int` is held where both
/// its host width and its 32-bit device width hold it.
fn holds(width: &TypeKind, value: i128) -> bool {
    integer_fits_width(value, width)
        && (!matches!(width, TypeKind::Int) || integer_fits_width(value, &TypeKind::I32))
}

/// The least and greatest values of the integer type `kind`, `bits` wide;
/// `int`, cast from, as its 64-bit host width. `None` for a range past
/// `i128`.
fn extremes(kind: &TypeKind, bits: u8) -> Option<(i128, i128)> {
    let bits = if matches!(kind, TypeKind::Int) {
        64
    } else {
        bits
    };
    let unsigned = matches!(
        kind,
        TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64 | TypeKind::U128
    );
    match (unsigned, bits) {
        (true, 128) => None,
        (false, 128) => Some((i128::MIN, i128::MAX)),
        (true, _) => Some((0, (1i128 << bits) - 1)),
        (false, _) => {
            let half = 1i128 << (bits - 1);
            Some((-half, half - 1))
        }
    }
}
