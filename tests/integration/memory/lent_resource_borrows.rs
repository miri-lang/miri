// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource lent to a method keeps its one holder while the method
//! overwrites a resource of its own: what the method reads out of the lent
//! value stays a borrow past the overwrite, and a field of the receiver the
//! method leaves alone is lent with no count. Every program runs under the
//! check that a value with a drop hook never gains a second holder, and each
//! hook prints where it runs.

use super::super::utils::*;
use crate::utils::{miri_check, miri_check_json};

/// `Node`, whose hook prints, and `Probe`, whose methods overwrite `held` by
/// a field, through an element and through another method while they read
/// what they are lent.
const PROBE: &str = r#"
use system.io
use system.collections.list

class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

class Shelf
    public var node Node

enum Slot
    Full(Node)
    Empty

class Probe
    public var held Node
    public var other Node
    public var items [Node]
    var count int

    fn reset(v int)
        self.held = Node(v)

    fn replaced(n Node?)
        if let Some(x) = n
            self.held = Node(x.val + 10)
            println(f"still {x.val}")

    fn element_replaced(n Node?)
        if let Some(x) = n
            self.items[0] = Node(x.val + 10)
            println(f"still {x.val}")

    fn reset_beside(n Node?)
        if let Some(x) = n
            self.reset(x.val + 10)
            println(f"still {x.val}")

    fn replaced_beside_slot(s Slot)
        match s
            Slot.Full(x)
                self.held = Node(x.val + 10)
                println(f"still {x.val}")
            Slot.Empty: println("empty")

    fn swapped(n Node)
        self.held = Node(n.val + 10)
        println(f"still {n.val}")

    fn counted(n Node)
        self.count = self.count + n.val

fn probe() Probe
    return Probe(held: Node(5), other: Node(6), items: List([Node(7)]), count: 0)
"#;

/// Asserts `main`, a body over [`PROBE`], prints `expected`.
fn assert_probe_prints(main: &str, expected: &str) {
    let body: String = main.lines().map(|line| format!("    {line}\n")).collect();
    assert_heap_guard_output(&format!("{PROBE}\nfn main()\n{body}"), expected);
}

#[test]
fn a_payload_read_out_of_a_lent_resource_stays_past_an_overwrite() {
    assert_probe_prints(
        "var p = probe()\nlet a = Node(3)\np.replaced(a)\nprintln(\"end\")",
        "drop 5\nstill 3\nend\ndrop 3\ndrop 13\ndrop 6\ndrop 7",
    );
}

#[test]
fn a_payload_stays_past_an_overwrite_through_an_element() {
    assert_probe_prints(
        "var p = probe()\nlet a = Node(3)\np.element_replaced(a)\nprintln(\"end\")",
        "drop 7\nstill 3\nend\ndrop 3\ndrop 5\ndrop 6\ndrop 13",
    );
}

#[test]
fn a_payload_stays_past_a_call_that_overwrites() {
    assert_probe_prints(
        "var p = probe()\nlet a = Node(3)\np.reset_beside(a)\nprintln(\"end\")",
        "drop 5\nstill 3\nend\ndrop 3\ndrop 13\ndrop 6\ndrop 7",
    );
}

#[test]
fn an_enum_payload_stays_past_an_overwrite() {
    assert_probe_prints(
        "var p = probe()\nlet s = Slot.Full(Node(3))\np.replaced_beside_slot(s)\nprintln(\"end\")",
        "drop 5\nstill 3\nend\ndrop 3\ndrop 13\ndrop 6\ndrop 7",
    );
}

/// A program whose `Desk` overwrites its own `held`, `name` and, through
/// `reset`, `held` again while `read`, its method's first line, names a
/// resource inside the argument `lent`.
fn reading_out_of(parameter: &str, read: &str, lent: &str) -> String {
    format!(
        r#"
use system.io

class Node
    public var val int
    fn drop()
        println(f"drop {{self.val}}")

class Shelf
    public var node Node

class Desk
    var held Node
    var name String

    fn reset(v int)
        self.held = Node(v)

    fn read(s {parameter})
        let x = {read}
        self.held = Node(x.val + 10)
        self.name = f"held {{x.val}}"
        self.reset(x.val + 20)
        println(f"still {{x.val}}, {{self.name}}")

fn main()
    var d = Desk(held: Node(5), name: "new")
    let s = {lent}
    d.read(s)
    println("end")
"#
    )
}

/// A resource read out of a field, a tuple or a deeper instance of a lent one
/// is a borrow past a store, a string's store and a call that overwrites: no
/// slot of a `Desk` is one the read goes through.
#[test]
fn a_part_of_a_lent_resource_stays_a_borrow_past_an_overwrite() {
    for (parameter, read, lent) in [
        ("Shelf", "s.node", "Shelf(node: Node(3))"),
        ("(Node, int)", "s.0", "(Node(3), 1)"),
        ("(Shelf, int)", "s.0.node", "(Shelf(node: Node(3)), 1)"),
    ] {
        assert_heap_guard_output(
            &reading_out_of(parameter, read, lent),
            "drop 5\ndrop 13\nstill 3, held 3\nend\ndrop 3\ndrop 23",
        );
    }
}

