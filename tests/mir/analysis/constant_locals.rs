// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for which locals hold one integer constant, and so pick two
//! different elements when they are two different indexes.

use super::heap_effects::{body_of, local, returning, statement, store};
use crate::mir::utils::make_int_const;
use miri::ast::types::TypeKind;
use miri::mir::analysis::constant_locals::ConstantLocals;
use miri::mir::{Body, Local, Rvalue, Statement, StatementKind};

fn define(index: usize, rvalue: Rvalue) -> Statement {
    statement(StatementKind::Assign(local(index), rvalue))
}

/// `value` stored into the whole of local `index`.
fn constant(index: usize, value: i32) -> Statement {
    define(index, Rvalue::Use(make_int_const(value)))
}

/// A body of four ints, local 1 its parameter, running `statements`.
fn body(statements: Vec<Statement>) -> Body {
    body_of(
        &[
            TypeKind::Void,
            TypeKind::Int,
            TypeKind::Int,
            TypeKind::Int,
            TypeKind::Int,
        ],
        1,
        vec![returning(statements)],
    )
}

#[test]
fn two_locals_of_two_constants_differ() {
    let constants = ConstantLocals::of(&body(vec![constant(2, 0), constant(3, 1), constant(4, 1)]));
    assert_eq!(constants.value(Local(2)), Some(0));
    assert!(constants.differ(Local(2), Local(3)));
    assert!(!constants.differ(Local(3), Local(4)), "one constant");
}

#[test]
fn a_copy_of_a_constant_holds_it() {
    let constants = ConstantLocals::of(&body(vec![
        constant(2, 7),
        store(local(3), local(2)),
        store(local(4), local(3)),
    ]));
    assert_eq!(constants.value(Local(4)), Some(7));
}

/// A parameter, a local defined twice, a local whose address is taken, one
/// computed and a negative constant are no constant index.
#[test]
fn a_local_that_may_hold_another_value_is_no_constant() {
    let constants = ConstantLocals::of(&body(vec![
        constant(2, 0),
        constant(2, 1),
        constant(3, -1),
        store(local(4), local(1)),
    ]));
    for index in 1..=4 {
        assert_eq!(constants.value(Local(index)), None, "_{index}");
    }
    let constants = ConstantLocals::of(&body(vec![
        constant(2, 0),
        define(3, Rvalue::Ref(local(2))),
        constant(4, 1),
    ]));
    assert!(!constants.differ(Local(2), Local(4)));
}
