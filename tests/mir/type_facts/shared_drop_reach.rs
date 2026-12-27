// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which generic types a value is released through the shared drop thunk of:
//! one held at arguments that name no instantiation, by a compiled body or a
//! thunk that runs. A type every value of which is held at arguments it names
//! never runs its shared thunk, and its shared hook runs only where an
//! instance's thunk names no hook of its own.

use super::{body_holding, duo, generic_class, instance, parameter, string, ty};
use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::mir::type_facts::{MethodInfo, SharedDropReach, TypeDefinition};
use std::collections::HashMap;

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

/// `Box<T>` holding a `T` with a drop hook, `Outer<T>` holding a `Box<T>`,
/// and `Duo<A, B>` holding an `A` with a drop hook.
fn definitions() -> HashMap<String, TypeDefinition> {
    HashMap::from([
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
    let mut reach = SharedDropReach::new(&definitions);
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
    let reach = SharedDropReach::new(&definitions);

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
    let mut reach = SharedDropReach::new(&definitions);
    reach.record_instantiation(&definitions, "Duo", &[string(), parameter("B")]);

    assert!(!reach.runs_shared_thunk("Duo"));
    assert!(
        reach.runs_shared_hook("Duo"),
        "inference left `B` unbound, so no hook is compiled for the instance"
    );
}
