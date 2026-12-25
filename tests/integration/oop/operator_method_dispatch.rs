// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An operator on a value held at a class runs the body a written call of
//! its method runs: the instance's own class's override, reached through the
//! method's vtable slot when a class below the receiver's overrides it. So
//! `a + b` and `a.concat(b)` agree on every value, as do `a * n` and
//! `a.repeat(n)`, and a compound assignment `a += b`. The ownership checks
//! read the operator the same way: what an override keeps, the operator
//! keeps.

use super::utils::*;

const SUMS: &str = r#"
use system.ops

class M implements Addable, Multiplicable
    public var x int
    fn init(x int)
        self.x = x
    public fn concat(other M) M
        return M(self.x + other.x)
    public fn repeat(count int) M
        return M(self.x * count)

class N extends M
    fn init(x int)
        super.init(x)
    public fn concat(other M) M
        return M(self.x * 100 + other.x)
    public fn repeat(count int) M
        return M(self.x * 1000 + count)
"#;

fn with_sums(program: &str) -> String {
    format!("{SUMS}\n{program}")
}

#[test]
fn plus_on_a_base_held_value_runs_the_subclass_concat() {
    assert_runs_with_output(
        &with_sums(
            r#"
fn main()
    let a M = N(1)
    let b M = M(2)
    println(f"{(a + b).x} {a.concat(b).x}")
"#,
        ),
        "102 102",
    );
}

#[test]
fn times_on_a_base_held_value_runs_the_subclass_repeat() {
    assert_runs_with_output(
        &with_sums(
            r#"
fn main()
    let a M = N(3)
    println(f"{(a * 4).x} {a.repeat(4).x}")
"#,
        ),
        "3004 3004",
    );
}

#[test]
fn compound_assignment_on_a_base_held_value_runs_the_subclass_concat() {
    assert_runs_with_output(
        &with_sums(
            r#"
fn main()
    var a M = N(1)
    a += M(2)
    println(f"{a.x}")
"#,
        ),
        "102",
    );
}

#[test]
fn plus_on_a_base_instance_held_at_the_base_runs_the_base_concat() {
    assert_runs_with_output(
        &with_sums(
            r#"
fn main()
    let a M = M(1)
    let b M = N(2)
    println(f"{(a + b).x} {a.concat(b).x}")
"#,
        ),
        "3 3",
    );
}

#[test]
fn plus_on_a_parameter_held_at_the_base_runs_each_instances_concat() {
    assert_runs_with_output(
        &with_sums(
            r#"
fn add(a M, b M) int
    return (a + b).x

fn main()
    println(f"{add(N(1), M(2))} {add(M(1), M(2))}")
"#,
        ),
        "102 3",
    );
}

#[test]
fn plus_on_a_class_no_class_extends_runs_its_own_concat() {
    assert_runs_with_output(
        r#"
use system.ops

class Leaf implements Addable
    public var x int
    fn init(x int)
        self.x = x
    public fn concat(other Leaf) Leaf
        return Leaf(self.x - other.x)

fn main()
    let a = Leaf(5)
    println(f"{(a + Leaf(2)).x}")
"#,
        "3",
    );
}

#[test]
fn plus_on_a_value_held_at_a_middle_class_runs_the_instances_concat() {
    assert_runs_with_output(
        r#"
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
        return M(self.x * 10 + other.x)

class O extends N
    fn init(x int)
        super.init(x)
    public fn concat(other M) M
        return M(self.x * 100 + other.x)

fn main()
    let a N = N(1)
    let b N = O(1)
    println(f"{(a + N(2)).x} {(b + N(2)).x} {b.concat(N(2)).x}")
"#,
        "12 102 102",
    );
}

const CONNS: &str = r#"
use system.ops

class Conn implements Addable
    public var id int
    var peer Conn?
    fn init(id int, peer Conn?)
        self.id = id
        self.peer = peer
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Conn) Conn
        return Conn(self.id + 10, None)

class Linked extends Conn
    fn init(id int)
        super.init(id, None)
    public fn concat(other Conn) Conn
        return Conn(self.id + 20, Some(other))
"#;

fn with_conns(program: &str) -> String {
    format!("{CONNS}\n{program}")
}

/// Only the override keeps its argument, and the operator may run it, so
/// the operand the operator hands it is consumed, as `a.concat(b)` written
/// consumes it.
#[test]
fn an_operand_only_an_override_keeps_cannot_be_used_after_the_operator() {
    assert_compiler_error(
        &with_conns(
            r#"
fn main()
    let a Conn = Linked(1)
    let b = Conn(2, None)
    let _sum = a + b
    println(f"{b.id}")
"#,
        ),
        "'b' was consumed",
    );
}

/// A function whose operator may run the keeping override keeps its
/// parameter, so the caller's binding moves into the call.
#[test]
fn a_function_keeps_what_an_override_its_operator_runs_keeps() {
    assert_compiler_error(
        &with_conns(
            r#"
fn join(x Conn, y Conn) Conn
    return x + y

fn main()
    let a Conn = Linked(1)
    let b = Conn(2, None)
    let _sum = join(a, b)
    println(f"{b.id}")
"#,
        ),
        "'b' was consumed by 'join'",
    );
}

/// The override keeps `b` inside the sum: `b` is released with the sum, and
/// every hooked value has one holder throughout.
#[test]
fn an_operand_an_override_keeps_is_released_with_the_sum() {
    let program = with_conns(
        r#"
fn main()
    let a Conn = Linked(1)
    let b = Conn(2, None)
    if true
        let _sum = a + b
        println("built")
    println("after")
"#,
    );
    let expected = "built\nclosed 21\nclosed 2\nafter\nclosed 1";
    assert_heap_guard_output(&program, expected);
    assert_hook_check_output(&program, expected);
}

/// The operand is handed to the slot, which an override keeping it fills;
/// the base body filling it for a base instance keeps nothing, so it releases
/// the operand as it returns, as `a.concat(b)` written does.
#[test]
fn an_operand_handed_to_a_body_that_only_reads_it_is_released_by_that_body() {
    let program = with_conns(
        r#"
fn main()
    let a Conn = Conn(1, None)
    let b = Conn(2, None)
    if true
        let _sum = a + b
        println("built")
    println("after")
"#,
    );
    let expected = "closed 2\nbuilt\nclosed 11\nafter\nclosed 1";
    assert_heap_guard_output(&program, expected);
    assert_hook_check_output(&program, expected);
}
