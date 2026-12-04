// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class running an `init` is called like a method: the instance being
//! built is the receiver, and the call keeps only the resources that `init`
//! keeps. A resource the `init` only reads is lent: the binding stays the
//! caller's, usable after the constructor, and its hook runs where the
//! binding's scope ends. One the `init` stores, or hands to a keeper, is
//! consumed. A class with no `init` builds its instance from the arguments
//! field by field, so it keeps every resource it is handed. A generic class
//! built with its type arguments written (`Box<Node>(v: n)`) follows the same
//! rules as a class named bare. Every test runs
//! under `MIRI_HOOK_CHECK=1` and reads the exact order of the hook's output.

use super::super::utils::*;

const NODE: &str = r#"
class Node
    var val int
    fn init(v int)
        self.val = v
    fn drop(self)
        println(f"drop {self.val}")
"#;

fn with_node(program: &str) -> String {
    format!("{NODE}\n{program}")
}

#[test]
fn an_init_that_only_reads_a_resource_lends_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    fn init(n Node)
        self.v = n.val

fn main()
    if true
        let a = Node(1)
        let s = Summary(a)
        println(f"still {a.val} {s.v}")
    println("end")
"#,
        ),
        "still 1 1\ndrop 1\nend",
    );
}

#[test]
fn an_init_that_only_reads_an_optional_borrows_the_binding_it_is_lent() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    fn init(n Node?)
        let seen = match n
            Some(x): x.val
            None: -1
        self.v = seen

fn main()
    if true
        let a = Node(1)
        let s = Summary(a)
        let t = Summary(None)
        println(f"still {a.val} {s.v} {t.v}")
    println("end")
"#,
        ),
        "still 1 1 -1\ndrop 1\nend",
    );
}

#[test]
fn an_init_reached_by_a_named_argument_lends_what_it_only_reads() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    var w int
    fn init(w int, n Node)
        self.v = n.val
        self.w = w

fn main()
    if true
        let a = Node(2)
        let s = Summary(n: a, w: 5)
        println(f"still {a.val} {s.v} {s.w}")
    println("end")
"#,
        ),
        "still 2 2 5\ndrop 2\nend",
    );
}

#[test]
fn an_inherited_init_that_only_reads_a_resource_lends_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    fn init(n Node)
        self.v = n.val

class Detailed extends Summary
    fn twice() int
        return self.v * 2

fn main()
    if true
        let a = Node(3)
        let d = Detailed(a)
        println(f"still {a.val} {d.twice()}")
    println("end")
"#,
        ),
        "still 3 6\ndrop 3\nend",
    );
}

#[test]
fn a_function_returning_a_value_whose_init_only_reads_its_parameter_lends_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Summary
    var v int
    fn init(n Node)
        self.v = n.val

fn summarize(n Node) Summary
    return Summary(n)

fn main()
    if true
        let a = Node(4)
        let s = summarize(a)
        println(f"still {a.val} {s.v}")
    println("end")
"#,
        ),
        "still 4 4\ndrop 4\nend",
    );
}

#[test]
fn an_init_that_stores_a_resource_keeps_it_with_the_instance() {
    assert_hook_check_output(
        &with_node(
            r#"
class Keeper
    var n Node
    fn init(n Node)
        self.n = n

fn main()
    if true
        let a = Node(5)
        let k = Keeper(a)
        println(f"kept {k.n.val}")
    println("end")
"#,
        ),
        "kept 5\ndrop 5\nend",
    );
}

#[test]
fn an_init_that_stores_a_resource_consumes_the_argument() {
    assert_compiler_error(
        &with_node(
            r#"
class Keeper
    var n Node
    fn init(n Node)
        self.n = n

fn main()
    let a = Node(5)
    let k = Keeper(a)
    println(f"{a.val} {k.n.val}")
"#,
        ),
        "'a' was consumed by 'Keeper'",
    );
}

#[test]
fn an_init_that_hands_a_resource_to_a_keeper_consumes_the_argument() {
    assert_compiler_error(
        &with_node(
            r#"
class Keeper
    var n Node
    fn init(n Node)
        self.n = n

fn finish(n Node) int
    let k = Keeper(n)
    return k.n.val

class Closer
    var v int
    fn init(n Node)
        self.v = n.val
        finish(n)

fn main()
    let a = Node(6)
    let c = Closer(a)
    println(f"{a.val} {c.v}")
"#,
        ),
        "'a' was consumed by 'Closer'",
    );
}

#[test]
fn a_class_built_field_by_field_consumes_every_resource() {
    assert_compiler_error(
        &with_node(
            r#"
class Holder
    var n Node
    var w int

fn main()
    let a = Node(7)
    let h = Holder(n: a, w: 1)
    println(f"{a.val} {h.w}")
"#,
        ),
        "'a' was consumed by 'Holder'",
    );
}

#[test]
fn a_generic_class_built_from_a_parameter_keeps_it_with_the_returned_value() {
    assert_hook_check_output(
        &with_node(
            r#"
class Box<T>
    var v T

fn wrap(n Node) Box<Node>
    return Box<Node>(v: n)

fn main()
    if true
        let a = Node(1)
        let b = wrap(a)
        println(f"wrapped {b.v.val}")
    println("end")
"#,
        ),
        "wrapped 1\ndrop 1\nend",
    );
}

#[test]
fn a_function_returning_a_generic_class_built_from_its_parameter_consumes_the_argument() {
    assert_compiler_error(
        &with_node(
            r#"
class Box<T>
    var v T

fn wrap(n Node) Box<Node>
    return Box<Node>(v: n)

fn main()
    let a = Node(1)
    let b = wrap(a)
    println(f"{a.val} {b.v.val}")
"#,
        ),
        "'a' was consumed by 'wrap'",
    );
}

#[test]
fn a_generic_class_built_field_by_field_consumes_every_resource() {
    assert_compiler_error(
        &with_node(
            r#"
class Box<T>
    var v T

fn main()
    let a = Node(7)
    let b = Box<Node>(v: a)
    println(f"{a.val} {b.v.val}")
"#,
        ),
        "'a' was consumed by 'Box'",
    );
}

#[test]
fn a_generic_class_whose_init_only_reads_a_resource_lends_it() {
    assert_hook_check_output(
        &with_node(
            r#"
class Tagged<T>
    var tag T
    var v int
    fn init(tag T, n Node)
        self.tag = tag
        self.v = n.val

fn main()
    if true
        let a = Node(8)
        let t = Tagged<String>("x", a)
        println(f"still {a.val} {t.tag} {t.v}")
    println("end")
"#,
        ),
        "still 8 x 8\ndrop 8\nend",
    );
}

#[test]
fn a_generic_class_whose_init_stores_a_resource_consumes_the_argument() {
    assert_compiler_error(
        &with_node(
            r#"
class Tagged<T>
    var tag T
    var n Node
    fn init(tag T, n Node)
        self.tag = tag
        self.n = n

fn main()
    let a = Node(9)
    let t = Tagged<String>("x", a)
    println(f"{a.val} {t.tag}")
"#,
        ),
        "'a' was consumed by 'Tagged'",
    );
}
