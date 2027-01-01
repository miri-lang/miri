// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which generic types a value is released through the shared drop thunk of:
//! one held at arguments that name no instantiation, by a compiled body or a
//! thunk that runs. A type every value of which is held at arguments it names
//! never runs its shared thunk, and its shared hook runs only where an
//! instance's thunk names no hook of its own.

use super::{body_holding, duo, generic_class, instance, parameter, string, ty};
use miri::ast::type_arguments::type_argument;
use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::error::syntax::Span;
use miri::mir::body::Body;
use miri::mir::type_facts::{
    EnumDefinition, GenericDefinition, MethodInfo, SharedDropReach, TypeDefinition,
};
use miri::mir::{
    AggregateKind, BasicBlockData, Local, Operand, Place, Rvalue, Statement, StatementKind,
};
use miri::type_checker::value_class::CountedAggregates;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

fn drop_hook() -> MethodInfo {
    MethodInfo {
        generics: Vec::new(),
        params: Vec::new(),
        is_out_flags: Vec::new(),
        guards: Vec::new(),
        return_type: ty(TypeKind::Void),
        visibility: MemberVisibility::Public,
        is_constructor: false,
        is_abstract: false,
        is_static: false,
        attributes: Vec::new(),
    }
}

/// `definition`, a class, with a drop hook.
fn hooked(definition: TypeDefinition) -> TypeDefinition {
    let TypeDefinition::Class(mut def) = definition else {
        panic!("only a class is given a hook here");
    };
    def.methods.insert("drop".to_string(), drop_hook());
    TypeDefinition::Class(def)
}

/// `enum Slot<T>` with a payload-less `Empty` and a `Full(Box<T>)`.
fn slot() -> TypeDefinition {
    TypeDefinition::Enum(EnumDefinition {
        declared_order: vec!["Empty".to_string(), "Full".to_string()],
        variants: BTreeMap::from([
            ("Empty".to_string(), Vec::new()),
            (
                "Full".to_string(),
                vec![instance("Box", vec![parameter("T")])],
            ),
        ]),
        generics: Some(vec![GenericDefinition::unbounded("T".to_string())]),
        methods: BTreeMap::new(),
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    })
}

/// `Box<T>` holding a `T` with a drop hook, `Outer<T>` holding a `Box<T>`,
/// `Duo<A, B>` holding an `A` with a drop hook, and [`slot`].
fn definitions() -> HashMap<String, TypeDefinition> {
    HashMap::from([
        ("Slot".to_string(), slot()),
        (
            "Box".to_string(),
            hooked(generic_class("Box", parameter("T"))),
        ),
        (
            "Outer".to_string(),
            generic_class("Outer", instance("Box", vec![parameter("T")])),
        ),
        ("Duo".to_string(), hooked(duo())),
    ])
}

/// The reach over [`definitions`] once a body holding `held` is recorded.
fn reach_holding(held: Vec<Type>) -> SharedDropReach {
    let definitions = definitions();
    let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
    reach.record_body(&definitions, &body_holding(held));
    reach
}

#[test]
fn a_value_held_at_named_arguments_runs_no_shared_thunk_or_hook() {
    let reach = reach_holding(vec![instance("Box", vec![string()])]);

    assert!(!reach.runs_shared_thunk("Box"));
    assert!(
        !reach.runs_shared_hook("Box"),
        "a `Box<String>` runs the hook compiled for it"
    );
}

#[test]
fn a_value_held_at_an_open_parameter_runs_the_shared_thunk_and_hook() {
    let reach = reach_holding(vec![instance("Box", vec![parameter("T")])]);

    assert!(reach.runs_shared_thunk("Box"));
    assert!(reach.runs_shared_hook("Box"));
}

#[test]
fn a_generic_type_held_with_no_arguments_runs_the_shared_thunk() {
    let reach = reach_holding(vec![ty(TypeKind::Custom("Box".to_string(), None))]);

    assert!(reach.runs_shared_thunk("Box"));
}

#[test]
fn the_shared_thunk_of_a_holder_runs_that_of_the_member_it_declares() {
    let reach = reach_holding(vec![instance("Outer", vec![parameter("T")])]);

    assert!(reach.runs_shared_thunk("Outer"));
    assert!(
        reach.runs_shared_thunk("Box"),
        "the shared thunk of `Outer` releases its `Box<T>` field through Box's"
    );
}

