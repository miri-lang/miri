// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Exits out of the middle of an expression: an arm of a `match` used as an
//! operand leaves with `return`, `break` or `continue` once the operands
//! before it are built. Each temporary the expression holds there is
//! released on the way out, once, as it is where the expression finishes.

use super::super::utils::assert_heap_guard_output;

const PRELUDE: &str = r#"
use system.collections.list
use system.collections.map
use system.collections.set

class Handle
    public var id int
    public fn drop(self)
        println(f"closed {self.id}")

class Named
    public var name String
    public fn equals(other Named) bool
        return self.name == other.name

struct Pair
    a String
    b String

struct Nested
    pair Pair
    tail String

fn mk(i int) Handle
    return Handle(i)

fn text(i int) String
    return f"t{i}"

fn bound(i int) Result<String, String>
    if i > 0
        return Result.Ok(f"v{i}")
    return Result.Err(f"e{i}")

fn number(i int) Result<int, String>
    if i > 0
        return Result.Ok(i)
    return Result.Err(f"e{i}")
"#;

/// `source` beside the helpers above, run under the heap guard, printing
/// `expected`.
fn assert_exits(source: &str, expected: &str) {
    assert_heap_guard_output(&format!("{PRELUDE}\n{source}"), expected);
}

/// A function returning `expression` rendered, whose `OPERAND` is a `match`
/// that reads a `String` or leaves the function, called once to finish and
/// once to leave: it prints `finished`, then `left`.
fn assert_returns_out_of(expression: &str, finished: &str) {
    let operand = "match bound(i)\n        Result.Ok(s): s\n        Result.Err(_): return 'left'";
    let value = expression.replace("OPERAND", operand);
    assert_exits(
        &format!(
            "fn probe(i int) String\n    let named = text(100)\n    let r = {value}\n    \
             return f\"{{r}} {{named}}\"\n\n\
             fn main()\n    println(probe(1))\n    println(probe(0))\n"
        ),
        &format!("{finished} t100\nleft"),
    );
}

#[test]
fn a_return_in_the_right_operand_of_an_equality_releases_the_left_one() {
    assert_returns_out_of("text(i) == OPERAND", "false");
    assert_returns_out_of("text(i) != OPERAND", "true");
}

#[test]
fn a_return_in_the_right_operand_of_an_ordering_releases_the_left_one() {
    assert_returns_out_of("text(i) < OPERAND", "true");
}

#[test]
fn a_return_in_the_last_operand_of_a_concatenation_releases_the_text_joined_so_far() {
    assert_returns_out_of("text(i) + OPERAND", "t1v1");
    assert_returns_out_of("text(i) + text(i + 1) + OPERAND", "t1t2v1");
}

#[test]
fn a_return_in_the_right_operand_of_a_membership_releases_the_value_looked_for() {
    assert_returns_out_of("text(i) in OPERAND", "false");
    assert_returns_out_of("text(i) in \"a\"..OPERAND", "true");
    assert_returns_out_of(
        "text(i) in match number(i)\n        Result.Ok(n): List([text(n)])\n        \
         Result.Err(_): return \"left\"",
        "true",
    );
    assert_returns_out_of(
        "text(i) in match number(i)\n        Result.Ok(n): {text(n)}\n        \
         Result.Err(_): return \"left\"",
        "true",
    );
}

#[test]
fn a_return_in_an_operand_a_test_guards_releases_the_operand_beside_it() {
    assert_returns_out_of("text(i) != \"t9\" and text(i) == OPERAND", "false");
    assert_returns_out_of("text(i) == \"t9\" or text(i) == OPERAND", "false");
}

#[test]
fn a_return_in_the_default_of_an_absent_value_releases_the_optional() {
    assert_returns_out_of("{text(i): text(i)}.get(\"z\") ?? OPERAND", "v1");
}

#[test]
fn a_return_in_an_interpolated_part_releases_the_parts_before_it() {
    assert_returns_out_of("f\"{text(i)} {OPERAND}\"", "t1 v1");
    assert_returns_out_of("f\"ab{text(i)}cd{OPERAND}ef{text(i)}\"", "abt1cdv1eft1");
    assert_returns_out_of("f\"{i:>5} {Named(text(i)).name} {OPERAND}\"", "    1 t1 v1");
}

#[test]
fn a_return_in_a_compared_aggregate_releases_the_aggregate_before_it() {
    assert_returns_out_of(
        "Pair(text(i), \"b\") == match number(i)\n        Result.Ok(n): Pair(text(n), \"b\")\n        \
         Result.Err(_): return \"left\"",
        "true",
    );
    assert_returns_out_of(
        "Named(text(i)) == match number(i)\n        Result.Ok(n): Named(text(n))\n        \
         Result.Err(_): return \"left\"",
        "true",
    );
    assert_returns_out_of(
        "(text(i), 1) < match number(i)\n        Result.Ok(n): (text(n), 2)\n        \
         Result.Err(_): return \"left\"",
        "true",
    );
}

