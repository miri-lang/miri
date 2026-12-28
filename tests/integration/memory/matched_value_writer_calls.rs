// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method that writes below its receiver only through a call, on a field
//! of `self`, on a payload slot reached from it, or on `self` to another
//! such method, writes the value its receiver is. Calling it on a value a
//! `match` reads ends the bindings its arm read out of the field it writes,
//! as a method writing the receiver's own block does, so a later use of
//! `Some(var c)` is refused (MER_OWN_011): the call replaced or changed the
//! payload `c` names. A call writing a different field leaves the bindings
//! standing.

use super::super::utils::*;

const CODE: &str = "MER_OWN_011";

/// A tree whose methods write its root below the receiver, each only
/// through a method call, and one that writes another field.
const TREE: &str = r#"
use system.io
use system.collections.list

struct Node
    value int
    kids List<int>

fn fresh(v int) Node
    return Node(value: v, kids: List<int>())

class Tree
    var root Node?
    var log List<int>

    fn regrow() Node?
        return self.root.take()

    fn grow()
        match self.root
            Some(var r)
                r.kids.push(7)
            None
                println("none")

    fn regrow_again() Node?
        return self.regrow()

    fn regrow_twice() Node?
        return self.regrow_again()

    fn note()
        self.log.push(1)

class Forest
    var tree Tree
    var tally List<int>

    fn regrow_tree() Node?
        return self.tree.regrow()

    fn count()
        self.tally.push(1)

fn show(n Node?) String
    match n
        Some(x): return f"{x.value} {x.kids.length()}"
        None: return "none"
"#;

