// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What the interpreter does with each value a statement computes.
//!
//! A constant table is an array, and the interpreter runs no array yet: it
//! builds no array block and reads no element through an index. A read of a
//! table is refused as a form it does not run, never run to a wrong value.

use miri::mir::interpret::{Machine, Trap};
use miri::mir::text::{parse_program, ProgramTables};

/// Reads element 1 of the table `[10, 20]`.
const TABLE_READ: &str = r#"
body "main" cpu args 0 {
  let _0: int
  let _1: [int; #2]
  let _2: int
  bb0: {
    _1 = table <[int; #2]> [i64 10, i64 20];
    _2 = use const i64 1: int;
    _0 = use copy _1[_2];
    return
  }
}
"#;

#[test]
fn a_constant_table_read_is_refused_as_a_form_the_interpreter_does_not_run() {
    let tables = ProgramTables {
        rc_classifier: Default::default(),
        resource_types: Default::default(),
    };
    let bodies =
        parse_program(TABLE_READ, &crate::mir::text::runtime, &tables).expect("the body reads");
    let trap = Machine::new(&bodies, 1_000)
        .run("main", Vec::new())
        .expect_err("a table is an array, which the interpreter does not run");
    let Trap::Unsupported(what) = &trap else {
        panic!("a table read is refused as unsupported, not as {trap}");
    };
    assert!(what.contains("a constant table"), "{what}");
}
