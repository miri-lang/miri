// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::types::{Type, TypeKind};
use miri::codegen::cranelift::{CraneliftBackend, CraneliftOptions, FunctionTranslator};
use miri::codegen::Backend;
use miri::error::syntax::Span;
use miri::mir::interpret::{Machine, Value, Width};
use miri::mir::rc::RcClassifier;
use miri::mir::symbol::Symbol;
use miri::mir::type_facts::TypeFacts;
use miri::mir::{
    AggregateKind, BasicBlockData, BinOp, Body, Constant, ExecutionModel, FilledFields, Local,
    LocalDecl, Operand, Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::type_checker::context::{ClassDefinition, TypeDefinition};
use miri::type_checker::value_class::CountedAggregates;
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
        literal: Literal::Integer(IntegerLiteral::I64(42)),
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

fn constant(kind: &TypeKind, value: IntegerLiteral) -> Operand {
    Operand::Constant(Box::new(Constant {
        span: Span::default(),
        ty: ty(kind.clone()),
        literal: Literal::Integer(value),
    }))
}

fn int(value: i64) -> Operand {
    constant(&TypeKind::Int, IntegerLiteral::I64(value))
}

/// A body of one block holding a local of each of `kinds`, the first its
/// result, that runs `statements` and returns.
fn one_block(kinds: impl IntoIterator<Item = TypeKind>, statements: Vec<Statement>) -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    for kind in kinds {
        body.new_local(LocalDecl::new(ty(kind), Span::default()));
    }
    let mut block = BasicBlockData::new(None);
    block.statements = statements;
    block.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.push(block);
    body
}

/// The exit code of the program whose `main` is `body`, compiled with the
/// types `definitions`.
fn exit_code(body: &Body, definitions: HashMap<String, TypeDefinition>) -> i32 {
    let facts = TypeFacts::new(
        definitions,
        CountedAggregates::SHIPPED,
        HashMap::new(),
        Default::default(),
        [body],
    )
    .expect("type facts");
    let mut backend = CraneliftBackend::new().expect("host backend");
    backend.set_type_facts(facts);
    let entry = Symbol::entry().link_name();
    let artifact = backend
        .compile(&[(entry.as_str(), body)], &CraneliftOptions::default())
        .expect("the body compiles");
    super::value_locals::run(&artifact.bytes)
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
    let mut body = one_block(kinds, statements);
    body.rc_classifier =
        RcClassifier::new(Rc::new(animal_definitions()), CountedAggregates::SHIPPED);
    body
}

#[test]
fn instances_compare_as_one_runtime_class_only_when_built_as_one_class() {
    assert_eq!(exit_code(&comparing_main(), animal_definitions()), 41);
}

/// `main` exits with 1 when `value >> one` is `shifted`, all of `kind`, and
/// with 0 when it is anything else. An amount of a wider type would widen the
/// value first, and the shift would not run at the width of `kind`.
fn shifting_main(kind: TypeKind, [value, one, shifted]: [IntegerLiteral; 3]) -> Body {
    let statements = vec![
        assign(1, Rvalue::Use(constant(&kind, value))),
        assign(2, binary(BinOp::Shr, 1, constant(&kind, one))),
        assign(3, binary(BinOp::Eq, 2, constant(&kind, shifted))),
        assign(0, as_int(3)),
    ];
    one_block(
        [TypeKind::Int, kind.clone(), kind, TypeKind::Boolean],
        statements,
    )
}

/// The source has no shift operator, so the bodies are built here. The
/// compiled program and the interpreter are each held to the expected value.
#[test]
fn a_right_shift_keeps_the_sign_of_a_signed_value_and_fills_an_unsigned_one_with_zeros() {
    use IntegerLiteral::{I128, I16, I32, I64, I8, U128, U16, U32, U64, U8};
    let shifts = [
        (TypeKind::I8, [I8(-7), I8(1), I8(-4)]),
        (TypeKind::I16, [I16(-7), I16(1), I16(-4)]),
        (TypeKind::I32, [I32(-7), I32(1), I32(-4)]),
        (TypeKind::Int, [I64(-7), I64(1), I64(-4)]),
        (TypeKind::I128, [I128(-7), I128(1), I128(-4)]),
        (TypeKind::U8, [U8(u8::MAX), U8(1), U8(u8::MAX / 2)]),
        (TypeKind::U16, [U16(u16::MAX), U16(1), U16(u16::MAX / 2)]),
        (TypeKind::U32, [U32(u32::MAX), U32(1), U32(u32::MAX / 2)]),
        (TypeKind::U64, [U64(u64::MAX), U64(1), U64(u64::MAX / 2)]),
        (
            TypeKind::U128,
            [U128(u128::MAX), U128(1), U128(u128::MAX / 2)],
        ),
    ];
    let one = Value::Int {
        bits: 1,
        width: Width {
            bits: 64,
            signed: true,
        },
    };
    let mut wrong = Vec::new();
    for (kind, values) in shifts {
        let main = shifting_main(kind.clone(), values);
        if exit_code(&main, HashMap::new()) != 1 {
            wrong.push(format!("compiled at {kind:?}"));
        }
        let bodies = [("main".to_string(), main)];
        if Machine::new(&bodies, 100).run("main", Vec::new()) != Ok(one) {
            wrong.push(format!("interpreted at {kind:?}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
