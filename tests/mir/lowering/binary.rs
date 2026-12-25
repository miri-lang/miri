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
            let _0: int;

            bb0: {
                _0 = Add(const Integer(I8(1)), const Integer(I8(2)));
                return;
            }
        "#,
    );
}

#[test]
fn test_sub() {
    mir_snapshot_test(
        "fn main(): 5 - 3",
        r#"
            let _0: int;

            bb0: {
                _0 = Sub(const Integer(I8(5)), const Integer(I8(3)));
                return;
            }
        "#,
    );
}

#[test]
fn test_mul() {
    mir_snapshot_test(
        "fn main(): 2 * 3",
        r#"
            let _0: int;

            bb0: {
                _0 = Mul(const Integer(I8(2)), const Integer(I8(3)));
                return;
            }
        "#,
    );
}

#[test]
fn test_div() {
    mir_snapshot_test(
        "fn main(): 10 / 2",
        r#"
            let _0: int;

            bb0: {
                _0 = Div(const Integer(I8(10)), const Integer(I8(2)));
                return;
            }
        "#,
    );
}

#[test]
fn test_mod() {
    mir_snapshot_test(
        "fn main(): 10 % 3",
        r#"
            let _0: int;

            bb0: {
                _0 = Rem(const Integer(I8(10)), const Integer(I8(3)));
                return;
            }
        "#,
    );
}

#[test]
fn test_eq() {
    mir_snapshot_test(
        "fn main(): 1 == 1",
        r#"
            let _0: bool;

            bb0: {
                _0 = Eq(const Integer(I8(1)), const Integer(I8(1)));
                return;
            }
        "#,
    );
}

#[test]
fn test_ne() {
    mir_snapshot_test(
        "fn main(): 1 != 2",
        r#"
            let _0: bool;

            bb0: {
                _0 = Ne(const Integer(I8(1)), const Integer(I8(2)));
                return;
            }
        "#,
    );
}

#[test]
fn test_lt() {
    mir_snapshot_test(
        "fn main(): 1 < 2",
        r#"
            let _0: bool;

            bb0: {
                _0 = Lt(const Integer(I8(1)), const Integer(I8(2)));
                return;
            }
        "#,
    );
}

#[test]
fn test_le() {
    mir_snapshot_test(
        "fn main(): 1 <= 2",
        r#"
            let _0: bool;

            bb0: {
                _0 = Le(const Integer(I8(1)), const Integer(I8(2)));
                return;
            }
        "#,
    );
}

#[test]
fn test_gt() {
    mir_snapshot_test(
        "fn main(): 2 > 1",
        r#"
            let _0: bool;

            bb0: {
                _0 = Gt(const Integer(I8(2)), const Integer(I8(1)));
                return;
            }
        "#,
    );
}

#[test]
fn test_ge() {
    mir_snapshot_test(
        "fn main(): 2 >= 1",
        r#"
            let _0: bool;

            bb0: {
                _0 = Ge(const Integer(I8(2)), const Integer(I8(1)));
                return;
            }
        "#,
    );
}

#[test]
fn test_bitwise_and() {
    mir_snapshot_test(
        "fn main(): 5 & 3",
        r#"
            let _0: int;

            bb0: {
                _0 = BitAnd(const Integer(I8(5)), const Integer(I8(3)));
                return;
            }
        "#,
    );
}

#[test]
fn test_deeply_nested_parentheses() {
    mir_snapshot_test(
        "fn main(): ((((1 + 2))))",
        r#"
            let _0: int;

            bb0: {
                _0 = Add(const Integer(I8(1)), const Integer(I8(2)));
                return;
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
            let _0: int;
            let _1: int;
            let _2: int;
            let _3: int;

            bb0: {
                _1 = Add(const Integer(I8(1)), const Integer(I8(2)));
                _2 = Add(_1, const Integer(I8(3)));
                _3 = Add(_2, const Integer(I8(4)));
                _0 = Add(_3, const Integer(I8(5)));
                return;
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
            let _0: int;
            let _1: int;
            let _2: int;
            let _3: int;

            bb0: {
                _1 = Mul(const Integer(I8(2)), const Integer(I8(3)));
                _2 = Add(const Integer(I8(1)), _1);
                _3 = Div(const Integer(I8(4)), const Integer(I8(2)));
                _0 = Sub(_2, _3);
                return;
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
