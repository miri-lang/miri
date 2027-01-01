// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A class whose `init` declares an `out` parameter writes the argument its
//! constructor is handed, as any other call does.

use super::utils::*;

#[test]
fn a_constructor_writes_a_number_it_takes_out() {
    assert_runs_with_output(
        r#"
class Ticket
    var id int
    fn init(next out int)
        self.id = next
        next += 1

fn main()
    var next = 7
    let a = Ticket(out next)
    let b = Ticket(out next)
    println(f"{a.id} {b.id} {next}")
"#,
        "7 8 9",
    );
}

#[test]
fn a_constructor_writes_a_counted_value_it_takes_out() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Reader
    var first String
    fn init(words out List<String>)
        self.first = words[0]
        words = List(["rest" + "!"])

fn main()
    var words = List(["a" + "b", "c"])
    let before = words
    let r = Reader(out words)
    println(f"{r.first} {words[0]} {words.length()} {before.length()}")
"#,
        "ab rest! 1 2",
    );
}

#[test]
fn a_constructor_writes_a_field_and_an_element_it_takes_out() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Cell
    var n int

class Taker
    var took int
    fn init(a out int, b out int)
        self.took = a + b
        a = 0
        b = 0

fn main()
    var c = Cell(n: 5)
    var xs = List([1, 2, 3])
    let t = Taker(out c.n, out xs[2])
    println(f"{t.took} {c.n} {xs[1]} {xs[2]}")
"#,
        "8 0 2 0",
    );
}

/// The value the constructor replaces is released once, where it is replaced,
/// and the new one where the caller's binding ends.
#[test]
fn a_constructor_replacing_a_resource_it_takes_out_releases_each_once() {
    assert_heap_guard_output(
        r#"
class Conn
    var id int
    fn drop(self)
        println(f"closed {self.id}")

class Session
    var n int
    fn init(c out Conn)
        self.n = c.id
        c = Conn(id: 2)

fn main()
    var c = Conn(id: 1)
    let s = Session(out c)
    println(f"session {s.n} over {c.id}")
"#,
        "closed 1\nsession 1 over 2\nclosed 2",
    );
}

#[test]
fn an_inherited_and_a_chained_init_write_the_argument() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Base
    var n int
    fn init(k out List<int>)
        self.n = k.length()
        k.push(9)

class Plain extends Base

class Chained extends Base
    fn init(k out List<int>)
        super.init(out k)

fn main()
    var k = List([1])
    let p = Plain(out k)
    let c = Chained(out k)
    println(f"{p.n} {c.n} {k.length()}")
"#,
        "1 2 3",
    );
}

#[test]
fn a_generic_class_writes_the_argument_its_init_takes_out() {
    assert_heap_guard_output(
        r#"
class Box<T>
    var v T
    fn init(old out T, fresh T)
        self.v = old
        old = fresh

fn main()
    var s = "a" + "b"
    var n = 1
    let b = Box<String>(out s, "c" + "d")
    let i = Box<int>(out n, 2)
    println(f"{b.v} {s} {i.v} {n}")
"#,
        "ab cd 1 2",
    );
}

/// The argument handed `out` is a write, so a constructor is refused the same
/// places as a function.
#[test]
fn a_constructor_is_refused_an_argument_no_call_can_write() {
    let program = |declared: &str, argument: &str| {
        format!(
            "class Ticket\n    var id int\n    fn init(next out int, by int)\n        self.id = next\n        next += by\n\nfn main()\n    {declared}\n    let t = Ticket({argument})\n    println(f\"{{t.id}}\")\n"
        )
    };
    for (declared, argument, code) in [
        ("let k = 1", "out k, 1", "MER_TYP_042"),
        ("var k = 1", "out 3, k", "MER_TYP_054"),
        ("var k = 1", "out k, k", "MER_TYP_066"),
        ("var k = 1", "k, 1", "MER_TYP_108"),
        ("var k = 1", "out k, out k", "MER_TYP_109"),
    ] {
        assert_refused_at(&program(declared, argument), code, "Ticket(");
    }
}
