// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::runtime_callee_stating;
use miri::ast::literal::{IntegerLiteral, Literal};
use miri::ast::types::{Type, TypeKind};
use miri::ast::MemberVisibility;
use miri::error::syntax::Span;
use miri::mir::body::Body;
use miri::mir::operand::{Constant, Operand};
use miri::mir::place::{Place, PlaceElem};
use miri::mir::rc::RcClassifier;
use miri::mir::types::MirType;
use miri::mir::{ExecutionModel, Local, LocalDecl};
use miri::type_checker::context::{StructDefinition, TypeDefinition};
use miri::type_checker::value_class::CountedAggregates;
use std::collections::HashMap;
use std::rc::Rc;

fn new_local_with_mir_ty(body: &mut Body, mir_ty: MirType) -> Local {
    let span = Span::default();
    let mut decl = LocalDecl::new(Type::new(TypeKind::Int, span), span);
    decl.mir_ty = mir_ty;
    body.new_local(decl)
}

#[test]
fn test_ty_projected_constant() {
    let span = Span::default();
    let c = Constant {
        span,
        ty: Type::new(TypeKind::I32, span),
        literal: Literal::Integer(IntegerLiteral::I32(42)),
    };

    let operand = Operand::Constant(Box::new(c));
    let body = Body::new(0, span, ExecutionModel::Cpu);

    assert_eq!(operand.ty_projected(&body), Some(MirType::I32));
}

#[test]
fn test_ty_projected_bare_local() {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    let local = body.new_local(LocalDecl::new(Type::new(TypeKind::I32, span), span));

    let operand = Operand::Copy(Place::new(local));
    assert_eq!(operand.ty_projected(&body), Some(MirType::I32));
}

#[test]
fn test_ty_projected_list_index() {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    let local = new_local_with_mir_ty(&mut body, MirType::List(Box::new(MirType::I32)));
    let index_local = body.new_local(LocalDecl::new(Type::new(TypeKind::I32, span), span));

    let place = Place {
        local,
        projection: vec![PlaceElem::index(index_local)],
    };
    let operand = Operand::Copy(place);
    assert_eq!(operand.ty_projected(&body), Some(MirType::I32));
}

#[test]
fn test_ty_projected_tuple_field() {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    let local = new_local_with_mir_ty(
        &mut body,
        MirType::Tuple(vec![MirType::I32, MirType::String]),
    );

    let place = Place {
        local,
        projection: vec![PlaceElem::Field(0)],
    };
    let operand = Operand::Copy(place);
    assert_eq!(operand.ty_projected(&body), Some(MirType::I32));
}

#[test]
fn test_ty_projected_deref_returns_none() {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    let local = body.new_local(LocalDecl::new(Type::new(TypeKind::RawPtr, span), span));

    let place = Place {
        local,
        projection: vec![PlaceElem::Deref],
    };
    let operand = Operand::Copy(place);
    assert_eq!(operand.ty_projected(&body), None);
}

#[test]
fn test_ty_projected_custom_struct_field() {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    let i32_type = Type::new(TypeKind::I32, span);
    let point = TypeDefinition::Struct(StructDefinition {
        fields: vec![
            ("x".to_string(), i32_type.clone(), MemberVisibility::Public),
            ("y".to_string(), i32_type, MemberVisibility::Public),
        ],
        generics: None,
        module: String::new(),
    });
    let definitions = HashMap::from([("Point".to_string(), point)]);
    body.rc_classifier = RcClassifier::new(Rc::new(definitions), CountedAggregates::SHIPPED);
    let local = new_local_with_mir_ty(&mut body, MirType::Custom("Point".to_string()));

    let place = Place {
        local,
        projection: vec![PlaceElem::Field(0)],
    };
    let operand = Operand::Copy(place);
    assert_eq!(operand.ty_projected(&body), Some(MirType::I32));
}

#[test]
fn test_place_names_what_a_copy_or_a_move_reads_and_nothing_else() {
    let element = Place {
        local: Local(1),
        projection: vec![PlaceElem::index(Local(2))],
    };
    assert_eq!(Operand::Copy(element.clone()).place(), Some(&element));
    assert_eq!(Operand::Move(element.clone()).place(), Some(&element));
    assert_eq!(
        Operand::runtime(
            runtime_callee_stating("callee", Vec::new()),
            Span::default()
        )
        .place(),
        None
    );
    assert_eq!(Operand::Copy(element).bare_local(), None);
    assert_eq!(
        Operand::Move(Place::new(Local(3))).bare_local(),
        Some(Local(3))
    );
}
