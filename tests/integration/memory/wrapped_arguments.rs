// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource binding handed, bare, to an optional parameter, field or
//! element that consumes it is wrapped as `Some(..)` around the binding's own
//! reference, even when a later operand of the same call or constructor reads
//! the binding (`keep(a, a.val)`). That operand sees the value from before
//! the call, and the wrapped value has one holder throughout, which
//! `MIRI_HOOK_CHECK=1` traps otherwise. Every test reads the exact order of
//! the hook's output.

use super::super::utils::*;

const NODE: &str = r#"
class Node
    var val int
    var next Node?
    fn init(v int)
        self.val = v
    fn drop(self)
        println(f"drop {self.val}")
"#;

fn with_node(program: &str) -> String {
    format!("{NODE}\n{program}")
}

#[test]
fn a_function_keeping_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
fn keep(n Node?, v int) Node?
    println(f"keep {v}")
    return n

fn main()
    let a = Node(1)
    if true
        let _k = keep(a, a.val)
        println("kept")
    println("end")
"#,
        ),
        "keep 1\nkept\ndrop 1\nend",
    );
}

#[test]
fn a_later_argument_reading_a_string_field_sees_it_before_the_call() {
    assert_hook_check_output(
        r#"
class Named
    var name String
    fn drop(self)
        println(f"drop {self.name}")

fn keep(n Named?, label String) Named?
    println(f"keep {label}")
    return n

fn main()
    let a = Named(name: "one")
    if true
        let _k = keep(a, a.name)
        println("kept")
    println("end")
"#,
        "keep one\nkept\ndrop one\nend",
    );
}

#[test]
fn a_resource_read_out_of_a_kept_binding_lent_after_it_is_refused() {
    assert_compiler_error(
        &with_node(
            r#"
fn keep(n Node?, peek Node?) Node?
    return n

fn main()
    var a = Node(1)
    a.next = Node(2)
    let _k = keep(a, a.next)
"#,
        ),
        "'a.next' is read out of 'a', which 'keep' keeps",
    );
}

#[test]
fn a_resource_read_out_of_a_kept_binding_lent_before_it_is_refused() {
    assert_compiler_error(
        &with_node(
            r#"
fn keep(peek Node?, n Node?) Node?
    return n

fn main()
    var a = Node(1)
    a.next = Node(2)
    let _k = keep(a.next, a)
"#,
        ),
        "fix: pass 'a' alone, and read what 'keep' needs from 'a.next' before the call",
    );
}

#[test]
fn a_method_lent_a_resource_out_of_the_binding_it_keeps_is_refused() {
    assert_compiler_error(
        &with_node(
            r#"
class Shelf
    var held Node?
    fn put(n Node?, peek Node?)
        self.held = n

fn main()
    var s = Shelf(held: None)
    var a = Node(1)
    a.next = Node(2)
    s.put(a, a.next)
"#,
        ),
        "'a.next' is read out of 'a', which 'put' keeps",
    );
}

#[test]
fn a_method_keeping_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
class Shelf
    var held Node?
    fn put(n Node?, v int)
        println(f"put {v}")
        self.held = n

fn main()
    if true
        var s = Shelf(held: None)
        let a = Node(1)
        s.put(a, a.val)
        println("stored")
    println("end")
"#,
        ),
        "put 1\nstored\ndrop 1\nend",
    );
}

#[test]
fn an_init_keeping_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
class Holder
    var n Node?
    var v int
    fn init(n Node?, v int)
        self.n = n
        self.v = v

fn main()
    if true
        let a = Node(1)
        let h = Holder(a, a.val)
        println(f"held {h.v}")
    println("end")
"#,
        ),
        "held 1\ndrop 1\nend",
    );
}

#[test]
fn a_class_field_taking_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
class Holder
    var n Node?
    var v int

fn main()
    if true
        let a = Node(1)
        let h = Holder(n: a, v: a.val)
        println(f"held {h.v}")
    println("end")
"#,
        ),
        "held 1\ndrop 1\nend",
    );
}

#[test]
fn a_struct_field_taking_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
struct Pair
    n Node?
    v int

fn main()
    if true
        let a = Node(1)
        let p = Pair(n: a, v: a.val)
        println(f"held {p.v}")
    println("end")
"#,
        ),
        "held 1\ndrop 1\nend",
    );
}

#[test]
fn a_tuple_element_taking_a_wrapped_binding_beside_a_read_of_it_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
fn main()
    if true
        let a = Node(1)
        let t (Node?, int) = (a, a.val)
        println(f"held {t.1}")
    println("end")
"#,
        ),
        "held 1\ndrop 1\nend",
    );
}

#[test]
fn a_wrapped_binding_read_before_it_by_an_earlier_argument_holds_it_once() {
    assert_hook_check_output(
        &with_node(
            r#"
fn keep(v int, n Node?) Node?
    println(f"keep {v}")
    return n

fn main()
    let a = Node(1)
    if true
        let _k = keep(a.val, a)
        println("kept")
    println("end")
"#,
        ),
        "keep 1\nkept\ndrop 1\nend",
    );
}