/// The tree program with `main` matching `t.root` and making `call` in
/// the arm before writing through the payload slot.
fn matching_tree_root(call: &str) -> String {
    format!(
        "{TREE}
fn main()
    var t = Tree(root: fresh(1), log: List<int>())
    match t.root
        Some(var c)
            {call}
            c.value = 5 // USE
        None
            println(\"none\")
    println(show(t.root))
"
    )
}

/// Asserts `program` is refused at the write through `c` after `call`,
/// with a message naming the call.
fn assert_refused_after(program: &str, call: &str) {
    let diagnostic = assert_refused_at(program, CODE, "USE");
    assert!(
        diagnostic.message.contains("`c`") && diagnostic.message.contains(call),
        "the refusal names the slot and the call '{call}': {diagnostic:#?}"
    );
}

#[test]
fn a_slot_used_after_a_method_takes_the_field_it_names_is_refused() {
    let program = matching_tree_root("let old = t.regrow()\n            println(show(old))");
    assert_refused_after(&program, "t.regrow()");
}

#[test]
fn a_slot_used_after_a_method_writes_through_its_own_slot_of_the_field_is_refused() {
    assert_refused_after(&matching_tree_root("t.grow()"), "t.grow()");
}

#[test]
fn a_slot_used_after_a_chain_of_methods_takes_the_field_is_refused() {
    let program = matching_tree_root("let old = t.regrow_twice()\n            println(show(old))");
    assert_refused_after(&program, "t.regrow_twice()");
}

#[test]
fn a_slot_used_after_a_method_of_the_holder_takes_the_field_is_refused() {
    let program = format!(
        "{TREE}
fn main()
    var f = Forest(tree: Tree(root: fresh(1), log: List<int>()), tally: List<int>())
    match f.tree.root
        Some(var c)
            let old = f.regrow_tree()
            println(show(old))
            c.value = 5 // USE
        None
            println(\"none\")
"
    );
    assert_refused_after(&program, "f.regrow_tree()");
}

#[test]
fn a_slot_used_after_a_method_writes_another_field_writes_the_payload() {
    assert_heap_guard_output(
        &format!(
            "{TREE}
fn main()
    var f = Forest(tree: Tree(root: fresh(1), log: List<int>()), tally: List<int>())
    match f.tree.root
        Some(var c)
            f.tree.note()
            f.count()
            c.value = 5
        None
            println(\"none\")
    println(show(f.tree.root))
    println(f\"{{f.tree.log.length()}} {{f.tally.length()}}\")
"
        ),
        "5 0\n1 1",
    );
}

#[test]
fn a_resource_read_out_of_a_field_a_method_replaces_through_a_call_is_refused_after_it() {
    let program = r#"
use system.io

class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Pack
    Two(Token, Token)
    Empty
    fn clear(self)
        self = Pack.Empty

class Holder
    public var pack Pack
    fn empty_pack()
        self.pack.clear()

fn main()
    var h = Holder(pack: Pack.Two(Token(id: 1), Token(id: 2)))
    match h.pack
        Pack.Two(a, _)
            h.empty_pack()
            println(f"{a.id}") // USE
        Pack.Empty: println("none")
"#;
    let diagnostic = assert_refused_at(program, CODE, "USE");
    assert!(
        diagnostic.message.contains("`a`") && diagnostic.message.contains("h.empty_pack()"),
        "the refusal names the binding and the call: {diagnostic:#?}"
    );
}

#[test]
fn a_slot_used_after_an_override_takes_the_field_is_refused_where_the_base_writes_another() {
    let program = r#"
use system.io
use system.collections.list

struct Node
    value int
    kids List<int>

class Tree
    var root Node?
    var log List<int>

    fn note()
        self.log.push(1)

class Regrown extends Tree
    fn note()
        let _old = self.root.take()

fn main()
    var t Tree = Regrown(root: Node(value: 1, kids: List<int>()), log: List<int>())
    match t.root
        Some(var c)
            t.note()
            c.value = 5 // USE
        None
            println("none")
"#;
    assert_refused_after(program, "t.note()");
}

/// A tree with a second optional field and methods writing one field each:
/// through a payload slot of `self.root`, by a method call on it or in
/// place, or by assigning a field of `self` directly.
const TWO_ROOTS: &str = r#"
use system.io
use system.collections.list

struct Node
    value int
    kids List<int>

fn fresh(v int) Node
    return Node(value: v, kids: List<int>())

class Tree
    var root Node?
    var spare Node?
    var count int

    fn grow()
        match self.root
            Some(var r)
                r.kids.push(7)
            None
                println("none")

    fn renumber()
        match self.root
            Some(var r)
                r.value = 9
            None
                println("none")

    fn bump_other()
        self.count += 1

    fn regrow()
        self.root = fresh(9)

    fn bump_twice()
        self.bump_other()
        self.bump_other()

fn show(n Node?) String
    match n
        Some(x): return f"{x.value} {x.kids.length()}"
        None: return "none"
"#;

/// The two-root tree program with `main` matching `field` of the tree and
/// making `call` in the arm before writing through the payload slot.
fn matching_tree_field(field: &str, call: &str) -> String {
    format!(
        "{TWO_ROOTS}
fn main()
    var t = Tree(root: fresh(1), spare: fresh(2), count: 0)
    match t.{field}
        Some(var c)
            {call}
            c.value = 5 // USE
        None
            println(\"none\")
    println(show(t.root))
    println(show(t.spare))
    println(f\"{{t.count}}\")
"
    )
}

#[test]
fn a_slot_over_another_field_survives_a_method_writing_through_a_slot_of_self() {
    assert_heap_guard_output(&matching_tree_field("spare", "t.grow()"), "1 1\n5 0\n0");
}

#[test]
fn a_slot_over_another_field_survives_a_method_writing_in_place_through_a_slot_of_self() {
    assert_heap_guard_output(&matching_tree_field("spare", "t.renumber()"), "9 0\n5 0\n0");
}

#[test]
fn a_slot_survives_a_method_assigning_another_field_of_self() {
    assert_heap_guard_output(
        &matching_tree_field("root", "t.bump_other()"),
        "5 0\n2 0\n1",
    );
}

#[test]
fn a_slot_survives_a_method_calling_one_that_assigns_another_field_of_self() {
    assert_heap_guard_output(
        &matching_tree_field("root", "t.bump_twice()"),
        "5 0\n2 0\n2",
    );
}

#[test]
fn a_slot_used_after_a_method_writes_in_place_through_its_own_slot_of_the_field_is_refused() {
    assert_refused_after(&matching_tree_field("root", "t.renumber()"), "t.renumber()");
}

#[test]
fn a_slot_used_after_a_method_assigns_the_field_it_names_is_refused() {
    assert_refused_after(&matching_tree_field("root", "t.regrow()"), "t.regrow()");
}

#[test]
fn a_call_no_body_answers_for_is_said_to_write_the_whole_receiver() {
    let program = r#"
use system.io
use system.collections.list

struct Node
    value int
    kids List<int>

abstract class Base
    var root Node?
    abstract fn poke()

class Concrete extends Base
    fn poke()
        println("poke")

fn main()
    var t Base = Concrete(root: Node(value: 1, kids: List<int>()))
    match t.root
        Some(var c)
            t.poke()
            c.value = 5 // USE
        None
            println("none")
"#;
    let diagnostic = assert_refused_at(program, CODE, "USE");
    assert!(
        diagnostic.message.contains("`t.poke()` writes `t` ")
            && !diagnostic.message.contains("`t.poke()` writes `t.root`"),
        "the refusal says the call writes the whole receiver, not the matched field: {diagnostic:#?}"
    );
}

#[test]
fn a_slot_used_after_a_method_writes_through_a_loop_over_its_own_slot_of_the_field_is_refused() {
    let program = r#"
use system.io
use system.collections.list

struct Leaf
    value int

struct Node
    value int
    kids List<Leaf>

class Tree
    var root Node?

    fn renumber_kids()
        match self.root
            Some(var r)
                for k in r.kids
                    k.value = 9
            None
                println("none")

fn main()
    var t = Tree(root: Node(value: 1, kids: List<Leaf>()))
    match t.root
        Some(var c)
            t.renumber_kids()
            c.value = 5 // USE
        None
            println("none")
"#;
    assert_refused_after(program, "t.renumber_kids()");
}
