// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_lower_code, mir_snapshot_contains_test, mir_snapshot_test};

#[test]
fn test_enum_unit_variant() {
    // A unit variant is an enum aggregate of its tag alone: its declared
    // position, `Ok` 0 and `Error` 1.
    mir_snapshot_test(
        r#"
enum Status: Ok, Error
fn main()
    let x = Status.Ok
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
              let _1: Status name "x" user
              bb0: {
                live _1;
                _1 = aggregate enum "Status" "Ok"(const i32 0: int);
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_enum_single_value_variant() {
    mir_snapshot_contains_test(
        r#"
enum Event: Quit, KeyPress(int)
fn main()
    let x = Event.KeyPress(5)
"#,
        &[
            r#"let _1: Event name "x" user"#,
            r#"_1 = aggregate enum "Event" "KeyPress"(const i32 1: int, const i8 5: int)"#,
        ],
    );
}

#[test]
fn test_enum_multi_value_variant() {
    mir_snapshot_contains_test(
        r#"
enum Event: Click(int, int)
fn main()
    let x = Event.Click(10, 20)
"#,
        &[
            r#"let _1: Event name "x" user"#,
            r#"_1 = aggregate enum "Event" "Click"(const i32 0: int, const i8 10: int, const i8 20: int)"#,
        ],
    );
}

#[test]
fn test_match_enum_variants() {
    mir_snapshot_contains_test(
        r#"
enum Status: Ok, Error

fn main()
    let s = Status.Ok
    match s
        Status.Ok: "ok"
        Status.Error: "error"
"#,
        &[
            r#"let _1: Status name "s" user"#,
            "switch copy _4 to [0: bb2, 1: bb3] otherwise bb4",
            r#"_5 = use const str "ok": string"#,
            r#"_6 = use const str "error": string"#,
        ],
    );
}

#[test]
fn test_match_enum_exhaustive() {
    mir_snapshot_contains_test(
        r#"
enum Color: Red, Green, Blue
fn main()
    let c = Color.Red
    match c
        Color.Red: 1
        Color.Green: 2
        Color.Blue: 3
"#,
        &[
            r#"let _1: Color name "c" user"#,
            "switch copy _4 to [0: bb2, 1: bb3, 2: bb4] otherwise bb5",
            "bb2:",
            "bb3:",
            "bb4:",
        ],
    );
}

#[test]
fn test_match_enum_with_binding() {
    mir_snapshot_contains_test(
        r#"
enum Status: Ok, Error
fn main()
    let s = Status.Ok
    match s
        x: x
"#,
        &[
            r#"let _1: Status name "s" user"#,
            r#"let _5: Status name "x" user"#,
        ],
    );
}

#[test]
fn test_enum_with_array_type() {
    mir_snapshot_contains_test(
        r#"
enum Data: Numbers([int; 3])
fn main()
    let d = Data.Numbers([1, 2, 3])
"#,
        &[
            r#"let _1: Data name "d" user"#,
            "Data",
            "_2 = aggregate array(const i8 1: int, const i8 2: int, const i8 3: int)",
        ],
    );
}

#[test]
fn test_enum_multiple_variants_defined() {
    mir_snapshot_contains_test(
        r#"
enum Event: Quit, KeyPress(int), Click(int, int), Scroll(int)
fn main()
    let x = Event.Scroll(10)
"#,
        &[
            r#"let _1: Event name "x" user"#,
            "Event",
            r#"_1 = aggregate enum "Event" "Scroll"(const i32 3: int, const i8 10: int)"#,
        ],
    );
}

/// An enum whose names sorted would give `Circle`, `Empty`, `Text`: each
/// variant, built with a payload or without, carries the position it is
/// declared at, and a `match` tests for the same number whatever order its
/// arms are written in, in a pattern nested in another as in the outer one.
#[test]
fn a_variant_is_built_and_matched_by_its_declared_position() {
    mir_snapshot_contains_test(
        r#"
enum Shape
    Text(String)
    Circle(int)
    Empty

enum Outer
    Wrap(Shape)
    Bare

fn main()
    let text = Shape.Text("t")
    let circle = Shape.Circle(5)
    let empty = Shape.Empty
    let outer = Outer.Wrap(Shape.Empty)
    match circle
        Shape.Empty: println("empty")
        Shape.Text(_): println("text")
        Shape.Circle(_): println("circle")
    match outer
        Outer.Bare: println("bare")
        Outer.Wrap(Shape.Empty): println("nested")
        _: println("other")
"#,
        &[
            r#"aggregate enum "Shape" "Text"(const i32 0: int, "#,
            r#"aggregate enum "Shape" "Circle"(const i32 1: int, "#,
            r#"aggregate enum "Shape" "Empty"(const i32 2: int)"#,
            r#"aggregate enum "Outer" "Wrap"(const i32 0: int, "#,
            "to [2: bb",
        ],
    );
}

/// `kind as int` reads the tag a value stores and converts it: no branch
/// picks the position from the tag.
#[test]
fn an_enum_converts_to_its_position_without_a_branch() {
    let body = mir_lower_code(
        "enum Kind\n    Scout\n    Brute\n    Darter\n\nfn main()\n    let k = Kind.Brute\n    let n = k as int\n",
    );
    assert_eq!(body.basic_blocks.len(), 1, "{body}");
}

/// The block each call to a runtime function that never returns continues in.
fn continuations_of_diverging_calls(body: &miri::mir::Body) -> Vec<&miri::mir::TerminatorKind> {
    body.basic_blocks
        .iter()
        .filter_map(|block| match block.terminator.as_ref().map(|t| &t.kind) {
            Some(miri::mir::TerminatorKind::Call {
                func,
                target: Some(target),
                ..
            }) if func
                .called_runtime_effect()
                .is_some_and(|effect| effect.diverges.is_some()) =>
            {
                body.basic_blocks[target.0]
                    .terminator
                    .as_ref()
                    .map(|t| &t.kind)
            }
            _ => None,
        })
        .collect()
}

/// The check for a corrupt discriminant, beside an enum rendered into text
/// or compared with `==`, never returns: the block its call continues in is
/// unreachable, not the join that reads the value the variant arms wrote.
#[test]
fn a_corrupt_discriminant_check_continues_in_an_unreachable_block() {
    for source in [
        "enum Phase\n    Waiting\n    Flying\n\nfn main()\n    let p = Phase.Flying\n    println(f\"{p}\")\n",
        "enum Phase\n    Waiting\n    Flying(int)\n\nfn main()\n    let p = Phase.Flying(1)\n    let same = p == Phase.Waiting\n    println(f\"{same}\")\n",
    ] {
        let body = mir_lower_code(source);
        let continuations = continuations_of_diverging_calls(&body);
        assert!(
            !continuations.is_empty()
                && continuations
                    .iter()
                    .all(|kind| matches!(kind, miri::mir::TerminatorKind::Unreachable)),
            "every call that never returns continues in an unreachable block:\n{body}"
        );
    }
}
