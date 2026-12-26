// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Values that agree on a type with no declaration to settle it — the
//! elements of one literal, the branches of one `if` or `match` — agree on
//! the first one's type, or, where it does not hold the others, on the first
//! type among them that does. A bare value beside an optional of its type
//! is that optional's `Some`, so `[7, Some(2)]` holds `int?` as `[Some(2), 7]`
//! does. Where no one value's type holds the others, their types join
//! position by position, so tuple literals `(7, 1)` and `(Some(2), 1)` join
//! at `(int?, int)` and array literals `[7]` and `[Some(2)]` at `[int?; 1]`: the order a bare value and an optional are written in
//! never decides whether the program is accepted.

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
fn tuple_literals_mixing_a_bare_value_and_an_optional_join_position_by_position() {
    assert_heap_guard_output(
        r#"
fn main()
    let a = [(Some(2), 1), (7, 1)]
    let b = [(7, 1), (Some(2), 1)]
    let c = [(Some(1), 2), (3, Some(4))]
    println(f"{a[0].0} {a[1].0} {b[0].0} {b[1].0}")
    println(f"{c[0].0} {c[0].1} {c[1].0} {c[1].1}")
"#,
        "Some(2) Some(7) Some(7) Some(2)\nSome(1) Some(2) Some(3) Some(4)",
    );
}

#[test]
fn tuple_branches_mixing_a_bare_value_and_an_optional_join_position_by_position() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 1
    let a = (7, 1) if n == 2 else (Some(2), 1)
    let b = (Some(2), 1) if n == 2 else (7, 1)
    let c = match n
        1: (7, "x")
        _: (Some(2), "y")
    println(f"{a.0} {b.0} {c.0} {c.1}")
"#,
        "Some(2) Some(7) Some(7) x",
    );
}

#[test]
fn a_counted_tuple_position_joined_at_an_optional_has_one_holder() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 3
    let held = f"held{n}"
    let pairs = [(held, n), (Some(f"b{n}"), 4)]
    let picked = (held, 1) if n == 2 else (Some(f"c{n}"), 2)
    println(f"{pairs[0].0} {pairs[1].0} {picked.0} {held}")
"#,
        "Some(held3) Some(b3) Some(c3) held3",
    );
}

#[test]
fn a_tuple_value_beside_a_wider_tuple_literal_is_refused_in_either_order() {
    let refusal = "Array elements must have the same type";
    assert_compiler_error(
        "fn main()\n    let t = (7, 1)\n    let a = [t, (Some(2), 1)]\n",
        refusal,
    );
    assert_compiler_error(
        "fn main()\n    let t = (7, 1)\n    let a = [(Some(2), 1), t]\n",
        refusal,
    );
    assert_compiler_error(
        "fn main()\n    let t = (7, 1)\n    let n = 1\n    let a = t if n == 1 else (Some(2), 1)\n",
        "every branch yields the value of the whole expression",
    );
}

#[test]
fn a_tuple_position_holding_none_beside_a_bare_value_is_refused_in_either_order() {
    let refusal = "Array elements must have the same type";
    assert_compiler_error("fn main()\n    let a = [(None, 1), (7, 1)]\n", refusal);
    assert_compiler_error("fn main()\n    let a = [(7, 1), (None, 1)]\n", refusal);
}

#[test]
fn a_tuple_joins_through_an_optional_a_nested_tuple_and_a_map_value() {
    assert_heap_guard_output(
        r#"
fn main()
    let a = [Some((Some(2), 1)), (7, 1)]
    let c = [((7, 1), 2), ((Some(2), 1), 2)]
    let m = {"a": (7, 1), "b": (Some(2), 1)}
    let first = a[1]
    let shown = match first
        Some(t): f"{t.0} {t.1}"
        None: "none"
    println(f"{shown} | {c[0].0.0} {c[1].0.0} | {m['a'].0} {m['b'].0}")
"#,
        "Some(7) 1 | Some(7) Some(2) | Some(7) Some(2)",
    );
}

#[test]
fn a_resource_in_a_tuple_position_joined_at_an_optional_is_dropped_once() {
    assert_heap_guard_output(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    let tokens = [(Token(1), 1), (Some(Token(2)), 2)]
    let n = 1
    let picked = (Token(3), 1) if n == 2 else (Some(Token(4)), 2)
    println(f"{tokens.length()} {picked.1}")
"#,
        "2 2\ndrop 4\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_tuple_value_nested_in_a_tuple_literal_is_not_widened() {
    assert_compiler_error(
        "fn main()\n    let t = (7, 1)\n    let a = [(t, 1), ((Some(2), 1), 1)]\n",
        "Array elements must have the same type",
    );
}

#[test]
fn nested_collection_literals_mixing_a_bare_value_and_an_optional_join_at_the_optional() {
    assert_heap_guard_output(
        r#"
fn main()
    let a = [[Some(2)], [7]]
    let b = [[7, 8], [Some(9), None]]
    let m = {"a": [7], "b": [Some(2)]}
    let rows = [{"x": 1}, {"x": Some(2)}]
    println(f"{a[0][0]} {a[1][0]} {b[0][1]} {b[1][0]} {b[1][1]}")
    println(f"{m['a'][0]} {m['b'][0]} {rows[0]['x']} {rows[1]['x']}")
"#,
        "Some(2) Some(7) Some(8) Some(9) None\nSome(7) Some(2) Some(1) Some(2)",
    );
}

#[test]
fn collection_branches_mixing_a_bare_value_and_an_optional_join_at_the_optional() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 3
    let a = [7] if n == 2 else [Some(2)]
    let b = match n
        3: ["s", "u"]
        _: [Some("t"), None]
    println(f"{a[0]} {b[0]}")
"#,
        "Some(2) Some(s)",
    );
}

