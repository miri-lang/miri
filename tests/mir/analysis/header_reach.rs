// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for whether a value of one type may hold a collection of another,
//! the question the header-reach analysis asks of every place a loop's
//! calls and releases may reach.
//!
//! A built-in collection is written two ways, as the parser spells it
//! (`[int; 3]`, `[int]`, `{String: int}`, `{int}`) and as the class it names
//! (`Array<int, 3>`, `List<int>`, `Map<String, int>`, `Set<int>`). Both are
//! one type, so a value spelled one way may hold a collection spelled the
//! other.

use miri::ast::factory::{type_array, type_int, type_list, type_map, type_set, type_string};
use miri::ast::type_arguments::{type_argument, value_argument};
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::analysis::header_reach::may_hold_type;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

/// `[element; size]`, as the parser spells it.
fn array_constructor(element: Type, size: i128) -> Type {
    ty(TypeKind::Array(
        Box::new(type_argument(element)),
        Box::new(value_argument(size)),
    ))
}

/// `[element]`, as the parser spells it.
fn list_constructor(element: Type) -> Type {
    ty(TypeKind::List(Box::new(type_argument(element))))
}

/// `{key: value}`, as the parser spells it.
fn map_constructor(key: Type, value: Type) -> Type {
    ty(TypeKind::Map(
        Box::new(type_argument(key)),
        Box::new(type_argument(value)),
    ))
}

/// `{element}`, as the parser spells it.
fn set_constructor(element: Type) -> Type {
    ty(TypeKind::Set(Box::new(type_argument(element))))
}

/// Each built-in collection of ints (a map from strings), as the parser
/// spells it beside the class it names.
fn both_spellings() -> [(&'static str, Type, Type); 4] {
    [
        (
            "array",
            array_constructor(type_int(), 3),
            type_array(type_int(), 3),
        ),
        ("list", list_constructor(type_int()), type_list(type_int())),
        (
            "map",
            map_constructor(type_string(), type_int()),
            type_map(type_string(), type_int()),
        ),
        ("set", set_constructor(type_int()), type_set(type_int())),
    ]
}

#[test]
fn a_collection_may_hold_itself_spelled_as_the_class_it_names() {
    for (name, constructor, class) in both_spellings() {
        assert!(may_hold_type(&constructor, &class), "{name}");
        assert!(may_hold_type(&class, &constructor), "{name}");
    }
}

#[test]
fn a_holder_of_a_collection_may_hold_it_spelled_the_other_way() {
    for (name, constructor, class) in both_spellings() {
        let pair = ty(TypeKind::Tuple(vec![
            type_argument(constructor.clone()),
            type_argument(type_int()),
        ]));
        assert!(may_hold_type(&pair, &class), "{name}");
        let optional = ty(TypeKind::Option(Box::new(class)));
        assert!(may_hold_type(&optional, &constructor), "{name}");
    }
}

#[test]
fn a_collection_nested_in_one_spelling_may_hold_it_nested_in_the_other() {
    let rows = list_constructor(list_constructor(type_int()));
    assert!(may_hold_type(&rows, &type_list(type_list(type_int()))));
    assert!(may_hold_type(&rows, &type_list(type_int())));
    let grid = list_constructor(array_constructor(type_int(), 3));
    assert!(may_hold_type(&grid, &type_list(type_array(type_int(), 3))));
}

#[test]
fn a_collection_of_another_kind_holds_no_collection_spelled_as_a_class() {
    let ints = list_constructor(type_int());
    assert!(!may_hold_type(&ints, &type_set(type_int())));
    assert!(!may_hold_type(&ints, &type_array(type_int(), 1)));
    assert!(!may_hold_type(&type_set(type_int()), &ints));
}

#[test]
fn a_collection_of_other_elements_holds_no_collection_spelled_as_a_class() {
    assert!(!may_hold_type(
        &list_constructor(type_int()),
        &type_list(type_string())
    ));
    assert!(!may_hold_type(
        &set_constructor(type_string()),
        &type_set(type_int())
    ));
}
