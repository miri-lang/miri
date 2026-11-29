// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a call and its callee agree on who funds the
//! result: a call of a body returning a borrow of its receiver is stamped as
//! lending, and no other call is. Each broken fixture is paired with the
//! clean one, so a rule that reports nothing cannot pass.

use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::body::{Body, ExecutionModel, LocalDecl};
use miri::mir::symbol::Symbol;
use miri::mir::verify::{verify_lent_results, VerificationViolation};
use miri::mir::{
    BasicBlock, BasicBlockData, CallFlags, Local, Operand, Place, Terminator, TerminatorKind,
};

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

fn getter() -> Symbol {
    Symbol::method(
        "Shelf",
        std::iter::empty::<&Type>(),
        "get",
        std::iter::empty::<&Type>(),
    )
}

/// The getter's body, called on a receiver unless `on_receiver` is false,
/// lending its result when `lends` says.
fn getter_body(lends: bool, on_receiver: bool) -> Body {
    let mut body = Body::new(1, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(ty(TypeKind::String), Span::default()));
    let receiver = body.new_local(LocalDecl::new(ty(TypeKind::Int), Span::default()));
    body.signature.receiver = on_receiver.then_some(receiver);
    body.signature.lends_result = lends;
    let mut block = BasicBlockData::new(None);
    block.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.push(block);
    body
}

/// A body calling the getter on `_1` into `_2`, the call stamped `lends`.
fn calling(lends: bool) -> Body {
    let mut body = Body::new(0, Span::default(), ExecutionModel::Cpu);
    body.new_local(LocalDecl::new(ty(TypeKind::Int), Span::default()));
    body.new_local(LocalDecl::new(ty(TypeKind::Int), Span::default()));
    body.new_local(LocalDecl::new(ty(TypeKind::String), Span::default()));
    let call = TerminatorKind::Call {
        func: Operand::function(getter(), Span::default()),
        args: vec![Operand::Copy(Place::new(Local(1)))],
        arg_modes: Vec::new(),
        arg_handles: Vec::new(),
        flags: CallFlags {
            lends_result: lends,
            ..CallFlags::default()
        },
        destination: Place::new(Local(2)),
        target: Some(BasicBlock(1)),
    };
    let mut entry = BasicBlockData::new(None);
    entry.terminator = Some(Terminator::new(call, Span::default()));
    let mut exit = BasicBlockData::new(None);
    exit.terminator = Some(Terminator::new(TerminatorKind::Return, Span::default()));
    body.basic_blocks.extend([entry, exit]);
    body
}

fn findings(caller: Body, callee: Body) -> Vec<VerificationViolation> {
    let program = vec![("main".to_string(), caller), (getter().link_name(), callee)];
    (verify_lent_results(&program).into_iter())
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
fn a_stamped_call_of_a_lending_body_raises_nothing() {
    let found = findings(calling(true), getter_body(true, true));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_unstamped_call_of_a_funding_body_raises_nothing() {
    let found = findings(calling(false), getter_body(false, true));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_unstamped_call_of_a_lending_body_is_flagged() {
    let found = findings(calling(false), getter_body(true, true));
    assert_flagged(&found, "reads it as its own");
}

#[test]
fn a_stamped_call_of_a_funding_body_is_flagged() {
    let found = findings(calling(true), getter_body(false, true));
    assert_flagged(&found, "a result its callee funds");
}

#[test]
fn a_lending_body_called_on_no_receiver_is_flagged() {
    let found = findings(calling(true), getter_body(true, false));
    assert_flagged(&found, "called on no receiver");
}
