// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_snapshot_contains_test, mir_snapshot_test};

#[test]
fn test_enum_unit_variant() {
    // Unit variant is represented as Enum aggregate with discriminant
    // (1-indexed due to BTreeMap ordering: Error=0, Ok=1)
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
                _1 = aggregate enum "Status" "Ok"(const i32 1: int);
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
            r#"_1 = aggregate enum "Event" "KeyPress"(const i32 0: int, const i8 5: int)"#,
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
            "switch copy _4 to [1: bb2, 0: bb3] otherwise bb4",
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
            "switch copy _4 to [2: bb2, 1: bb3, 0: bb4] otherwise bb5",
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
