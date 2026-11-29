// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule on a closure that borrows a capture rather than holding
//! a count of its own for it: the store building it retains nothing it
//! borrows, the closure never outlives the call it is lent to, and what it
//! borrows from stays put while it lives. Each broken fixture is paired with
//! the clean one, so a rule that reports nothing cannot pass.

use miri::ast::types::{FunctionTypeData, Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::body::{Body, ExecutionModel, LocalDecl};
use miri::mir::symbol::{ClosureKind, Symbol};
use miri::mir::verify::{verify_lent_captures, VerificationViolation};
use miri::mir::{
    AggregateKind, BasicBlockData, Local, Operand, Place, Rvalue, Statement, StatementKind,
};

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn function_type() -> Type {
    ty(TypeKind::Function(Box::new(FunctionTypeData {
        generics: None,
        params: Vec::new(),
        return_type: None,
    })))
}

fn closure_symbol() -> Symbol {
    Symbol::closure(ClosureKind::Lambda, 1, std::iter::empty::<&Type>())
}

fn stmt(kind: StatementKind) -> Statement {
    Statement {
        kind,
        span: Span::default(),
    }
}

/// A lambda body borrowing its one capture, a string.
fn lambda_borrowing() -> Body {
    let mut body = Body::new(1, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(ty(TypeKind::Int), Span::default()));
    body.new_local(LocalDecl::new(ty(TypeKind::RawPtr), Span::default()));
    let capture = body.new_local(LocalDecl::new(ty(TypeKind::String), Span::default()));
    body.captures.env_capture_locals.push(capture);
    body.captures.lent.insert(capture);
    body
}

/// A body building the closure into `_0` over `_1`, a string, with `before`
/// right before the store and `after` between the store and the closure's
/// release.
fn creating(before: Vec<StatementKind>, after: Vec<StatementKind>) -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(function_type(), Span::default()));
    body.new_local(LocalDecl::new(ty(TypeKind::String), Span::default()));
    body.new_local(LocalDecl::new(function_type(), Span::default()));
    let built = Rvalue::Aggregate(
        AggregateKind::Closure(closure_symbol(), function_type()),
        vec![Operand::Copy(Place::new(Local(1)))],
    );
    let mut block = BasicBlockData::new(None);
    block.statements.extend(before.into_iter().map(stmt));
    block
        .statements
        .push(stmt(StatementKind::Assign(Place::new(Local(0)), built)));
    block.statements.extend(after.into_iter().map(stmt));
    block
        .statements
        .push(stmt(StatementKind::DecRef(Place::new(Local(0)))));
    block
        .statements
        .push(stmt(StatementKind::storage_dead(Place::new(Local(0)))));
    body.basic_blocks.push(block);
    body
}

fn findings(creator: Body) -> Vec<VerificationViolation> {
    let program = vec![
        ("main".to_string(), creator),
        (closure_symbol().link_name(), lambda_borrowing()),
    ];
    (verify_lent_captures(&program).into_iter())
        .map(|(_, violation)| violation)
        .collect()
}

fn assert_flagged(found: &[VerificationViolation], fragment: &str) {
    assert!(
        found
            .iter()
            .any(|violation| violation.message.contains(fragment)),
        "expected a finding naming `{fragment}`, got: {found:?}"
    );
}

#[test]
fn a_closure_borrowing_its_capture_built_and_released_raises_nothing() {
    let found = findings(creating(Vec::new(), Vec::new()));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_borrowed_capture_retained_by_the_store_is_flagged() {
    let retain = StatementKind::IncRef(Place::new(Local(1)));
    assert_flagged(&findings(creating(vec![retain], Vec::new())), "retains");
}

#[test]
fn a_closure_borrowing_a_capture_copied_into_another_local_is_flagged() {
    let copy = StatementKind::Assign(
        Place::new(Local(2)),
        Rvalue::Use(Operand::Copy(Place::new(Local(0)))),
    );
    assert_flagged(&findings(creating(Vec::new(), vec![copy])), "copied whole");
}

#[test]
fn the_binding_a_closure_borrows_from_released_while_it_lives_is_flagged() {
    let release = StatementKind::DecRef(Place::new(Local(1)));
    assert_flagged(
        &findings(creating(Vec::new(), vec![release])),
        "released while it lives",
    );
}
