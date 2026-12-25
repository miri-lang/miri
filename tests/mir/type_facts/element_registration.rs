// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a container of one element type registers with the runtime: the
//! element kind word a set or map of optionals is told to match by.

use miri::ast::types::TypeKind;
use miri::mir::option_layout::OptionalLayers;
use miri::mir::type_facts::optional_element_kind;
use std::borrow::Cow;

/// The element kind word, decoded against the runtime's bit layout
/// (`element_identity::through_optionals`): the rule in bits 0..8, the boxed
/// depth in bits 8..16, the innermost-nullable flag at bit 16, the
/// slot-address flag at bit 17, and the boxed value's size from bit 18. The
/// runtime opens exactly the boxes the word names, so a bit out of place reads
/// a pointer as a value.
#[test]
fn test_optional_element_kind_matches_the_runtime_bit_layout() {
    let node = TypeKind::Custom("Node".to_string(), None);
    let layers = |boxed, innermost_nullable_pointer, value: &TypeKind| OptionalLayers {
        boxed,
        inline: 0,
        innermost_nullable_pointer,
        value: Cow::Owned(value.clone()),
    };
    let string_content = 1;
    let f64_value = 4;
    assert_eq!(
        optional_element_kind(string_content, &layers(0, true, &node), 8),
        Some(1 | (1 << 16) | (8 << 18)),
        "a nullable pointer, no box"
    );
    assert_eq!(
        optional_element_kind(string_content, &layers(1, true, &node), 8),
        Some(1 | (1 << 8) | (1 << 16) | (8 << 18)),
        "one box around a nullable pointer"
    );
    assert_eq!(
        optional_element_kind(f64_value, &layers(2, false, &TypeKind::F64), 8),
        Some(4 | (2 << 8) | (8 << 18)),
        "two boxes around a value"
    );
    assert_eq!(
        optional_element_kind(f64_value, &layers(0, false, &TypeKind::F64), 8),
        None,
        "no optional layer to describe"
    );
    assert_eq!(
        optional_element_kind(f64_value, &layers(256, false, &TypeKind::F64), 8),
        None,
        "a depth past the eight bits the runtime reads"
    );
    assert_eq!(
        optional_element_kind(0, &layers(1, false, &node), 24),
        Some((1 << 8) | (24 << 18)),
        "one box around a value held as its 24 bytes"
    );
    assert_eq!(
        optional_element_kind(f64_value, &layers(1, false, &TypeKind::F64), 129),
        None,
        "a value wider than any value held as its bytes"
    );
}
