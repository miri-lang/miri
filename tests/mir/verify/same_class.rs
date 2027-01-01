// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a comparison of two instances' runtime classes
//! reads two class instances of one hierarchy, each carrying a class word,
//! into a `bool`.
//!
//! Each fixture is a hand-built body comparing two locals into a third, and
//! every refusal is paired with the accepted body it was mutated from.

use miri::ast::node::IdNode;
use miri::ast::type_arguments::TypeArgKind;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::block::BasicBlockData;
use miri::mir::rc::RcClassifier;
use miri::mir::verify::{verify_same_class, VerificationViolation};
use miri::mir::{
    Body, ExecutionModel, Local, LocalDecl, Place, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use miri::type_checker::context::{
    ClassDefinition, EnumDefinition, GenericDefinition, TypeDefinition,
};
use miri::type_checker::value_class::CountedAggregates;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn class(name: &str) -> TypeKind {
    TypeKind::Custom(name.to_string(), None)
}

/// The class `name` instantiated at `argument`.
fn instantiated(name: &str, argument: TypeKind) -> TypeKind {
    let argument = IdNode::new(
        0,
        TypeArgKind::Type(Box::new(ty(argument)), false),
        Span::default(),
    );
    TypeKind::Custom(name.to_string(), Some(vec![argument]))
}

fn defined(name: &str, base: Option<&str>) -> (String, TypeDefinition) {
    defined_over(name, base, None)
}

fn defined_over(
    name: &str,
    base: Option<&str>,
    generics: Option<Vec<GenericDefinition>>,
) -> (String, TypeDefinition) {
    let definition = ClassDefinition {
        name: name.to_string(),
        generics,
        base_class: base.map(str::to_string),
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: Vec::new(),
        methods: BTreeMap::new(),
        module: String::new(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    };
    (name.to_string(), TypeDefinition::Class(definition))
}

/// `Dog` extends `Animal`, `Tree` extends `Plant`, `Shelf<T>` extends
/// `Cell<T>`, `Rock` stands alone, and `Color` is an enum.
fn definitions() -> HashMap<String, TypeDefinition> {
    let over_t = || Some(vec![GenericDefinition::unbounded("T")]);
    let color = EnumDefinition {
        declared_order: vec!["Red".to_string()],
        variants: BTreeMap::from([("Red".to_string(), Vec::new())]),
        generics: None,
        methods: BTreeMap::new(),
        module: String::new(),
        must_use: false,
        non_exhaustive: false,
    };
    HashMap::from([
        defined("Animal", None),
        defined("Dog", Some("Animal")),
        defined("Plant", None),
        defined("Tree", Some("Plant")),
        defined("Rock", None),
        defined_over("Cell", None, over_t()),
        defined_over("Shelf", Some("Cell"), over_t()),
        ("Color".to_string(), TypeDefinition::Enum(color)),
    ])
}

/// A body writing `same_class(_2, _3)` into `_1`, its locals of the kinds
/// `[destination, left, right]`.
fn comparing([destination, left, right]: [TypeKind; 3]) -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.rc_classifier = RcClassifier::new(Rc::new(definitions()), CountedAggregates::SHIPPED);
    for kind in [TypeKind::Void, destination, left, right] {
        body.new_local(LocalDecl::new(ty(kind), Span::default()));
    }
    let compared = Rvalue::SameClass(Place::new(Local(2)), Place::new(Local(3)));
    body.basic_blocks.push(BasicBlockData {
        statements: vec![Statement {
            kind: StatementKind::Assign(Place::new(Local(1)), compared),
            span: Span::default(),
        }],
        terminator: Some(Terminator::new(TerminatorKind::Return, Span::default())),
        is_cleanup: false,
    });
    body
}

fn found(kinds: [TypeKind; 3]) -> Vec<VerificationViolation> {
    verify_same_class(&comparing(kinds), &definitions())
}

/// Exactly one finding, carrying `fragment`.
fn assert_refused(kinds: [TypeKind; 3], fragment: &str) {
    let found = found(kinds);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains(fragment), "{}", found[0]);
}

#[test]
fn a_comparison_of_a_class_with_its_subclass_into_a_bool_is_accepted() {
    for kinds in [
        [TypeKind::Boolean, class("Animal"), class("Dog")],
        [TypeKind::Boolean, class("Dog"), class("Animal")],
        [TypeKind::Boolean, class("Dog"), class("Dog")],
    ] {
        let found = found(kinds);
        assert!(found.is_empty(), "{found:?}");
    }
}

#[test]
fn a_comparison_reading_a_place_that_holds_no_class_instance_is_refused() {
    let kinds = [TypeKind::Boolean, class("Animal"), TypeKind::Int];
    assert_refused(kinds, "no class instance");
}

#[test]
fn a_comparison_of_classes_of_two_hierarchies_is_refused() {
    let kinds = [TypeKind::Boolean, class("Dog"), class("Tree")];
    assert_refused(kinds, "neither class extends the other");
}

#[test]
fn a_comparison_written_into_a_place_that_is_no_bool_is_refused() {
    let kinds = [TypeKind::Int, class("Animal"), class("Dog")];
    assert_refused(kinds, "writes a bool");
}

#[test]
fn a_comparison_of_a_class_that_carries_no_class_word_is_refused() {
    let kinds = [TypeKind::Boolean, class("Rock"), class("Rock")];
    assert_refused(kinds, "carries no class word");
}

#[test]
fn a_comparison_of_two_instantiations_of_one_generic_class_is_accepted() {
    for kinds in [
        [
            TypeKind::Boolean,
            instantiated("Cell", TypeKind::Int),
            instantiated("Cell", TypeKind::String),
        ],
        [
            TypeKind::Boolean,
            instantiated("Cell", TypeKind::Int),
            instantiated("Shelf", TypeKind::Int),
        ],
    ] {
        let found = found(kinds);
        assert!(found.is_empty(), "{found:?}");
    }
}

#[test]
fn a_comparison_reading_an_optional_class_value_is_refused() {
    let optional = TypeKind::Option(Box::new(ty(class("Animal"))));
    let kinds = [TypeKind::Boolean, optional, class("Animal")];
    assert_refused(kinds, "no class instance");
}

#[test]
fn a_comparison_reading_an_enum_value_is_refused() {
    let kinds = [TypeKind::Boolean, class("Animal"), class("Color")];
    assert_refused(kinds, "no class instance");
}
