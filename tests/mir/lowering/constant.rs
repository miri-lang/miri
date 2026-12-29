// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::mir_snapshot_test;

#[test]
fn const_integer() {
    mir_snapshot_test(
        "fn main(): const x = 10",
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
              bb0: {
                live _1;
                _1 = use const i8 10: int;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn const_typed_integer() {
    mir_snapshot_test(
        "fn main(): const x i32 = 42",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: i32 name "x" user
              bb0: {
                live _1;
                _1 = use const i8 42: i32;
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn const_with_expression() {
    mir_snapshot_test(
        "fn main(): const x = 1 + 2",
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
              bb0: {
                live _1;
                _1 = bin add(const i8 1: int, const i8 2: int);
                dead _1 scope;
                return
              }
            }
        "#,
    );
}