#[test]
fn a_member_a_generic_type_declares_runs_nothing_until_a_value_of_it_is_released() {
    let definitions = definitions();
    let reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);

    assert!(!reach.runs_shared_thunk("Box"));
    assert!(!reach.runs_shared_thunk("Outer"));
}

#[test]
fn an_instance_at_named_arguments_releases_its_members_at_them() {
    let reach = reach_holding(vec![instance("Outer", vec![string()])]);

    assert!(!reach.runs_shared_thunk("Outer"));
    assert!(
        !reach.runs_shared_thunk("Box"),
        "an `Outer<String>` holds a `Box<String>`"
    );
}

#[test]
fn an_instance_naming_no_hook_of_its_own_runs_the_shared_hook_without_the_shared_thunk() {
    let definitions = definitions();
    let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
    reach.record_instantiation(&definitions, "Duo", &[string(), parameter("B")]);

    assert!(!reach.runs_shared_thunk("Duo"));
    assert!(
        reach.runs_shared_hook("Duo"),
        "inference left `B` unbound, so no hook is compiled for the instance"
    );
}

/// `Slot<'T>`, as a payload-less variant no use named is recorded.
fn unnamed_slot() -> Type {
    instance("Slot", vec![parameter("'T")])
}

/// `body` with one more block assigning the `variant` of `Slot` to its first
/// local, carrying no operands but the discriminant.
fn constructing(mut body: Body, variant: &str) -> Body {
    let mut block = BasicBlockData::new(None);
    block.statements.push(Statement {
        kind: StatementKind::Assign(
            Place::new(Local(0)),
            Rvalue::Aggregate(
                AggregateKind::Enum(Rc::from("Slot"), Rc::from(variant)),
                Vec::<Operand>::new(),
            ),
        ),
        span: Span::default(),
    });
    body.basic_blocks.push(block);
    body
}

/// A payload-less variant is recorded at the enum's open arguments. Released
/// through the enum's shared thunk, it carries no payload, so while nothing
/// builds `Full` so no `Box` is released through Box's shared thunk.
#[test]
fn an_enum_held_at_open_arguments_reaches_no_payload_no_body_builds() {
    let definitions = definitions();
    let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
    let body = constructing(body_holding(vec![unnamed_slot()]), "Empty");
    reach.record_body(&definitions, &body);

    assert!(
        reach.runs_shared_thunk("Slot"),
        "the `Slot` is released through Slot's shared thunk"
    );
    assert!(
        !reach.runs_shared_thunk("Box"),
        "no `Full` exists to hand a `Box<T>` to Box's shared thunk"
    );
    assert!(!reach.runs_shared_hook("Box"));
}

/// A value held at open arguments holds a variant built at open arguments, so
/// once a body builds a `Full` so the payload is released through Box's shared
/// thunk, whichever body is recorded first.
#[test]
fn an_enum_held_at_open_arguments_reaches_the_payload_of_a_variant_built_at_them() {
    let definitions = definitions();
    let holding = body_holding(vec![unnamed_slot()]);
    let building = constructing(body_holding(vec![unnamed_slot()]), "Full");
    for order in [[&holding, &building], [&building, &holding]] {
        let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
        for body in order {
            reach.record_body(&definitions, body);
        }

        assert!(
            reach.runs_shared_thunk("Box"),
            "a `Full` held in a `Slot<'T>` is released through Box's shared thunk"
        );
        assert!(reach.runs_shared_hook("Box"));
    }
}

/// A `Full` built at named arguments is a value of that instance, which no
/// value held at open arguments ever holds.
#[test]
fn an_enum_held_at_open_arguments_reaches_no_payload_built_at_named_ones() {
    let definitions = definitions();
    let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
    reach.record_body(&definitions, &body_holding(vec![unnamed_slot()]));
    let building = constructing(body_holding(vec![instance("Slot", vec![string()])]), "Full");
    reach.record_body(&definitions, &building);

    assert!(reach.runs_shared_thunk("Slot"));
    assert!(!reach.runs_shared_thunk("Box"));
    assert!(!reach.runs_shared_hook("Box"));
}

