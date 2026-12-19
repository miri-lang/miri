// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which casts keep the form of the value they cast.
//!
//! A cast changes a value its target type does not hold: a narrowing cast
//! wraps (`256 as u8` is 0), so `out[i as u8]` over `0..512` is not `out[i]`.
//! A cast keeps the form of its operand only where the target holds every
//! value the operand can take: every value of the type cast from, or every
//! value the form takes over the coordinates' ranges
//! ([`super::thread_indexes::IndexForm::range_over`]). A `forall` knows
//! those ranges while its body is walked; a `gpu fn` only at each launch, so
//! there the form is kept bounded by the target's range and each launch
//! judges the bound. `int` is 32 bits on the device and 64 on the host, so
//! cast from it spans 64 bits and cast to it only 32. A float target holds
//! no form.

use crate::ast::types::{Type, TypeKind};

/// What the walk needs to know of one cast to judge whether it keeps a
/// form: whether its target holds every value of its source, and the range
/// of values the target holds, when it is an integer.
#[derive(Debug, Clone)]
pub(super) struct CastTarget {
    holds_every_source_value: bool,
    target_range: Option<(i128, i128)>,
}

impl CastTarget {
    /// The cast from `source`, `source_bits` wide, to `target`,
    /// `target_bits` wide, each width known when the type is an integer.
    pub(super) fn new(
        (source, source_bits): (&Type, Option<u8>),
        (target, target_bits): (&Type, Option<u8>),
    ) -> CastTarget {
        let target_range = target_bits.and_then(|bits| extremes(&target.kind, bits, 32));
        let source_range = source_bits.and_then(|bits| extremes(&source.kind, bits, 64));
        let holds_every_source_value = source.kind == target.kind
            || (source_range.zip(target_range))
                .is_some_and(|(source, target)| within(source, target));
        CastTarget {
            holds_every_source_value,
            target_range,
        }
    }

    /// Whether the target holds every value of the source, whatever the
    /// operand's range.
    pub(super) fn holds_every_source_value(&self) -> bool {
        self.holds_every_source_value
    }

    /// The least and greatest value the target holds; `None` for a target
    /// that is no integer, or past `i128`.
    pub(super) fn target_range(&self) -> Option<(i128, i128)> {
        self.target_range
    }
}

/// Whether every value of `inner` lies in `outer`.
pub(super) fn within(inner: (i128, i128), outer: (i128, i128)) -> bool {
    outer.0 <= inner.0 && inner.1 <= outer.1
}

/// The least and greatest values of the integer type `kind`, `bits` wide,
/// reading `int` as `int_bits` wide: its host width where it is cast from,
/// its device width where it is cast to. `None` for a range past `i128`.
fn extremes(kind: &TypeKind, bits: u8, int_bits: u8) -> Option<(i128, i128)> {
    let bits = if matches!(kind, TypeKind::Int) {
        int_bits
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
