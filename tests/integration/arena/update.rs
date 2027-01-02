// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `update` hands the element's own place to the function it is given: the
//! element is changed where it is, with no copy of it or of what it holds, and
//! a resource stays the arena's through it.

use super::super::utils::*;
use crate::utils::miri_run_with_env_multiple;

/// A struct, which a write copies when another name shares it, holding a list
/// it would copy too: a thousand updates copy neither.
#[test]
fn an_update_copies_neither_the_element_nor_what_it_holds() {
    let source = r#"
use system.collections.arena
use system.collections.list

struct Node
    edges [int]
    label String

fn main()
    var nodes = Arena<Node>()
    let at = nodes.insert(Node(edges: List([1]), label: "x" + "y"))
    for i in 0..1000
        if not nodes.update(at, fn(n out Node): n.edges.push(i)): println("stale")
    match nodes.get(at)
        Some(node): println(f"{node.edges.length()}")
        None: println("none")
"#;
    let result = miri_run_with_env_multiple(source, &[("MIRI_RC_STATS", "1")]);
    assert!(result.success, "the program failed:\n{}", result.output());
    assert_eq!(result.stdout.trim_end(), "1001", "{}", result.stderr);
    assert!(
        result.stderr.contains(" cow_copy=0 "),
        "an update copied the element:\n{}",
        result.stderr
    );
}

/// An element with a `drop` hook is changed in place, or replaced with the old
/// one released at the write, and each hook runs once.
#[test]
fn an_update_changes_or_replaces_a_resource_in_its_slot() {
    let source = r#"
use system.collections.arena

class Guard
    var name String
    fn drop(self)
        println(f"drop {self.name}")

fn main()
    var guards = Arena<Guard>()
    let a = guards.insert(Guard(name: "a" + "1"))
    let b = guards.insert(Guard(name: "b" + "1"))
    let suffix = "!" + "?"
    if not guards.update(a, fn(g out Guard): g.name = g.name + suffix): println("stale")
    if not guards.update(b, fn(g out Guard): g = Guard(name: "new")): println("stale")
    match guards.remove(a)
        Some(taken): println(taken.name)
        None: println("none")
    if guards.update(a, fn(g out Guard): g.name = "never"): println("a stale handle updated")
    println("end")
"#;
    let expected = "drop b1\na1!?\ndrop a1!?\nend\ndrop new";
    assert_hook_check_output(source, expected);
    assert_heap_guard_output(source, expected);
}

/// A struct or tuple element is changed in place member by member, or replaced
/// whole: the resource it holds stays the arena's, or closes at the write.
#[test]
fn an_update_changes_the_members_an_element_holds() {
    let source = r#"
use system.io
use system.collections.arena
use system.collections.list

class Conn
    var id int

    fn drop(self)
        println(f"closed {self.id}")

struct Held
    name String
    marks [int]
    conn Conn

fn main()
    var nodes = Arena<Held>()
    let a = nodes.insert(Held(name: f"n{1}", marks: List([1]), conn: Conn(id: 1)))
    let b = nodes.insert(Held(name: f"n{2}", marks: List([2, 3]), conn: Conn(id: 2)))
    if not nodes.update(a, fn(h out Held): h.marks.push(5)): println("stale")
    if not nodes.update(a, fn(h out Held): h.name = h.name + "!"): println("stale")
    if not nodes.update(b, fn(h out Held): h.conn = Conn(id: 3)): println("stale")
    if not nodes.update(b, fn(h out Held): h = Held(name: f"n{4}", marks: List([6]), conn: Conn(id: 4))): println("stale")
    match nodes.remove(a)
        Some(h): println(f"{h.name} {h.marks.length()} {h.conn.id}")
        None: println("none")
    var pairs = Arena<(String, [int])>()
    let c = pairs.insert((f"t{1}", List([1, 2])))
    if not pairs.update(c, fn(p out (String, [int])): p = (p.0 + "+", List([9]))): println("stale")
    match pairs.get(c)
        Some(p): println(f"{p.0} {p.1[0]}")
        None: println("none")
    println("end")
"#;
    let expected = "closed 2\nclosed 3\nn1! 2 1\nclosed 1\nt1+ 9\nend\nclosed 4";
    assert_hook_check_output(source, expected);
    assert_heap_guard_output(source, expected);
}
