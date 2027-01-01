// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What freeing a value does once its count reaches zero.

use crate::type_checker::utils::type_checker_result;
use miri::ast::type_arguments::{type_argument, TypeArgument};
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::option_layout::LayoutScope;
use miri::mir::type_facts::{
    release_plan, CountedSlot, InlineMember, ReleasePlan, TypeDefinition, UnresolvedArgument,
};
use miri::type_checker::context::AliasDefinition;
use miri::type_checker::value_class::CountedAggregates;
use std::collections::{HashMap, HashSet};

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn arg(kind: TypeKind) -> Box<TypeArgument> {
    Box::new(type_argument(ty(kind)))
}

fn plan(kind: &TypeKind) -> Result<ReleasePlan, UnresolvedArgument> {
    plan_in(kind, &HashMap::new())
}

fn plan_in(
    kind: &TypeKind,
    definitions: &HashMap<String, TypeDefinition>,
) -> Result<ReleasePlan, UnresolvedArgument> {
    let open = HashSet::new();
    release_plan(
        kind,
        LayoutScope::new(definitions, CountedAggregates::SHIPPED, &open),
    )
}

#[test]
fn a_map_of_strings_releases_its_values_and_a_map_of_ints_does_not() {
    let strings = TypeKind::Map(arg(TypeKind::Int), arg(TypeKind::String));
    assert_eq!(
        plan(&strings),
        Ok(ReleasePlan::Map {
            counted_value: Some(ty(TypeKind::String))
        })
    );
    let ints = TypeKind::Map(arg(TypeKind::String), arg(TypeKind::Int));
    assert_eq!(
        plan(&ints),
        Ok(ReleasePlan::Map {
            counted_value: None
        })
    );
}

#[test]
fn a_list_releases_its_elements_only_when_they_are_counted() {
    let strings = TypeKind::List(arg(TypeKind::String));
    assert_eq!(
        plan(&strings),
        Ok(ReleasePlan::List {
            counted_element: Some(ty(TypeKind::String))
        })
    );
    let floats = TypeKind::List(arg(TypeKind::Float));
    assert_eq!(
        plan(&floats),
        Ok(ReleasePlan::List {
            counted_element: None
        })
    );
}

#[test]
fn a_tuple_releases_exactly_its_counted_slots_by_position() {
    let tuple = TypeKind::Tuple(vec![
        *arg(TypeKind::Int),
        *arg(TypeKind::String),
        *arg(TypeKind::Boolean),
        *arg(TypeKind::List(arg(TypeKind::Int))),
    ]);
    assert_eq!(
        plan(&tuple),
        Ok(ReleasePlan::Tuple {
            counted: vec![
                CountedSlot {
                    index: 1,
                    ty: ty(TypeKind::String)
                },
                CountedSlot {
                    index: 3,
                    ty: ty(TypeKind::List(arg(TypeKind::Int)))
                },
            ]
        })
    );
}

#[test]
fn a_collection_whose_type_argument_names_no_type_is_refused() {
    let unresolved = miri::ast::node::IdNode::new(
        0,
        miri::ast::type_arguments::TypeArgKind::Value(miri::ast::type_arguments::ValueArg::Name(
            "T".to_string(),
        )),
        Span::default(),
    );
    let list = TypeKind::List(Box::new(unresolved));
    let Err(UnresolvedArgument(message)) = plan(&list) else {
        panic!("a list released at an unresolved argument must be refused");
    };
    assert!(message.contains("unresolved type argument"), "{message}");
}

#[test]
fn an_alias_is_released_as_the_type_it_stands_for() {
    let definitions = HashMap::from([(
        "Names".to_string(),
        TypeDefinition::Alias(AliasDefinition {
            template: ty(TypeKind::List(arg(TypeKind::String))),
            generics: None,
        }),
    )]);
    assert_eq!(
        plan_in(&TypeKind::Custom("Names".to_string(), None), &definitions),
        Ok(ReleasePlan::List {
            counted_element: Some(ty(TypeKind::String))
        })
    );
}

