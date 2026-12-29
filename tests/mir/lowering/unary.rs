// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::mir_snapshot_test;

#[test]
fn test_neg() {
    // A sign in front of a literal is applied while compiling, so the constant
    // carries it and no negation instruction is emitted. `--1` still lowers to
    // two of them, because only a directly-negated literal folds.
    mir_snapshot_test(
        "fn main(): -1",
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
                _0 = use const i64 -1: int;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_not() {
    mir_snapshot_test(
        "fn main(): not true",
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
                _0 = un not(const bool true: bool);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_double_negation() {
    // --1 creates two Neg operations, one nested inside the other, and the
    // second one's result is written into the destination the caller asked
    // for. Computing it and leaving the destination untouched would leave
    // that place holding whatever it was initialised with.
    mir_snapshot_test(
        "fn main(): --1",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              let _1: int
              let _2: int
              bb0: {
                _1 = un neg(const i8 1: int);
                _2 = un neg(copy _1);
                _0 = use copy _2;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_double_not() {
    mir_snapshot_test(
        "fn main(): not not true",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: bool
              let _1: bool
              bb0: {
                _1 = un not(const bool true: bool);
                _0 = un not(copy _1);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_negation_with_parentheses() {
    // -(1 + 2) first computes the addition, then negates the result
    mir_snapshot_test(
        "fn main(): -(1 + 2)",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: int
              let _1: int
              bb0: {
                _1 = bin add(const i8 1: int, const i8 2: int);
                _0 = un neg(copy _1);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_not_with_comparison() {
    // not (1 < 2) first computes the comparison, then negates
    mir_snapshot_test(
        "fn main(): not (1 < 2)",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: bool
              let _1: bool
              bb0: {
                _1 = bin lt(const i8 1: int, const i8 2: int);
                _0 = un not(copy _1);
                return
              }
            }
        "#,
    );
}
