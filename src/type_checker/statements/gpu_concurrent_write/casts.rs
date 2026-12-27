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

use crate::ast::types::{integer_sign_and_bits, Type, TypeKind};

/// What the walk needs to know of one cast to judge whether it keeps a
/// form: whether its target holds every value of its source, and the range
/// of values the target holds, when it is an integer.
#[derive(Debug, Clone)]
pub(super) struct CastTarget {
    holds_every_source_value: bool,
    target_range: Option<(i128, i128)>,
}

impl CastTarget {
    /// The cast from `source` to `target`: the source read at its host
    /// width and the target at its device width.
    pub(super) fn new(source: &Type, target: &Type) -> CastTarget {
        let target_range = extremes(&target.kind, true);
        let source_range = extremes(&source.kind, false);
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

/// The least and greatest values of the integer type `kind`, at its device
/// width when `on_device` and its host width otherwise. `None` for a type
/// that is no integer, or a range past `i128`.
fn extremes(kind: &TypeKind, on_device: bool) -> Option<(i128, i128)> {
    match integer_sign_and_bits(kind, on_device)? {
        (false, 128) => None,
        (true, 128) => Some((i128::MIN, i128::MAX)),
        (false, bits) => Some((0, (1i128 << bits) - 1)),
        (true, bits) => {
            let half = 1i128 << (bits - 1);
            Some((-half, half - 1))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CastTarget;
    use crate::ast::factory::make_type;
    use crate::ast::types::TypeKind;

    fn cast(source: TypeKind, target: TypeKind) -> CastTarget {
        CastTarget::new(&make_type(source), &make_type(target))
    }

    #[test]
    fn a_cast_from_int_to_i128_holds_every_value_of_int() {
        let cast = cast(TypeKind::Int, TypeKind::I128);
        assert!(cast.holds_every_source_value());
        assert_eq!(cast.target_range(), Some((i128::MIN, i128::MAX)));
    }

    #[test]
    fn a_cast_from_a_128_bit_integer_to_int_reaches_only_the_device_range() {
        for wide in [TypeKind::I128, TypeKind::U128] {
            let cast = cast(wide, TypeKind::Int);
            assert!(!cast.holds_every_source_value());
            assert_eq!(
                cast.target_range(),
                Some((i128::from(i32::MIN), i128::from(i32::MAX)))
            );
        }
    }

    #[test]
    fn a_cast_from_int_to_u128_holds_no_negative_int() {
        let cast = cast(TypeKind::Int, TypeKind::U128);
        assert!(!cast.holds_every_source_value());
        assert_eq!(cast.target_range(), None);
    }
}
