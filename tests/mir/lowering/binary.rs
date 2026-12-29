// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::mir_snapshot_test;
use miri::mir::{Body, TerminatorKind};
use miri::pipeline::Pipeline;

#[test]
fn test_add() {
    mir_snapshot_test(
        "fn main(): 1 + 2",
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
                _0 = bin add(const i8 1: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_sub() {
    mir_snapshot_test(
        "fn main(): 5 - 3",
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
                _0 = bin sub(const i8 5: int, const i8 3: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_mul() {
    mir_snapshot_test(
        "fn main(): 2 * 3",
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
                _0 = bin mul(const i8 2: int, const i8 3: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_div() {
    mir_snapshot_test(
        "fn main(): 10 / 2",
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
                _0 = bin div(const i8 10: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_mod() {
    mir_snapshot_test(
        "fn main(): 10 % 3",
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
                _0 = bin rem(const i8 10: int, const i8 3: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_eq() {
    mir_snapshot_test(
        "fn main(): 1 == 1",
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
                _0 = bin eq(const i8 1: int, const i8 1: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_ne() {
    mir_snapshot_test(
        "fn main(): 1 != 2",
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
                _0 = bin ne(const i8 1: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_lt() {
    mir_snapshot_test(
        "fn main(): 1 < 2",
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
                _0 = bin lt(const i8 1: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_le() {
    mir_snapshot_test(
        "fn main(): 1 <= 2",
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
                _0 = bin le(const i8 1: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_gt() {
    mir_snapshot_test(
        "fn main(): 2 > 1",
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
                _0 = bin gt(const i8 2: int, const i8 1: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_ge() {
    mir_snapshot_test(
        "fn main(): 2 >= 1",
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
                _0 = bin ge(const i8 2: int, const i8 1: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_bitwise_and() {
    mir_snapshot_test(
        "fn main(): 5 & 3",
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
                _0 = bin and(const i8 5: int, const i8 3: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_deeply_nested_parentheses() {
    mir_snapshot_test(
        "fn main(): ((((1 + 2))))",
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
                _0 = bin add(const i8 1: int, const i8 2: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_chained_additions() {
    // 1 + 2 + 3 + 4 + 5 produces multiple temporaries for intermediate results
    mir_snapshot_test(
        "fn main(): 1 + 2 + 3 + 4 + 5",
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
              let _3: int
              bb0: {
                _1 = bin add(const i8 1: int, const i8 2: int);
                _2 = bin add(copy _1, const i8 3: int);
                _3 = bin add(copy _2, const i8 4: int);
                _0 = bin add(copy _3, const i8 5: int);
                return
              }
            }
        "#,
    );
}

#[test]
fn test_chained_mixed_operations() {
    // 1 + 2 * 3 - 4 / 2 demonstrates precedence: 1 + (2*3) - (4/2) = 1 + 6 - 2 = 5
    mir_snapshot_test(
        "fn main(): 1 + 2 * 3 - 4 / 2",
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
              let _3: int
              bb0: {
                _1 = bin mul(const i8 2: int, const i8 3: int);
                _2 = bin add(const i8 1: int, copy _1);
                _3 = bin div(const i8 4: int, const i8 2: int);
                _0 = bin sub(copy _2, copy _3);
                return
              }
            }
        "#,
    );
}

/// The body of `main` `source` lowers to.
fn lowered_main(source: &str) -> Body {
    (Pipeline::new().get_mir_bodies_with_rc(source))
        .expect("pipeline should lower the program")
        .into_iter()
        .find(|(symbol, _)| symbol.ends_with("main"))
        .map(|(_, body)| body)
        .expect("the program has a main")
}

/// How many calls through a vtable slot `body` makes.
fn virtual_call_count(body: &Body) -> usize {
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter(|terminator| matches!(terminator.kind, TerminatorKind::VirtualCall { .. }))
        .count()
}

const OVERRIDDEN_CONCAT: &str = r#"
use system.ops

class M implements Addable
    public var x int
    fn init(x int)
        self.x = x
    public fn concat(other M) M
        return M(self.x + other.x)

class N extends M
    fn init(x int)
        super.init(x)
    public fn concat(other M) M
        return M(self.x * 100 + other.x)

fn main()
    let a M = N(1)
    let _sum = a + M(2)
"#;

#[test]
fn an_operator_whose_method_a_subclass_overrides_calls_through_the_slot() {
    assert_eq!(virtual_call_count(&lowered_main(OVERRIDDEN_CONCAT)), 1);
}

#[test]
fn an_operator_on_a_class_no_class_extends_calls_its_body_directly() {
    let source = r#"
use system.ops

class Leaf implements Addable
    public var x int
    fn init(x int)
        self.x = x
    public fn concat(other Leaf) Leaf
        return Leaf(self.x + other.x)

fn main()
    let a = Leaf(1)
    let _sum = a + Leaf(2)
"#;
    assert_eq!(virtual_call_count(&lowered_main(source)), 0);
}

#[test]
fn an_operator_on_a_value_held_at_a_class_no_class_extends_calls_its_body_directly() {
    let source = OVERRIDDEN_CONCAT.replace(
        "let a M = N(1)\n    let _sum = a + M(2)",
        "let a N = N(1)\n    let _sum = a + N(2)",
    );
    assert_eq!(virtual_call_count(&lowered_main(&source)), 0);
}