/// Structs with counted members, held as their own bytes in a program
/// compiled that way.
const INLINE_RECORDS: &str = "
struct Record
    name String
    count int

struct Line
    small u8
    record Record
    note String?
    maybe Record?

struct Pair<A, B>
    first A
    second B

class Holder
    var count int
    var record Record

fn main()
    return
";

fn inline_plan(kind: &TypeKind) -> ReleasePlan {
    let definitions = type_checker_result(INLINE_RECORDS)
        .type_checker
        .type_definitions()
        .clone();
    let scope = LayoutScope::closed(&definitions, CountedAggregates::Inline);
    release_plan(kind, scope).expect("every member is listed")
}

fn record() -> TypeKind {
    TypeKind::Custom("Record".into(), None)
}

fn member(offset: u32, present_when: &[u32], kind: TypeKind) -> InlineMember {
    InlineMember {
        offset,
        present_when: present_when.to_vec(),
        ty: ty(kind),
    }
}

/// The members of `plan`, spans and expression ids aside: what each word is
/// released as is its type's spelling.
fn inline_members_of(plan: ReleasePlan) -> Vec<(u32, Vec<u32>, String)> {
    let ReleasePlan::Inline { members } = plan else {
        panic!("expected a value released in place, got {plan:?}");
    };
    let spelled = |m: InlineMember| (m.offset, m.present_when, m.ty.kind.to_string());
    members.into_iter().map(spelled).collect()
}

/// A value held as its bytes releases each counted word among them at its
/// offset, whatever it is nested in, and nothing of its scalars.
#[test]
fn an_inline_value_releases_each_counted_word_at_its_offset() {
    assert_eq!(
        inline_members_of(inline_plan(&record())),
        vec![(0, vec![], "String".to_string())]
    );
    let line = TypeKind::Custom("Line".into(), None);
    assert_eq!(
        inline_members_of(inline_plan(&line)),
        vec![
            (8, vec![], "String".to_string()),
            (24, vec![], "String?".to_string()),
            (40, vec![32], "String".to_string()),
        ]
    );
}

/// The counted words behind an optional's tag are members only while it is
/// set, and behind two tags only while both are.
#[test]
fn a_member_of_an_absent_optional_is_read_behind_its_tag() {
    let maybe = TypeKind::Option(Box::new(ty(record())));
    assert_eq!(
        inline_plan(&maybe),
        ReleasePlan::Inline {
            members: vec![member(8, &[0], TypeKind::String)]
        }
    );
    let twice = TypeKind::Option(Box::new(ty(maybe)));
    assert_eq!(
        inline_plan(&twice),
        ReleasePlan::Inline {
            members: vec![member(16, &[0, 8], TypeKind::String)]
        }
    );
}

/// A generic struct's member is released at the type its arguments give it.
#[test]
fn an_inline_generic_struct_releases_its_members_at_its_arguments() {
    let pair = TypeKind::Custom(
        "Pair".into(),
        Some(vec![*arg(TypeKind::Int), *arg(record())]),
    );
    assert_eq!(
        inline_members_of(inline_plan(&pair)),
        vec![(8, vec![], "String".to_string())]
    );
}

/// A tuple and a list holding such a value hold something to release: the
/// tuple releases its words in place, the list each element it stores.
#[test]
fn a_collection_of_inline_values_has_counted_elements() {
    let tuple = TypeKind::Tuple(vec![*arg(TypeKind::Int), *arg(record())]);
    assert_eq!(
        inline_members_of(inline_plan(&tuple)),
        vec![(8, vec![], "String".to_string())]
    );
    assert_eq!(
        inline_plan(&TypeKind::List(arg(record()))),
        ReleasePlan::List {
            counted_element: Some(ty(record()))
        }
    );
}

/// The same value is one block as programs are compiled today, released
/// through its own drop thunk.
#[test]
fn a_struct_with_a_counted_member_is_a_named_block_as_shipped() {
    let definitions = type_checker_result(INLINE_RECORDS)
        .type_checker
        .type_definitions()
        .clone();
    assert!(matches!(
        plan_in(&record(), &definitions),
        Ok(ReleasePlan::Named { .. })
    ));
}
