// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A list, set or map holding a resource is a resource, in either spelling.
//!
//! Releasing such a collection runs the hook of every resource it holds, so
//! it is one too, decided by its type alone: assigning it to a second binding
//! moves it, a later use of the first binding is refused with MER_OWN_003,
//! and each hook runs exactly once. A method handing back an element or a
//! field of its receiver borrows it out of the receiver and leaves the
//! receiver usable, so a list of a resource serves more than one removal. A
//! collection of plain values is no resource and is still shared.

use super::super::utils::*;

const PRELUDE: &str = r#"use system.collections.list
use system.collections.map
use system.collections.set

class Res implements Hashable
    public var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")
    public fn equals(other Res) bool: self.n == other.n
    public fn hash() int: self.n
"#;

/// `main` declaring `a` as `declaration`, assigning it to `b`, then reading
/// `a` when `read_a`, then reading the length of `b`.
fn moved(declaration: &str, read_a: bool) -> String {
    let after = if read_a {
        "    println(f\"{a.length()}\")\n"
    } else {
        ""
    };
    format!(
        "{PRELUDE}\nfn main()\n    let a {declaration}\n    let b = a\n{after}    println(f\"{{b.length()}} end\")\n"
    )
}

/// Asserts `source` is refused with MER_OWN_003 at the read of `a` after it
/// moved to `b`, with the exact message.
fn assert_use_after_move_refused(source: &str) {
    let diagnostic = assert_refused_at(source, "MER_OWN_003", "println(f\"{a.");
    assert_eq!(
        diagnostic.message,
        "'a' was consumed by 'assignment to 'b'' and cannot be used again\n  fix: use 'a' \
         before the call that keeps it, or pass it to a function that only reads it"
    );
}

#[test]
fn reading_a_list_of_a_resource_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("[Res] = List([Res(1)])", true));
}

#[test]
fn reading_a_list_of_a_resource_spelled_in_full_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("List<Res> = List([Res(1)])", true));
}

#[test]
fn reading_a_set_of_a_resource_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("{Res} = Set<Res>()", true));
}

#[test]
fn reading_a_set_of_a_resource_spelled_in_full_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("Set<Res> = Set<Res>()", true));
}

#[test]
fn reading_a_map_of_a_resource_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("{int: Res} = Map<int, Res>()", true));
}

#[test]
fn reading_a_map_of_a_resource_spelled_in_full_after_it_moved_is_refused() {
    assert_use_after_move_refused(&moved("Map<int, Res> = Map<int, Res>()", true));
}

#[test]
fn a_list_of_a_resource_moved_runs_each_hook_once() {
    assert_heap_guard_output(
        &moved("= List([Res(1), Res(2)])", false),
        "2 end\ndrop 1\ndrop 2",
    );
}

#[test]
fn a_list_of_plain_values_is_still_shared() {
    assert_heap_guard_output(
        "use system.collections.list\n\nfn main()\n    let a = List([1, 2])\n    let b = a\n    println(f\"{a.length()} {b.length()}\")\n",
        "2 2",
    );
}

/// `PRELUDE`, then `main` running `body`.
fn program(body: &str) -> String {
    format!("{PRELUDE}\nfn main()\n{body}")
}

#[test]
fn removing_elements_of_a_list_of_a_resource_one_by_one_leaves_the_list_usable() {
    let source = program(
        "    var l = List([Res(1), Res(2)])\n    let x = l.remove_at(0)\n    let y = l.remove_at(0)\n    \
         println(f\"{l.length()} end\")\n",
    );
    assert_heap_guard_output(&source, "0 end\ndrop 2\ndrop 1");
}

#[test]
fn resizing_a_list_of_a_cloneable_resource_twice_leaves_the_list_usable() {
    let source = format!(
        "{PRELUDE}\nclass Copied implements Cloneable\n    public var n int\n    fn init(n int)\n        \
         self.n = n\n    fn clone() Copied: Copied(self.n + 10)\n    fn drop(self)\n        \
         println(f\"drop {{self.n}}\")\n\nfn main()\n    var l = List<Copied>()\n    \
         l.resize(2, Copied(1))\n    l.resize(1, Copied(2))\n    println(f\"{{l.length()}} end\")\n"
    );
    // Each resize fills with clones of the value it is handed and releases
    // that value; the shrink releases the element it cuts off.
    assert_heap_guard_output(&source, "drop 1\ndrop 11\ndrop 2\n1 end\ndrop 11");
}

// TODO: reading through `peek` still funds a copy of the resource, a second
// holder while the temporary lives, so this checks only that the receiver
// stays usable; it becomes a run test once such a body lends its result.
#[test]
fn a_method_handing_back_a_field_of_its_receiver_leaves_the_receiver_usable() {
    let source = format!(
        "{PRELUDE}\nclass Bag\n    var r Res\n    fn init(r Res)\n        self.r = r\n    \
         fn peek() Res: self.r\n\nfn main()\n    let bag = Bag(Res(4))\n    let first = bag.peek().n\n    \
         let second = bag.peek().n\n    println(f\"{{first}} {{second}}\")\n"
    );
    assert_no_diagnostic(&source, "MER_OWN_003");
}

#[test]
fn building_a_list_from_a_list_of_a_cloneable_resource_leaves_the_source_usable() {
    let source = format!(
        "{PRELUDE}\nclass Copied implements Cloneable\n    public var n int\n    fn init(n int)\n        \
         self.n = n\n    fn clone() Copied: Copied(self.n + 10)\n    fn drop(self)\n        \
         println(f\"drop {{self.n}}\")\n\nfn main()\n    var l = List<Copied>()\n    l.push(Copied(1))\n    \
         let d = List(l)\n    println(f\"{{d[0].n}} {{l[0].n}}\")\n"
    );
    assert_heap_guard_output(&source, "11 1\ndrop 11\ndrop 1");
}

#[test]
fn an_unconsumed_list_of_a_resource_is_warned_without_offering_a_drop_it_lacks() {
    let source = program("    let a = List([Res(1)])\n    println(f\"{a.length()}\")\n");
    let diagnostic = assert_refused_at(&source, "MER_OWN_001", "let a = List");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("pass the resource to a consuming function")
    );
}
