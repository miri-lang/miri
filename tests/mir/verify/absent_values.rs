// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that the absent value reaches only optionals. Each
//! fixture is a hand-built body writing `None` into one kind of place, once
//! declared as a class and once as an optional of it.

use miri::ast::literal::Literal;
use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::error::syntax::Span;
use miri::mir::block::{BasicBlock, BasicBlockData};
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::Symbol;
use miri::mir::verify::verify_absent_values;
use miri::mir::{
    AggregateKind, Body, Constant, ExecutionModel, FilledFields, Local, LocalDecl, Operand, Place,
    Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::type_checker::context::{ClassDefinition, FieldInfo, TypeDefinition};
use miri::type_checker::value_class::CountedAggregates;
use miri::type_checker::ModuleId;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

fn named(function: &str) -> Symbol {
    Symbol::declared_function(&ModuleId::Program, function)
}

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::new(0, 0))
}

fn class(name: &str) -> TypeKind {
    TypeKind::Custom(name.to_string(), None)
}

fn optional(kind: TypeKind) -> TypeKind {
    TypeKind::Option(Box::new(ty(kind)))
}

fn absent(kind: TypeKind) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: Span::new(0, 0),
        ty: ty(kind),
        literal: Literal::None,
    }))
}

fn defined(name: &str, fields: &[(&str, TypeKind)]) -> (String, TypeDefinition) {
    let field = |(name, kind): &(&str, TypeKind)| {
        let info = FieldInfo {
            ty: ty(kind.clone()),
            mutable: true,
            visibility: MemberVisibility::Public,
            initializer: None,
        };
        (name.to_string(), info)
    };
    let definition = ClassDefinition {
        name: name.to_string(),
        generics: None,
        base_class: None,
        base_class_args: None,
        traits: Vec::new(),
        trait_args: HashMap::new(),
        fields: fields.iter().map(field).collect(),
        methods: BTreeMap::new(),
        module: String::new(),
        is_abstract: false,
        runtime_settled_methods: BTreeSet::new(),
        has_equality: false,
    };
    (name.to_string(), TypeDefinition::Class(definition))
}

/// `Pair` has the class field `left` and the optional one `right`.
fn definitions() -> Rc<HashMap<String, TypeDefinition>> {
    let pair = [("left", class("Node")), ("right", optional(class("Node")))];
    Rc::new(HashMap::from([
        defined("Node", &[]),
        defined("Pair", &pair),
    ]))
}

/// A body whose local 1 has type `kind` and is assigned `rvalue`.
fn assigning(kind: TypeKind, rvalue: Rvalue) -> Body {
    let mut body = Body::new(0, Span::new(0, 0), ExecutionModel::Cpu);
    body.rc_classifier = RcClassifier::new(definitions(), CountedAggregates::SHIPPED);
    body.new_local(LocalDecl::new(ty(TypeKind::Void), Span::new(0, 0)));
    body.new_local(LocalDecl::new(ty(kind), Span::new(0, 0)));
    body.basic_blocks.push(BasicBlockData {
        statements: vec![Statement {
            kind: StatementKind::Assign(Place::new(Local(1)), rvalue),
            span: Span::new(0, 0),
        }],
        terminator: Some(Terminator::new(TerminatorKind::Return, Span::new(0, 0))),
        is_cleanup: false,
    });
    body
}

fn messages(program: &[(Symbol, Body)]) -> Vec<String> {
    (verify_absent_values(program, Symbol::link_name).iter())
        .map(|(_, violation)| violation.message.clone())
        .collect()
}

fn found(body: Body) -> Vec<String> {
    messages(&[(named("f"), body)])
}

#[test]
fn none_assigned_to_a_class_is_reported_and_to_an_optional_is_not() {
    let node = class("Node");
    let reported = found(assigning(node.clone(), Rvalue::Use(absent(node.clone()))));
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].contains("`Node`"), "{reported:?}");

    let node = optional(node);
    let accepted = found(assigning(node.clone(), Rvalue::Use(absent(node))));
    assert!(accepted.is_empty(), "{accepted:?}");
}

/// A class instance built with a null in its class field is reported; one
/// built before `init` fills its optional field alone, whatever the position
/// of the operand.
#[test]
fn a_null_class_field_is_reported_and_an_unset_one_is_not() {
    let pair = |filled, operands| {
        let kind = AggregateKind::Class(ty(class("Pair")), filled);
        found(assigning(class("Pair"), Rvalue::Aggregate(kind, operands)))
    };
    let nothing = || absent(optional(class("Node")));

    let reported = pair(FilledFields::All, vec![absent(class("Node")), nothing()]);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(
        reported[0].contains("a member declared `Node`"),
        "{reported:?}"
    );

    let accepted = pair(FilledFields::Only([1].into()), vec![nothing()]);
    assert!(accepted.is_empty(), "{accepted:?}");
    let misplaced = pair(FilledFields::Only([0].into()), vec![nothing()]);
    assert_eq!(misplaced.len(), 1, "{misplaced:?}");
}

#[test]
fn none_passed_for_a_class_parameter_is_reported_and_for_an_optional_or_an_open_one_is_not() {
    let calling = |parameter: TypeKind| {
        let callee = named("callee");
        let mut target = Body::new(1, Span::new(0, 0), ExecutionModel::Cpu);
        target.rc_classifier = RcClassifier::new(definitions(), CountedAggregates::SHIPPED);
        target.new_local(LocalDecl::new(ty(TypeKind::Void), Span::new(0, 0)));
        target.new_local(LocalDecl::new(ty(parameter.clone()), Span::new(0, 0)));
        if let TypeKind::Generic(name, _) = &parameter {
            target.generics.type_params.insert(name.clone());
        }
        target.basic_blocks.push(BasicBlockData {
            statements: Vec::new(),
            terminator: Some(Terminator::new(TerminatorKind::Return, Span::new(0, 0))),
            is_cleanup: false,
        });

        let mut caller = target.clone();
        caller.arg_count = 0;
        caller.generics.type_params.clear();
        caller.basic_blocks[0].terminator = Some(Terminator::new(
            TerminatorKind::Call {
                func: Operand::function(callee.clone(), Span::new(0, 0)),
                args: vec![absent(parameter)],
                arg_modes: Vec::new(),
                arg_handles: Vec::new(),
                flags: Default::default(),
                destination: Place::new(Local(0)),
                target: Some(BasicBlock(0)),
            },
            Span::new(0, 0),
        ));
        messages(&[(callee, target), (named("caller"), caller)])
    };
    let reported = calling(class("Node"));
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].contains("an argument"), "{reported:?}");
    assert!(calling(optional(class("Node"))).is_empty());
    let shared = calling(TypeKind::Generic("T".to_string(), Default::default()));
    assert!(shared.is_empty(), "{shared:?}");
}
