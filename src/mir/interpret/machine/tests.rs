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