#[test]
fn a_collection_value_beside_a_wider_collection_literal_is_refused_in_either_order() {
    let refusal = "Array elements must have the same type";
    assert_compiler_error(
        "fn main()\n    let r = [7]\n    let a = [r, [Some(2)]]\n",
        refusal,
    );
    assert_compiler_error(
        "fn main()\n    let r = [7]\n    let a = [[Some(2)], r]\n",
        refusal,
    );
    assert_compiler_error("fn main()\n    let a = [[7, 8], [Some(2)]]\n", refusal);
    assert_compiler_error(
        "fn main()\n    let n = 1\n    let a = [7] if n == 1 else [Some(2), None]\n",
        "every branch yields the value of the whole expression",
    );
}

#[test]
fn literals_nested_at_any_depth_join_at_the_optional() {
    assert_heap_guard_output(
        r#"
fn main()
    let n = 4
    let a = [[[7]], [[Some(2)]]]
    let b = [[(7, 1)], [(Some(2), 1)]]
    let c = [["a"], [Some(f"b{n}")]]
    let d = [{"k": [1]}, {"k": [Some(2)]}]
    let e = ["x", Some("y")] if n == 4 else ["z", "w"]
    println(f"{a[0][0][0]} {a[1][0][0]} {b[0][0].0} {b[1][0].0} {c[0][0]} {c[1][0]}")
    println(f"{d[0]['k'][0]} {d[1]['k'][0]} {e[0]} {e[1]}")
"#,
        "Some(7) Some(2) Some(7) Some(2) Some(a) Some(b4)\nSome(1) Some(2) Some(x) Some(y)",
    );
}

#[test]
fn a_variable_inside_a_nested_literal_is_held_as_an_optional_in_either_order() {
    assert_heap_guard_output(
        r#"
fn main()
    let x = 7
    let s = f"s{x}"
    let a = [[x], [Some(2)]]
    let b = [[Some(2)], [x]]
    let c = [[s, "t"], [None, Some("u")]]
    let d = [x] if x == 1 else [Some(4)]
    let y = Some(3)
    let e = [[y], [Some(Some(2))]]
    println(f"{a[0][0]} {b[1][0]} {c[0][0]} {c[1][0]} {d[0]} {e[0][0]} {s}")
"#,
        "Some(7) Some(7) Some(s7) None Some(4) Some(Some(3)) s7",
    );
}

#[test]
fn a_resource_variable_inside_a_nested_literal_is_dropped_once() {
    assert_heap_guard_output(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn main()
    let t = Token(1)
    let tokens = [[t], [Some(Token(2))]]
    println(f"{tokens.length()}")
"#,
        "2\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_variable_an_optional_element_does_not_hold_is_refused_in_either_order() {
    let refusal = "Array elements must have the same type";
    assert_compiler_error(
        "fn main()\n    let x = 7\n    let a = [[x], [Some(\"a\")]]\n",
        refusal,
    );
    assert_compiler_error(
        "fn main()\n    let x = 7\n    let a = [[Some(\"a\")], [x]]\n",
        refusal,
    );
}

#[test]
fn a_collection_constructor_stores_a_variable_as_its_optional_element() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    let x = 7
    let s = f"s{x}"
    let numbers = List<int?>([x, None])
    let texts = List<String?>([s])
    println(f"{numbers[0]} {numbers[1]} {texts[0]} {s}")
"#,
        "Some(7) None Some(s7) s7",
    );
}

#[test]
fn a_collection_constructor_refuses_a_variable_its_optional_element_does_not_hold() {
    assert_compiler_error(
        "use system.collections.list\n\nfn main()\n    let x int = 7\n    let a = List<i8?>([x])\n",
        "List<i8?>(...) expects an array or list of 'i8?', but this element is 'int'",
    );
    assert_compiler_error(
        "use system.collections.set\n\nfn main()\n    let x int = 7\n    let a = Set<i8>({x})\n",
        "Set<i8>(...) expects a set literal of 'i8', but this element is 'int'",
    );
}
