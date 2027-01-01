// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure's body opens its environment out of the block its first
//! parameter names, and only out of a block the run built: a body handed a
//! word that names no closure is a fault naming the word, never a read of
//! the memory the word points at.

use std::collections::HashMap;

use miri::mir::interpret::{Machine, Trap, Value};
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, ProgramTables};
use miri::mir::type_facts::TypeFacts;
use miri::type_checker::value_class::CountedAggregates;

/// The body of a closure capturing one integer, which it hands back.
const LAMBDA: &str = r#"
body "lambda" cpu args 1 {
  captures {
    closure (closure lambda 1 <>)
    env [_2]
  }
  let _0: int
  let _1: rawptr
  let _2: int
  bb0: {
    _0 = use copy _2;
    return
  }
}
"#;

#[test]
fn a_closure_body_handed_a_word_that_names_no_closure_faults_naming_it() {
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(LAMBDA, &crate::mir::text::runtime, &tables).expect("the body reads");
    let facts = TypeFacts::new(
        HashMap::new(),
        CountedAggregates::SHIPPED,
        HashMap::new(),
        Default::default(),
        bodies.iter().map(|(_, body)| body),
    )
    .and_then(|facts| facts.with_closure_envs(bodies.iter().map(|(_, body)| body)))
    .expect("the facts settle");
    let outcome = Machine::new(&bodies, 1_000)
        .with_dispatch(&facts)
        .run("lambda", vec![Value::Addr(0x8)]);
    let Err(Trap::Fault { body, reason, .. }) = outcome else {
        panic!("opening the environment of the word 0x8 faults: {outcome:?}");
    };
    assert_eq!(body, "lambda");
    assert!(reason.contains("0x8"), "{reason}");
}
