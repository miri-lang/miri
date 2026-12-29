// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_snapshot_contains_test, mir_snapshot_test};

#[test]
fn test_simple_if() {
    // Demonstrates the basic if-statement control flow:
    // bb0: entry block with condition check
    // bb1: then branch
    // bb2: empty else branch (still generated)
    // bb3: join block after if
    mir_snapshot_test(
        r#"
fn main()
    let x = 1
    if true
        let y = 2
    let z = 3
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
              let _2: int name "y" user
              let _3: int name "z" user
              bb0: {
                live _1;
                _1 = use const i8 1: int;
                switch const bool true: bool to [1: bb1] otherwise bb2
              }
              bb1: {
                live _2;
                _2 = use const i8 2: int;
                dead _2 scope;
                goto bb3
              }
              bb2: {
                goto bb3
              }
              bb3: {
                live _3;
                _3 = use const i8 3: int;
                dead _3 scope;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_if_else() {
    mir_snapshot_contains_test(
        r#"
fn main()
    if true
        let a = 1
    else
        let b = 2
    let c = 3
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            r#"let _3: int name "c" user"#,
            "switch const bool true: bool to [1: bb1] otherwise bb2",
            "goto bb3", // both branches join at bb3
        ],
    );
}

#[test]
fn test_unless() {
    // unless is like if with inverted condition logic
    // [0: bb1] means when false go to bb1 (the then-branch for unless)
    mir_snapshot_contains_test(
        r#"
fn main()
    unless true
        let a = 1
    else
        let b = 2
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            "switch const bool true: bool to [0: bb1] otherwise bb2",
        ],
    );
}

#[test]
fn test_nested_if() {
    mir_snapshot_contains_test(
        r#"
fn main()
    if true
        if false
            let a = 1
        let b = 2
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            "bb0:",
            "bb1:",
            "bb2:",
            "bb3:",
            "bb4:", // at least 5 basic blocks
        ],
    );
}

#[test]
fn test_deeply_nested_if_else() {
    mir_snapshot_contains_test(
        r#"
fn main()
    if true
        if true
            if true
                if true
                    let x = 1
"#,
        &[
            r#"let _1: int name "x" user"#,
            "bb8:", // deep nesting creates many blocks
        ],
    );
}

#[test]
fn test_if_with_complex_condition() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let a = 5
    let b = 10
    if a < b and b > 0
        let c = 1
"#,
        &[
            r#"let _1: int name "a" user"#,
            r#"let _2: int name "b" user"#,
            r#"let _6: int name "c" user"#,
            "_4 = bin lt(copy _1, copy _2)",
            "_5 = bin gt(copy _2, const i8 0: int)",
        ],
    );
}

#[test]
fn test_if_else_chain() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let x = 5
    if x == 1
        let a = 1
    else
        if x == 2
            let b = 2
        else
            if x == 3
                let c = 3
            else
                let d = 4
"#,
        &[
            r#"let _3: int name "a" user"#,
            r#"let _5: int name "b" user"#,
            r#"let _7: int name "c" user"#,
            r#"let _8: int name "d" user"#,
            "bb7:", // chained if-else creates many blocks
        ],
    );
}

#[test]
fn test_if_both_branches_return() {
    mir_snapshot_contains_test(
        r#"
fn main()
    if true
        return
    else
        return
"#,
        &[
            "return",
            "bb1:",
            "bb2:",
            "switch const bool true: bool to [1: bb1] otherwise bb2",
        ],
    );
}
