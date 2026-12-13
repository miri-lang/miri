// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Tests for the rule that a store never reads its value out of the value it
//! has just released. The broken shape is the one `n = n.kids[0]` is left in
//! when its value is not read before the store; the clean ones release the
//! same place and read beside it or through a temporary.

use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::block::BasicBlockData;
use miri::mir::verify::verify_replaced_reads;
use miri::mir::{
    Body, ExecutionModel, Local, LocalDecl, Operand, Place, PlaceElem, Rvalue, Statement,
    StatementKind,
};

const NODE: usize = 1;
const FIRST: usize = 2;
const SECOND: usize = 3;
const TEMP: usize = 4;

fn at(local: usize, steps: &[PlaceElem]) -> Place {
    let mut place = Place::new(Local(local));
    place.projection.extend(steps.iter().cloned());
    place
}

fn element(index: usize) -> PlaceElem {
    PlaceElem::index(Local(index))
}

/// The messages raised for `decref target; reassign target = copy value`.
fn findings(target: Place, value: Place) -> Vec<String> {
    let span = Span::default();
    let mut body = Body::new(0, span, ExecutionModel::Cpu);
    for kind in [
        TypeKind::Void,
        TypeKind::String,
        TypeKind::Int,
        TypeKind::Int,
        TypeKind::String,
    ] {
        body.new_local(LocalDecl::new(Type::new(kind, span), span));
    }
    let store = StatementKind::Reassign(target.clone(), Rvalue::Use(Operand::Copy(value)));
    let mut block = BasicBlockData::new(None);
    block.statements = [StatementKind::DecRef(target), store]
        .into_iter()
        .map(|kind| Statement { kind, span })
        .collect();
    body.basic_blocks.push(block);
    (verify_replaced_reads(&body).into_iter())
        .map(|violation| violation.message)
        .collect()
}

#[test]
fn a_variable_given_a_value_read_out_of_itself_is_flagged() {
    let found = findings(
        at(NODE, &[]),
        at(NODE, &[PlaceElem::Field(1), element(FIRST)]),
    );
    assert_eq!(
        found,
        ["_1 is released and then read to find the value it is given"]
    );
}

#[test]
fn a_field_given_a_value_read_out_of_itself_is_flagged() {
    let kids = PlaceElem::Field(1);
    let found = findings(
        at(NODE, std::slice::from_ref(&kids)),
        at(NODE, &[kids.clone(), element(FIRST), kids.clone()]),
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn an_element_given_a_value_read_out_of_an_element_is_flagged() {
    let found = findings(
        at(NODE, &[element(FIRST)]),
        at(NODE, &[element(SECOND), PlaceElem::Field(0)]),
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_value_read_through_a_temporary_raises_nothing() {
    let found = findings(at(NODE, &[]), at(TEMP, &[]));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_value_read_beside_the_target_raises_nothing() {
    let sibling = findings(
        at(NODE, &[PlaceElem::Field(0)]),
        at(NODE, &[PlaceElem::Field(1), element(FIRST)]),
    );
    let element_over_element = findings(at(NODE, &[element(FIRST)]), at(NODE, &[element(SECOND)]));
    assert!(sibling.is_empty(), "{sibling:?}");
    assert!(element_over_element.is_empty(), "{element_over_element:?}");
}