#[test]
fn a_return_out_of_an_operand_of_an_operand_releases_what_both_expressions_hold() {
    assert_returns_out_of(
        "text(i) + match number(i + 1)\n        Result.Ok(n): text(n) + match bound(i)\n            \
         Result.Ok(s): s\n            Result.Err(_): return \"left\"\n        \
         Result.Err(e): e",
        "t1t2v1",
    );
}

#[test]
fn a_return_in_a_block_a_branch_of_an_operand_runs_releases_the_operand_before_it() {
    assert_returns_out_of(
        "text(i) + if i < 5\n        let z = match bound(i)\n            Result.Ok(s): s\n            \
         Result.Err(_): return \"left\"\n        z + \"!\"\n    else\n        \"no\"",
        "t1v1!",
    );
}

#[test]
fn a_return_in_the_value_an_assignment_stores_releases_the_operand_before_it() {
    assert_exits(
        r#"
fn field(i int) String
    var n = Nested(Pair(text(i), text(i)), text(i))
    n.pair.a = text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_): return "left"
    return n.pair.a

fn key(i int) String
    var m = {"t0": "a", "t1": "b"}
    m[text(i)] = text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_): return "left"
    return m.get("t1") ?? "none"

fn compound(i int) String
    var l = List([text(i)])
    l[text(i).length() - 2] += text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_): return "left"
    return l[0]

fn main()
    for i in 0..2
        println(f"{field(i)} {key(i)} {compound(i)}")
"#,
        "left left left\nt1v1 t1v1 t1t1v1",
    );
}

#[test]
fn a_return_in_a_returned_or_last_expression_releases_the_operand_before_it() {
    assert_exits(
        r#"
fn returned(i int) String
    return text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_): return text(50)

fn interpolated(i int) String
    return f"{text(i)}{match bound(i)
        Result.Ok(s): s
        Result.Err(_): return text(51)}"

fn last(i int) String
    text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_): return text(52)

fn main()
    for i in 0..2
        println(f"{returned(i)} {interpolated(i)} {last(i)}")
"#,
        "t50 t51 t52\nt1v1 t1v1 t1v1",
    );
}

#[test]
fn a_break_or_continue_in_an_operand_releases_what_the_pass_built() {
    assert_exits(
        r#"
fn main()
    for i in [1, 0, 2]
        let named = text(100)
        let r = f"{text(i)}-{match bound(i)
            Result.Ok(s): s
            Result.Err(_): continue}"
        println(f"{r} {named}")
    for i in [1, 0, 2]
        let named = text(100)
        let r = text(i) + match bound(i)
            Result.Ok(s): s
            Result.Err(_): break
        println(f"{r} {named}")
"#,
        "t1-v1 t100\nt2-v2 t100\nt1v1 t100",
    );
}

#[test]
fn an_exit_from_a_loop_inside_an_operand_keeps_the_operand_outside_the_loop() {
    assert_exits(
        r#"
fn probe(i int) String
    return text(i) + match bound(i)
        Result.Ok(s): s
        Result.Err(_)
            var joined = ""
            for n in 0..9
                let piece = text(n) + match bound(n - 1)
                    Result.Ok(s): s
                    Result.Err(_): continue
                let more = piece + match bound(4 - n)
                    Result.Ok(s): s
                    Result.Err(_): break
                joined = joined + more
            joined

fn main()
    println(probe(1))
    println(probe(0))
"#,
        "t1v1\nt0t2v1v2t3v2v1",
    );
}

#[test]
fn a_return_in_an_operand_of_a_forall_pass_releases_what_the_pass_built() {
    assert_exits(
        r#"
fn main()
    forall i in 0..3
        let r = text(i) + match bound(i - 1)
            Result.Ok(s): s
            Result.Err(_): return
        println(r)
"#,
        "t2v1",
    );
}

#[test]
fn a_return_in_an_operand_of_a_generic_body_or_a_closure_releases_the_operand_before_it() {
    assert_exits(
        r#"
fn same<T>(a T, other T?) bool
    let held = List([a])
    return List([a]) == match other
        Some(v): held
        None: return false

fn main()
    println(f"{same(text(1), None)} {same(text(1), Some(text(1)))}")
    println(f"{same(1, None)} {same(1, Some(1))}")
    let join = fn(i int) String
        return text(i) + match bound(i)
            Result.Ok(s): s
            Result.Err(_): return text(9)
    println(f"{join(0)} {join(1)}")
"#,
        "false true\nfalse true\nt9 t1v1",
    );
}

#[test]
fn an_exit_ends_the_resources_of_its_statement_before_the_bindings_of_its_scope() {
    assert_exits(
        r#"
fn probe(i int) String
    let named = mk(1)
    let r = mk(i + 10).id + mk(i + 20).id + named.id + match number(i)
        Result.Ok(n): n
        Result.Err(_): return "left"
    return f"{r}"

fn main()
    println(probe(1))
    println(probe(0))
    for i in 0..1
        let named = mk(2)
        let r = mk(30).id + named.id + match number(i)
            Result.Ok(n): n
            Result.Err(_): break
        println(f"{r}")
    println("end")
"#,
        "closed 21\nclosed 11\nclosed 1\n34\nclosed 20\nclosed 10\nclosed 1\nleft\n\
         closed 30\nclosed 2\nend",
    );
}
