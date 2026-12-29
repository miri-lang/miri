// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_lower_code, mir_snapshot_contains_test, mir_snapshot_test};
use miri::mir::{Body, TerminatorKind};

#[test]
fn test_while_loop() {
    // Demonstrates  while loop control flow:
    // bb0: initialization
    // bb1: loop header (condition check)
    // bb2: loop body
    // bb3: exit block
    // bb4: latch (the loop's one back-edge)
    mir_snapshot_test(
        r#"
fn main()
    var x = 0
    while x < 10
        x = x + 1
    let y = 1
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: int name "x" user
              let _2: bool
              let _3: int
              let _4: int name "y" user
              bb0: {
                live _1;
                _1 = use const i8 0: int;
                goto bb1
              }
              bb1: {
                _2 = bin lt(copy _1, const i8 10: int);
                switch copy _2 to [1: bb2] otherwise bb3
              }
              bb2: {
                _3 = bin add(copy _1, const i8 1: int);
                _1 = use copy _3;
                goto bb4
              }
              bb3: {
                live _4;
                _4 = use const i8 1: int;
                dead _4 scope;
                dead _1 scope;
                return
              }
              bb4: {
                goto bb1
              }
            }
        "#,
    );
}

#[test]
fn test_until_loop() {
    // until loop: the header tests the negated condition and enters the body
    // on true, the shape every loop header has
    mir_snapshot_contains_test(
        r#"
fn main()
    var x = 0
    until x == 10
        x = x + 1
"#,
        &[
            r#"let _1: int name "x" user"#,
            "_2 = bin eq(copy _1, const i8 10: int)",
            "_3 = un not(copy _2)",
            "switch copy _3 to [1: bb2] otherwise bb3",
        ],
    );
}

#[test]
fn test_do_while_loop() {
    // do-while executes body at least once before checking condition
    mir_snapshot_contains_test(
        r#"
fn main()
    var x = 0
    do
        x = x + 1
    while x < 10
"#,
        &[
            r#"let _1: int name "x" user"#,
            "_3 = bin lt(copy _1, const i8 10: int)",
            "goto bb1",
            "switch const bool true: bool to [1: bb2] otherwise bb4",
        ],
    );
}

#[test]
fn test_forever_loop_break() {
    // forever loop: a header testing `true`, whose body's break exits to bb3
    mir_snapshot_contains_test(
        r#"
fn main()
    forever
        break
"#,
        &[
            "switch const bool true: bool to [1: bb2] otherwise bb3",
            "goto bb3",
        ],
    );
}

#[test]
fn test_for_loop() {
    mir_snapshot_contains_test(
        r#"
fn main()
    for i in 0..10
        let x = i
"#,
        &[
            r#"let _1: int name "i" user"#,
            r#"let _4: int name "x" user"#,
            "_3 = bin lt(copy _1, copy _2)",
            "_1 = bin add(copy _1, const i64 1: int)",
            "goto bb1",
        ],
    );
}

#[test]
fn test_continue_in_while() {
    mir_snapshot_contains_test(
        r#"
fn main()
    while true
        continue
"#,
        &["goto bb1"], // continue jumps back to loop header
    );
}

#[test]
fn test_continue_in_for() {
    mir_snapshot_contains_test(
        r#"
fn main()
    for i in 0..10
        continue
"#,
        &[r#"let _1: int name "i" user"#, "goto bb3"], // continue jumps to increment block
    );
}

#[test]
#[should_panic]
fn test_break_outside_loop() {
    let source = r#"
fn main()
    break
"#;
    mir_lower_code(source);
}

#[test]
#[should_panic]
fn test_continue_outside_loop() {
    let source = r#"
fn main()
    continue
"#;
    mir_lower_code(source);
}

#[test]
fn test_nested_while_loops() {
    mir_snapshot_contains_test(
        r#"
fn main()
    var i = 0
    while i < 10
        var j = 0
        while j < 10
            j = j + 1
        i = i + 1
"#,
        &[
            r#"let _1: int name "i" user"#,
            r#"let _3: int name "j" user"#,
            "bb5:",
            "bb1:",
        ], // nested loops create more blocks
    );
}

#[test]
fn test_deeply_nested_loops() {
    mir_snapshot_contains_test(
        r#"
fn main()
    for a in 0..2
        for b in 0..2
            for c in 0..2
                let x = a + b + c
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _4: int name "b" user"#,
            r#"let _7: int name "c" user"#,
            r#"let _10: int name "x" user"#,
        ],
    );
}

#[test]
fn test_for_loop_descending() {
    mir_snapshot_contains_test(
        r#"
fn main()
    for i in 10..0
        let x = i
"#,
        &[
            r#"let _1: int name "i" user"#,
            r#"let _4: int name "x" user"#,
        ],
    );
}

#[test]
fn test_while_with_complex_condition() {
    mir_snapshot_contains_test(
        r#"
fn main()
    var x = 0
    while x < 10 and x >= 0
        x = x + 1
"#,
        &[
            r#"let _1: int name "x" user"#,
            "_3 = bin lt(copy _1, const i8 10: int)",
            "_4 = bin ge(copy _1, const i8 0: int)",
        ],
    );
}

#[test]
fn test_loop_with_early_break() {
    mir_snapshot_contains_test(
        r#"
fn main()
    forever
        let x = 1
        break
"#,
        &[r#"let _1: int name "x" user"#, "goto bb3"], // break exits to bb3
    );
}

#[test]
fn test_multiple_breaks_in_different_branches() {
    mir_snapshot_contains_test(
        r#"
fn main()
    forever
        if true
            break
        else
            break
"#,
        &[
            "switch const bool true: bool to [1: bb2] otherwise bb3",
            "goto bb",
        ], // both branches break out
    );
}

/// How many calls through a vtable slot `body` makes.
fn virtual_call_count(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter(|terminator| matches!(terminator.kind, TerminatorKind::VirtualCall { .. }))
        .count()
}

const SHIFTED_WALK: &str = r#"
class Base implements Indexed<int>
    fn length() int: 2
    fn element_at(i int) int: i

class Shifted extends Base
    fn length() int: 3
    fn element_at(i int) int: i + 100

fn main()
    let b Base = Shifted()
    for x in b
        let _y = x
"#;

#[test]
fn a_positional_loop_over_a_class_a_subclass_overrides_calls_through_the_slots() {
    assert_eq!(virtual_call_count(&mir_lower_code(SHIFTED_WALK)), 2);
}

#[test]
fn a_positional_loop_over_a_class_no_class_extends_calls_its_bodies_directly() {
    let source = r#"
class Leaf implements Indexed<int>
    fn length() int: 2
    fn element_at(i int) int: i

fn main()
    for x in Leaf()
        let _y = x
"#;
    assert_eq!(virtual_call_count(&mir_lower_code(source)), 0);
}

#[test]
fn a_positional_loop_over_a_value_held_at_a_class_no_class_extends_calls_directly() {
    let source = SHIFTED_WALK.replace("let b Base = Shifted()", "let b Shifted = Shifted()");
    assert_eq!(virtual_call_count(&mir_lower_code(&source)), 0);
}
