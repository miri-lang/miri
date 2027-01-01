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
