// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a collection is read at the element types it was
//! built with.
//!
//! Every body here balances its reference counts, so only this rule can tell
//! the broken one from the corrected one.

use crate::mir::value_bodies::{assign, block, body_over, call, copy, place};
use miri::ast::factory::{
    make_type, type_int, type_list, type_map, type_open_argument, type_option, type_string,
    type_tuple,
};
use miri::ast::types::{Type, TypeKind};
use miri::mir::symbol::Symbol;
use miri::mir::verify::verify_collection_types;
use miri::mir::{AggregateKind, Body, Operand, Rvalue, TerminatorKind};
use miri::type_checker::ModuleId;

fn symbol(name: &str) -> Symbol {
    Symbol::declared_function(&ModuleId::Program, name)
}

fn texts() -> Type {
    type_map(type_string(), type_string())
}

/// A map whose key and value nothing has chosen, as `{}` builds it.
fn open_map() -> Type {
    type_map(type_open_argument("K"), type_open_argument("V"))
}

/// A body declaring `_1` at `first` and `_2` at `second`, running `rvalue`
/// into `_2` and returning.
fn writing(first: Type, second: Type, rvalue: Rvalue) -> Body {
    let kinds = [TypeKind::Void, first.kind, second.kind];
    body_over(
        &kinds,
        0,
        block(vec![assign(place(2), rvalue)], TerminatorKind::Return),
    )
}

fn findings(program: Vec<(Symbol, Body)>) -> Vec<String> {
    verify_collection_types(&program, Symbol::link_name)
        .into_iter()
        .map(|(_, violation)| violation.to_string())
        .collect()
}

/// What the rule finds where a value of `built` is moved, by a cast, into a
/// place of `read`.
fn cast(built: Type, read: Type) -> Vec<String> {
    let rvalue = Rvalue::Cast(Box::new(Operand::Move(place(1))), read.clone());
    findings(vec![(symbol("f"), writing(built, read, rvalue))])
}

fn assert_refused(found: &[String]) {
    assert_eq!(found.len(), 1, "expected one finding, got {found:?}");
    assert!(found[0].contains("is read as"), "{found:?}");
}

#[test]
fn a_map_built_for_no_entries_read_as_a_map_of_strings_is_flagged() {
    let void = || make_type(TypeKind::Void);
    assert_refused(&cast(type_map(void(), void()), texts()));
}

#[test]
fn a_map_whose_entries_are_left_open_read_as_a_map_of_strings_is_flagged() {
    assert_refused(&cast(open_map(), texts()));
}

#[test]
fn a_list_read_at_another_element_width_is_flagged() {
    let narrow = type_list(make_type(TypeKind::I8));
    assert_refused(&cast(narrow, type_list(type_int())));
}

#[test]
fn a_map_inside_an_optional_or_a_tuple_is_read_through() {
    assert_refused(&cast(type_option(open_map()), type_option(texts())));
    assert_refused(&cast(open_map(), type_option(texts())));
    assert_refused(&cast(
        type_tuple(vec![type_int(), open_map()]),
        type_tuple(vec![type_int(), texts()]),
    ));
}

#[test]
fn a_collection_read_at_the_types_it_was_built_with_raises_nothing() {
    assert_eq!(cast(texts(), texts()), Vec::<String>::new());
    assert_eq!(cast(texts(), type_option(texts())), Vec::<String>::new());
}

/// Whether the two agree is the instantiation's to say.
#[test]
fn a_parameter_of_a_shared_body_is_left_alone() {
    let shared = type_list(make_type(TypeKind::Generic(
        "T".to_string(),
        miri::ast::bounds::Bounds::none(),
    )));
    assert_eq!(cast(shared, type_list(type_int())), Vec::<String>::new());
}

#[test]
fn a_map_stored_in_a_slot_declared_at_other_entries_is_flagged() {
    let build = Rvalue::Aggregate(AggregateKind::List, vec![Operand::Move(place(1))]);
    let body = writing(open_map(), type_list(texts()), build);
    assert_refused(&findings(vec![(symbol("f"), body)]));
}

/// What the rule finds where `argument` is passed to a function whose
/// parameter is a map of strings.
fn call_passing(argument: Type) -> Vec<String> {
    let void = TypeKind::Void;
    let passing = block(Vec::new(), call(vec![copy(1)], Vec::new(), place(2)));
    let returning = block(Vec::new(), TerminatorKind::Return);
    let callee = body_over(&[void.clone(), texts().kind], 1, returning);
    let caller = body_over(&[void.clone(), argument.kind, void], 0, passing);
    findings(vec![(symbol("f"), caller), (symbol("callee"), callee)])
}

#[test]
fn an_argument_built_at_other_entries_than_its_parameter_is_flagged() {
    assert_refused(&call_passing(open_map()));
    assert_eq!(call_passing(texts()), Vec::<String>::new());
}
