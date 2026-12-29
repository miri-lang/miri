// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::mir_snapshot_test;

#[test]
fn test_numeric_cast() {
    // The annotation types the literal, so the constant is already at the
    // declared width and no cast is lowered to reach it.
    mir_snapshot_test(
        r#"
fn main()
    let x i64 = 10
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
              let _1: i64 name "x" user
              bb0: {
                live _1;
                _1 = use const i8 10: i64;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_returned_literal_takes_the_return_width() {
    mir_snapshot_test(
        r#"
fn main() i64
    return 10
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: i64
              bb0: {
                _0 = use const i8 10: i64;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_assigned_literal_takes_the_binding_width() {
    mir_snapshot_test(
        r#"
fn main()
    var x i64 = 0
    x = 10
"#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: i64
              let _1: i64 name "x" user
              bb0: {
                live _1;
                _1 = use const i8 0: i64;
                _1 = use const i8 10: i64;
                _0 = use const i8 10: i64;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_function_call_cast() {
    mir_snapshot_test(
        r#"
fn take_i64(x i64)
    return

fn main()
    take_i64(10)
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
              let _1: void
              bb0: {
                call _1 = func (fn program "take_i64"<>): identifier(const i8 10: i64) modes [borrowed] -> bb1
              }
              bb1: {
                return
              }
            }
        "#,
    );
}

#[test]
fn test_literal_let_read_at_a_narrower_width_is_converted_at_the_read() {
    // `n` is stored once at `int`; the store into `m` reads it at `u8`, the
    // width the checker gave that use, so the read converts.
    mir_snapshot_test(
        r#"
fn main()
    let n = 200
    let m u8 = n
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
              let _1: int name "n" user
              let _2: u8 name "m" user
              bb0: {
                live _1;
                _1 = use const i16 200: int;
                live _2;
                _2 = cast copy _1 as u8;
                dead _2 scope;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}