/// The field beside the one the method overwrites keeps its one holder: its
/// hook runs once, where the receiver ends.
#[test]
fn a_field_the_method_leaves_alone_is_lent_with_no_count() {
    for call in [
        "p.replaced(p.other)",
        "p.swapped(p.other)",
        "p.reset_beside(p.other)",
    ] {
        assert_probe_prints(
            &format!("var p = probe()\n{call}\nprintln(\"end\")"),
            "drop 5\nstill 6\nend\ndrop 16\ndrop 6\ndrop 7",
        );
    }
}

#[test]
fn a_field_lent_to_a_method_storing_only_words_is_lent_with_no_count() {
    assert_probe_prints(
        "var p = probe()\np.counted(p.held)\np.counted(p.items[0])\nprintln(\"end\")",
        "end\ndrop 5\ndrop 6\ndrop 7",
    );
}

/// An element of a list the method never writes lies beside what it
/// overwrites whichever element it is.
#[test]
fn an_element_of_a_field_the_method_leaves_alone_is_lent_with_no_count() {
    assert_probe_prints(
        "var p = probe()\np.swapped(p.items[0])\nprintln(\"end\")",
        "drop 5\nstill 7\nend\ndrop 17\ndrop 6\ndrop 7",
    );
}

#[test]
fn a_field_of_another_resource_is_lent_with_no_count() {
    assert_probe_prints(
        "var p = probe()\nvar q = Shelf(node: Node(3))\np.swapped(q.node)\nprintln(\"end\")",
        "drop 5\nstill 3\nend\ndrop 3\ndrop 13\ndrop 6\ndrop 7",
    );
}

/// `Probe` with methods and a class whose constructor take an `out` argument
/// beside the resource they are lent.
const TALLY: &str = r#"
use system.io

class Node
    public var val int
    fn drop()
        println(f"drop {self.val}")

fn fill(n out Node, v int)
    n = Node(v)

class Probe
    public var held Node
    public var other Node
    public var count int

    fn tallied(n Node, total out int)
        self.held = Node(n.val + 10)
        total = total + n.val
        println(f"still {n.val}")

    fn filled(n Node)
        fill(out self.held, n.val + 20)
        println(f"still {n.val}")

class Built
    var node Node
    fn init(seed Node, total out int)
        total = total + seed.val
        self.node = Node(seed.val + 1)
        println(f"built from {seed.val}")

class Eater
    var seen int
    fn init(seed Node, dest out Node)
        self.seen = seed.val
        dest = Node(99)
        println(f"still {seed.val}")

fn main()
    var p = Probe(held: Node(5), other: Node(6), count: 0)
"#;

/// An `out` argument beside the lent resource, in a method call, inside the
/// method and in a constructor, gives the resource no second holder.
#[test]
fn a_resource_lent_beside_an_out_argument_keeps_its_one_holder() {
    for (steps, expected) in [
        (
            "    var total = 1\n    p.tallied(p.other, out total)\n    println(f\"{total}\")\n",
            "drop 5\nstill 6\n7\ndrop 16\ndrop 6",
        ),
        (
            "    p.filled(p.other)\n    println(\"end\")\n",
            "drop 5\nstill 6\nend\ndrop 26\ndrop 6",
        ),
        (
            "    let b = Built(p.other, out p.count)\n    println(f\"{p.count} {b.node.val}\")\n",
            "built from 6\n6 7\ndrop 7\ndrop 5\ndrop 6",
        ),
        (
            "    let e = Eater(p.held, out p.other)\n    println(f\"{e.seen}\")\n",
            "drop 6\nstill 5\n5\ndrop 5\ndrop 99",
        ),
    ] {
        assert_heap_guard_output(&format!("{TALLY}{steps}"), expected);
    }
}

/// The borrow rests on these calls being refused: each lends a resource the
/// method releases before it reads it.
#[test]
fn a_resource_the_method_overwrites_is_still_refused() {
    let outer = "class Outer\n    public var probe Probe\n    fn replaced_below(n Node?)\n        self.probe.replaced(n)\n";
    for (setup, call) in [
        ("var p = probe()", "p.replaced(p.held)"),
        ("var p = probe()", "p.replaced(Some(p.held))"),
        ("var p = probe()", "p.reset_beside(p.held)"),
        (
            "var o = Outer(probe: probe())",
            "o.replaced_below(o.probe.held)",
        ),
    ] {
        let source = format!("{PROBE}\n{outer}\nfn main()\n    {setup}\n    {call}\n");
        let codes: Vec<String> = (miri_check_json(&source).diagnostics.into_iter())
            .filter(|diagnostic| diagnostic.severity == "error")
            .filter_map(|diagnostic| diagnostic.code)
            .collect();
        assert_eq!(codes, ["MER_TYP_066"], "{call}");
    }
}

/// Two elements picked by an index may be one, and nothing refuses the call
/// when they are, so the lent resource keeps a count of its own and outlives
/// the overwrite.
#[test]
fn an_element_that_may_be_the_receiver_is_read_past_its_overwrite() {
    let source = format!(
        "{PROBE}\nfn main()\n    var ps = [probe(), probe()]\n    let i = 1\n    ps[1].swapped(ps[i].held)\n"
    );
    let checked = miri_check(&source);
    assert!(checked.success, "{}", checked.output());
}
