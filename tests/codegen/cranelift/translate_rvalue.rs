// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::literal::Literal;
use miri::ast::types::{Type, TypeKind};
use miri::codegen::cranelift::{CraneliftBackend, CraneliftOptions, FunctionTranslator};
use miri::codegen::Backend;
use miri::error::syntax::Span;
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::Symbol;
use miri::mir::type_facts::TypeFacts;
use miri::mir::{
    AggregateKind, BasicBlockData, BinOp, Body, Constant, ExecutionModel, FilledFields, Local,
    LocalDecl, Operand, Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::type_checker::context::{ClassDefinition, TypeDefinition};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

#[test]
fn operand_has_no_projection_recognizes_bare_locals_and_constants() {
    let bare = Operand::Copy(Place {
        local: Local(0),
        projection: Vec::new(),
    });
    assert!(FunctionTranslator::operand_has_no_projection(&bare));

    let projected = Operand::Copy(Place {
        local: Local(0),
        projection: vec![miri::mir::PlaceElem::Field(0)],
    });
    assert!(!FunctionTranslator::operand_has_no_projection(&projected));

    let constant = Operand::Constant(Box::new(Constant {
        span: Span::default(),
        ty: ty(TypeKind::Int),
        literal: Literal::Integer(miri::ast::literal::IntegerLiteral::I64(42)),
    }));
    assert!(FunctionTranslator::operand_has_no_projection(&constant));
}

/// `Dog` extends `Animal`, so both carry a class word.
fn animal_definitions() -> HashMap<String, TypeDefinition> {
    let class = |name: &str, base: Option<&str>| ClassDefinition {
        name: name.to_string(),
        generics: None,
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
    HashMap::from([
        (
            "Animal".to_string(),
            TypeDefinition::Class(class("Animal", None)),
        ),
        (
            "Dog".to_string(),
            TypeDefinition::Class(class("Dog", Some("Animal"))),
        ),
    ])
}

fn assign(local: usize, rvalue: Rvalue) -> Statement {
    Statement {
        kind: StatementKind::Assign(Place::new(Local(local)), rvalue),
        span: Span::default(),
    }
}

fn built(class: &str) -> Rvalue {
    let class = ty(TypeKind::Custom(class.to_string(), None));
    Rvalue::Aggregate(AggregateKind::Class(class, FilledFields::All), Vec::new())
}

fn same_class(left: usize, right: usize) -> Rvalue {
    Rvalue::SameClass(Place::new(Local(left)), Place::new(Local(right)))
}

fn as_int(local: usize) -> Rvalue {
    let read = Operand::Copy(Place::new(Local(local)));
    Rvalue::Cast(Box::new(read), ty(TypeKind::Int))
}

fn binary(op: BinOp, left: usize, right: Operand) -> Rvalue {
    let left = Operand::Copy(Place::new(Local(left)));
    Rvalue::BinaryOp(op, Box::new(left), Box::new(right))
}

fn int(value: i64) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: Span::default(),
        ty: ty(TypeKind::Int),
        literal: Literal::Integer(miri::ast::literal::IntegerLiteral::I64(value)),
    }))
}

/// `main` builds an `Animal` into `_1` and a `Dog` into `_2` and `_3`, all
/// held at `Animal`, and exits with `10 * same_class(_1, _2) +
/// same_class(_2, _3) + 40`.
fn comparing_main() -> Body {
    let animal = TypeKind::Custom("Animal".to_string(), None);
    let kinds = [
        TypeKind::Int,
        animal.clone(),
        animal.clone(),
        animal,
        TypeKind::Boolean,
        TypeKind::Boolean,
        TypeKind::Int,
        TypeKind::Int,
    ];
    let statements = vec![
        assign(1, built("Animal")),
        assign(2, built("Dog")),
        assign(3, built("Dog")),
        assign(4, same_class(1, 2)),
        assign(5, same_class(2, 3)),
        assign(6, as_int(4)),
        assign(7, as_int(5)),
        assign(6, binary(BinOp::Mul, 6, int(10))),
        assign(
            6,
            binary(BinOp::Add, 6, Operand::Copy(Place::new(Local(7)))),
        ),
        assign(0, binary(BinOp::Add, 6, int(40))),
    ];
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    for kind in kinds {
        body.new_local(LocalDecl::new(ty(kind), Span::default()));
    }
    let mut block = BasicBlockData::new(None);
    block.statements = statements;
    block.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.push(block);
    body.rc_classifier = RcClassifier::new(Rc::new(animal_definitions()));
    body
}

#[test]
fn instances_compare_as_one_runtime_class_only_when_built_as_one_class() {
    let main = comparing_main();
    let facts = TypeFacts::new(
        animal_definitions(),
        HashMap::new(),
        Default::default(),
        [&main],
    )
    .expect("type facts");
    let mut backend = CraneliftBackend::new().expect("host backend");
    backend.set_type_facts(facts);
    let entry = Symbol::entry().link_name();
    let artifact = backend
        .compile(&[(entry.as_str(), &main)], &CraneliftOptions::default())
        .expect("the comparison compiles");
    assert_eq!(super::value_locals::run(&artifact.bytes), 41);
}
