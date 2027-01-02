// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The tag of an enum's variant is its declared position, whichever way it is
//! asked for.

use crate::type_checker::utils::type_checker_result;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::type_checker::context::TypeDefinition;
use miri::type_checker::enum_variants::EnumVariants;

fn int() -> Type {
    Type::new(TypeKind::Int, Span::default())
}

/// The variants `names`, each with one `int`.
fn declared(names: &[&str]) -> EnumVariants {
    (names.iter())
        .map(|name| (name.to_string(), vec![int()]))
        .collect()
}

#[test]
fn a_variant_is_tagged_with_its_declared_position() {
    let names = ["Scout", "Brute", "Darter", "Ant", "Zebra", "Crab"];
    let variants = declared(&names);
    for (position, name) in names.into_iter().enumerate() {
        assert_eq!(variants.tag_of(name), Some(position), "{name}");
        assert_eq!(variants.tagged(position).map(|(at, _)| at), Some(name));
        assert!(variants.contains_key(name) && variants.get(name).is_some());
    }
    let by_tag: Vec<(usize, &str)> = variants.by_tag().map(|(tag, at, _)| (tag, at)).collect();
    assert_eq!(by_tag, names.into_iter().enumerate().collect::<Vec<_>>());
    assert!(variants.keys().eq(names));
}

#[test]
fn a_name_no_variant_has_finds_none() {
    let variants = declared(&["On", "Off"]);
    assert_eq!(variants.tag_of("Dim"), None);
    assert!(variants.tagged(2).is_none() && variants.get("Dim").is_none());
    assert_eq!(EnumVariants::new().tag_of("On"), None);
}

/// A variant declared twice is refused; it stays at its first position, so
/// the tags of the variants after it do not move.
#[test]
fn a_repeated_name_keeps_its_first_position() {
    let mut variants = declared(&["On", "Off"]);
    variants.declare("On".to_string(), Vec::new());
    assert_eq!(variants.len(), 2);
    assert_eq!(variants.tag_of("On"), Some(0));
    assert_eq!(variants.get("On"), Some(&Vec::new()));
}

/// The tags the type table gives the enums the compiler itself builds values
/// of. An optional is held with a presence tag of its own, 0 when absent and
/// 1 when present, and the declaration it spells numbers its variants alike.
#[test]
fn the_stdlib_option_and_result_are_tagged_as_declared() {
    let result = type_checker_result("fn main()\n    return\n");
    let tag = |name: &str, variant: &str| {
        let definitions = result.type_checker.type_definitions();
        let Some(TypeDefinition::Enum(definition)) = definitions.get(name) else {
            panic!("`{name}` is an enum of the library");
        };
        definition.variants.tag_of(variant)
    };
    assert_eq!(tag("Option", "None"), Some(0));
    assert_eq!(tag("Option", "Some"), Some(1));
    assert_eq!(tag("Result", "Ok"), Some(0));
    assert_eq!(tag("Result", "Err"), Some(1));
}
