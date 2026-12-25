// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `x op= y` means `x = x op y`, and so it releases what the written form
//! releases, in the same order: the operator's temporary operand once the
//! operator has read it, then the value the store replaces. Each test runs
//! both spellings for one target, a variable, a field, an element of an
//! array or a list, a loop binding that writes through, and a part of a
//! destructured loop binding, and holds each to the same output under the
//! heap guard and the hook check.

use super::super::utils::*;

const NUM: &str = r#"
use system.ops
use system.collections.list

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Num) Num
        return Num(self.id + other.id)

class Holder
    public var n Num
    fn init(n Num)
        self.n = n
"#;

const CONN: &str = r#"
use system.ops
use system.collections.list

class Conn implements Addable
    public var id int
    var peer Conn?
    fn init(id int, peer Conn?)
        self.id = id
        self.peer = peer
    fn drop(self)
        println(f"closed {self.id}")
    public fn concat(other Conn) Conn
        return Conn(self.id + 10, Some(other))

class Holder
    public var c Conn
    fn init(c Conn)
        self.c = c
"#;

/// Runs `main`'s body written both ways, `compound` and `written`, after
/// `prelude`, and holds each to `expected` under the heap guard and under the
/// hook check.
fn assert_spellings_release_alike(
    prelude: &str,
    (compound, written): (&str, &str),
    expected: &str,
) {
    for body in [compound, written] {
        let program = format!("{prelude}\nfn main()\n{body}\n    println(\"after\")\n");
        assert_heap_guard_output(&program, expected);
        assert_hook_check_output(&program, expected);
    }
}

#[test]
fn a_compound_variable_write_releases_its_temporary_operand_before_the_replaced_value() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var x = Num(5)\n    x += Num(2)",
            "    var x = Num(5)\n    x = x + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

#[test]
fn a_compound_field_write_releases_its_temporary_operand_before_the_replaced_value() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var h = Holder(Num(5))\n    h.n += Num(2)",
            "    var h = Holder(Num(5))\n    h.n = h.n + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

#[test]
fn a_compound_array_element_write_releases_its_temporary_operand_before_the_replaced_value() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var xs = [Num(5)]\n    xs[0] += Num(2)",
            "    var xs = [Num(5)]\n    xs[0] = xs[0] + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

#[test]
fn a_compound_list_element_write_releases_its_temporary_operand_before_the_replaced_value() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var xs = List([Num(5)])\n    xs[0] += Num(2)",
            "    var xs = List([Num(5)])\n    xs[0] = xs[0] + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

#[test]
fn a_compound_write_through_a_loop_binding_releases_its_temporary_operand_first() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var xs = List([Num(5)])\n    for x in xs\n        x += Num(2)",
            "    var xs = List([Num(5)])\n    for x in xs\n        x = x + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

#[test]
fn a_compound_write_to_a_destructured_loop_part_releases_its_temporary_operand_first() {
    assert_spellings_release_alike(
        NUM,
        (
            "    var xs = List([(Num(5), 1)])\n    for (a, b) in xs\n        a += Num(2)",
            "    var xs = List([(Num(5), 1)])\n    for (a, b) in xs\n        a = a + Num(2)",
        ),
        "closed 2\nclosed 5\nafter\nclosed 7",
    );
}

/// An operand read through a field of an object the statement builds
/// (`mk(2).n`) is lent to the operator, and the object is a temporary of the
/// statement: the store replaces the target first, and the object is
/// released when the statement ends, before the next one runs.
#[test]
fn a_compound_write_releases_an_object_its_operand_is_read_through_when_the_statement_ends() {
    assert_spellings_release_alike(
        &format!("{NUM}\nfn mk(id int) Holder\n    return Holder(Num(id))\n"),
        (
            "    var x = Num(5)\n    x += mk(2).n",
            "    var x = Num(5)\n    x = x + mk(2).n",
        ),
        "closed 5\nclosed 2\nafter\nclosed 7",
    );
}

/// A `concat` keeping its argument is handed the temporary: the sum holds
/// it, and each value is released once, with the target.
#[test]
fn a_compound_variable_write_hands_its_temporary_to_a_keeping_operator_once() {
    assert_spellings_release_alike(
        CONN,
        (
            "    var x = Conn(1, None)\n    x += Conn(2, None)",
            "    var x = Conn(1, None)\n    x = x + Conn(2, None)",
        ),
        "closed 1\nafter\nclosed 11\nclosed 2",
    );
}

#[test]
fn a_compound_field_write_hands_its_temporary_to_a_keeping_operator_once() {
    assert_spellings_release_alike(
        CONN,
        (
            "    var h = Holder(Conn(1, None))\n    h.c += Conn(2, None)",
            "    var h = Holder(Conn(1, None))\n    h.c = h.c + Conn(2, None)",
        ),
        "closed 1\nafter\nclosed 11\nclosed 2",
    );
}

#[test]
fn a_compound_element_write_hands_its_temporary_to_a_keeping_operator_once() {
    assert_spellings_release_alike(
        CONN,
        (
            "    var xs = List([Conn(1, None)])\n    xs[0] += Conn(2, None)",
            "    var xs = List([Conn(1, None)])\n    xs[0] = xs[0] + Conn(2, None)",
        ),
        "closed 1\nafter\nclosed 11\nclosed 2",
    );
}
