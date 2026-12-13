// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Values that agree on a type with no declaration to settle it — the
//! elements of one literal, the branches of one `if` or `match` — agree on
//! the first one's type, or, where it does not hold the others, on the first
//! optional among them that does. A bare value beside an optional of its type
//! is that optional's `Some`, so `[7, Some(2)]` holds `int?` as `[Some(2), 7]`
//! does: the order a bare value and an optional are written in never decides
//! whether the program is accepted.

use super::utils::*;

#[test]
fn a_bare_element_before_or_after_a_some_is_held_as_an_optional() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let a = [Some(2), 7]
    let b = [7, Some(2)]
    let c = List([7, 8, Some(9)])
    let x = 5
    let d = [x, None, Some(1)]
    println(f"{a[0]} {a[1]} {b[0]} {b[1]}")
    println(f"{c[0]} {c[1]} {c[2]} {d[0]} {d[1]} {d[2]}")
"#,
        "Some(2) Some(7) Some(7) Some(2)\nSome(7) Some(8) Some(9) Some(5) None Some(1)",
    );
}

#[test]
fn a_counted_bare_element_before_a_some_has_one_holder() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 3
    let held = f"held{n}"
    let names = [held, Some(f"b{n}"), None]
    let picked = held if n == 2 else Some(f"c{n}")
    println(f"{names[0]} {names[1]} {names[2]} {picked} {held}")
"#,
        "Some(held3) Some(b3) None Some(c3) held3",
    );
}

#[test]
fn a_bare_resource_before_a_some_is_dropped_once() {
    assert_heap_guard_output(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    let tokens = [Token(1), Some(Token(2)), None]
    let n = 1
    let picked = Token(3) if n == 2 else Some(Token(4))
    let held = match picked
        Some(t): t.id
        None: 0
    println(f"{tokens.length()} {held}")
"#,
        "3 4\ndrop 4\ndrop 1\ndrop 2",
    );
}

#[test]
fn map_keys_and_values_mix_bare_and_optional_in_either_order() {
    assert_heap_guard_output(
        r#"
fn main()
    let first = {"a": 1, "b": Some(2)}
    let second = {"a": Some(1), "b": 2}
    println(f"{first['a']} {first['b']} {second['a']} {second['b']}")
"#,
        "Some(1) Some(2) Some(1) Some(2)",
    );
}

#[test]
fn a_bare_branch_before_or_after_a_some_is_held_as_an_optional() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 1
    let a = match n
        1: Some(2)
        _: 7
    let b = match n
        1: 7
        _: Some(2)
    let c = Some(2) if n == 2 else 7
    let d = 7 if n == 2 else Some(2)
    let e = if n == 1: 3 else: Some(4)
    println(f"{a} {b} {c} {d} {e}")
"#,
        "Some(2) Some(7) Some(7) Some(2) Some(3)",
    );
}

#[test]
fn a_nested_optional_holds_a_shallower_one_in_either_order() {
    assert_heap_guard_output(
        r#"
fn main()
    let a = [Some(Some(3)), Some(2)]
    let b = [Some(2), Some(Some(3))]
    println(f"{a[0]} {a[1]} {b[0]} {b[1]}")
"#,
        "Some(Some(3)) Some(Some(2)) Some(Some(2)) Some(Some(3))",
    );
}

#[test]
fn a_bare_value_beside_an_optional_of_another_type_is_refused_in_either_order() {
    assert_compiler_error(
        r#"
fn main()
    let a = [7, Some("a")]
"#,
        "the first is `int`, but this one is `String?`",
    );
    assert_compiler_error(
        r#"
fn main()
    let a = [Some("a"), 7]
"#,
        "the first is `String?`, but this one is `int`",
    );
    assert_compiler_error(
        r#"
fn main()
    let n = 1
    let a = match n
        1: 7
        _: Some("a")
"#,
        "every branch yields the value of the whole expression",
    );
}

#[test]
fn a_set_refuses_an_optional_element_in_either_order() {
    let refusal = "a Set element cannot be optional, but this one is `int?`";
    assert_compiler_error("fn main()\n    let a = {Some(2), 7}\n", refusal);
    assert_compiler_error("fn main()\n    let a = {7, Some(2)}\n", refusal);
}

#[test]
fn tuples_mixing_a_bare_value_and_an_optional_give_one_answer_in_either_order() {
    let refusal = "Array elements must have the same type";
    assert_compiler_error("fn main()\n    let a = [(Some(2), 1), (7, 1)]\n", refusal);
    assert_compiler_error("fn main()\n    let a = [(7, 1), (Some(2), 1)]\n", refusal);
}
