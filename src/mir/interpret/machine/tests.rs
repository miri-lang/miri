// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A reference to a place is the address of the frame bytes holding it, a
//! pointer-width word: never a counted block's address, which a runtime
//! call's liveness check would ask the heap about.

use super::{At, Machine};
use crate::mir::interpret::frame::{Frame, POINTER};
use crate::mir::interpret::scalar::{Value, Width};
use crate::mir::rc::RcClassifier;
use crate::mir::text::{parse_program, ProgramTables};
use crate::mir::{Local, Place, Rvalue};
use crate::type_checker::value_class::CountedAggregates;

/// A body with a local to take the address of and a slot to hold it.
const ADDRESSED: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: int
  let _2: rawptr
  bb0: {
    _0 = use const i64 0: int;
    return
  }
}
"#;

#[test]
fn a_reference_to_a_local_is_a_pointer_word_never_a_block_address() {
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies = parse_program(ADDRESSED, &|_| None, &tables).expect("the body reads");
    let body = &bodies[0].1;
    let mut machine = Machine::new(&bodies, 10);
    let mut frame = Frame::new(body);
    let reference = Rvalue::Ref(Place::new(Local(1)));
    let value = machine
        .evaluate(
            body,
            &mut frame,
            (&reference, &Place::new(Local(2))),
            &At::entry("main"),
        )
        .expect("a reference evaluates");
    let slot = frame.address(Local(1)).expect("the local has a slot");
    let pointer = Width {
        bits: POINTER * 8,
        signed: false,
    };
    assert_eq!(
        value,
        Value::Int {
            bits: u128::from(slot),
            width: pointer
        }
    );
}

/// The value a body returns that adds the `f64` constant 16777217.0, which
/// no `f32` holds, to an `f32` holding zero, into a result of type `result`.
fn sum_of_mixed_widths(result: &str) -> Value {
    let source = format!(
        r#"
body "main" cpu args 0 {{
  let _0: {result}
  let _1: f32
  bb0: {{
    _1 = use const f64 0: f32;
    _0 = bin add(copy _1, const f64 4715268810125344768: f64);
    return
  }}
}}
"#
    );
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies = parse_program(&source, &|_| None, &tables).expect("the body reads");
    let mut machine = Machine::new(&bodies, 10);
    machine.run("main", Vec::new()).expect("the body runs")
}

/// A constant operand has the type it was given, not the type of the operand
/// beside it, so the two widths meet at the wider.
#[test]
fn a_wide_constant_beside_a_narrow_operand_keeps_its_width() {
    assert_eq!(sum_of_mixed_widths("f64"), Value::F64(16777217.0));
}

/// A result wider than the place it is assigned to is converted to the
/// place's width, as compiled code converts it.
#[test]
fn a_result_wider_than_its_place_is_rounded_to_it() {
    assert_eq!(sum_of_mixed_widths("f32"), Value::F32(16777216.0));
}