/// A generic body holding `Slot<T>` holds whatever its caller hands it, so
/// the shared thunk releases every payload, built here or not.
#[test]
fn an_enum_held_at_an_open_parameter_reaches_every_payload_thunk() {
    let reach = reach_holding(vec![instance("Slot", vec![parameter("T")])]);

    assert!(reach.runs_shared_thunk("Slot"));
    assert!(
        reach.runs_shared_thunk("Box"),
        "a `Full(Box<T>)` is released through Box's shared thunk"
    );
    assert!(reach.runs_shared_hook("Box"));
}

/// `definition`, a class, with a method `name` taking and returning nothing,
/// as the drop hook is shaped.
fn with_method(definition: TypeDefinition, name: &str) -> TypeDefinition {
    let TypeDefinition::Class(mut def) = definition else {
        panic!("only a class is given a method here");
    };
    def.methods.insert(name.to_string(), drop_hook());
    TypeDefinition::Class(def)
}

/// `Box<T>` and `Duo<A, B>` of [`definitions`], each declaring `compare`,
/// beside the built-in `List<T>`, a generic class declaring `equals`.
fn ordered_definitions() -> HashMap<String, TypeDefinition> {
    let mut definitions = definitions();
    for name in ["Box", "Duo"] {
        if let Some(definition) = definitions.remove(name) {
            definitions.insert(name.to_string(), with_method(definition, "compare"));
        }
    }
    let list = with_method(generic_class("List", parameter("T")), "equals");
    definitions.insert("List".to_string(), list);
    definitions
}

/// The reach over [`ordered_definitions`] once each of `recorded` is
/// registered and a body holding `held` is recorded.
fn ordered_reach(recorded: &[(&str, Vec<Type>)], held: Vec<Type>) -> SharedDropReach {
    let definitions = ordered_definitions();
    let mut reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);
    for (name, args) in recorded {
        reach.record_instantiation(&definitions, name, args);
    }
    reach.record_body(&definitions, &body_holding(held));
    reach
}

#[test]
fn a_class_held_at_a_recorded_instance_asks_the_body_compiled_for_it() {
    let reach = ordered_reach(
        &[("Box", vec![string()])],
        vec![instance("Box", vec![string()])],
    );

    assert!(
        !reach.runs_shared_body("Box", "compare"),
        "a container of `Box<String>` orders through the body compiled for it"
    );
}

#[test]
fn a_class_held_at_an_instance_the_registry_does_not_record_asks_the_shared_body() {
    let reach = ordered_reach(&[], vec![instance("Box", vec![string()])]);

    assert!(
        reach.runs_shared_body("Box", "compare"),
        "no body is compiled for `Box<String>`, so its thunk is the shared one"
    );
}

#[test]
fn a_class_held_at_an_open_parameter_asks_the_shared_bodies() {
    let reach = ordered_reach(&[], vec![instance("Box", vec![parameter("T")])]);

    assert!(reach.runs_shared_body("Box", "compare"));
    assert!(
        reach.runs_shared_body("Box", "drop"),
        "the drop hook is answered as `runs_shared_hook` answers it"
    );
}

#[test]
fn a_class_held_at_a_partially_bound_instance_asks_the_shared_body() {
    let duo = instance("Duo", vec![string(), parameter("B")]);
    let reach = ordered_reach(&[("Duo", vec![string(), parameter("B")])], vec![duo]);

    assert!(
        reach.runs_shared_body("Duo", "compare"),
        "`B` is unbound, so no body is compiled for the instance"
    );
}

#[test]
fn a_member_a_generic_type_declares_asks_nothing_until_a_value_of_it_is_held() {
    let definitions = ordered_definitions();
    let reach = SharedDropReach::new(&definitions, CountedAggregates::SHIPPED);

    assert!(!reach.runs_shared_body("Box", "compare"));
    assert!(!reach.runs_shared_body("List", "equals"));
}

#[test]
fn a_built_in_collection_held_as_an_element_asks_the_collection_class_shared_body() {
    let list_of_strings = ty(TypeKind::List(Box::new(type_argument(string()))));
    let reach = ordered_reach(&[("List", vec![string()])], vec![list_of_strings]);

    assert!(
        reach.runs_shared_body("List", "equals"),
        "a set of lists matches them through the shared thunk of `List`"
    );
}
