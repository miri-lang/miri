// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::mir_snapshot_test;

#[test]
fn test_lower_integer_literal() {
    mir_snapshot_test(
        "fn main(): 42",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              bb0: {
                _0 = use const i8 42: int;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lower_negative_integer() {
    mir_snapshot_test(
        "fn main(): -10",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              bb0: {
                _0 = use const i64 -10: int;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lower_boolean_true() {
    mir_snapshot_test(
        "fn main(): true",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: bool
              bb0: {
                _0 = use const bool true: bool;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lower_boolean_false() {
    mir_snapshot_test(
        "fn main(): false",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: bool
              bb0: {
                _0 = use const bool false: bool;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lower_string_literal() {
    mir_snapshot_test(
        r#"fn main(): "hello""#,
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: string
              bb0: {
                _0 = use const str "hello": string;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lower_large_integer() {
    mir_snapshot_test(
        "fn main(): 1000",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              bb0: {
                _0 = use const i16 1000: int;
                return
              }
            }
        "#,
    );
}
