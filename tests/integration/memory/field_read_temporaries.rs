// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An object a statement builds only to read a field of it (`mk(2).n`) is a
//! temporary of that statement, and is released where the statement ends,
//! as every other temporary of a statement is: after a call it is lent to,
//! a condition, a declaration or a return has read it, and before the next
//! statement runs. A binding that borrows the resource the object holds
//! (`let r = mk(2).n`) keeps the object for as long as the binding's scope.
//! Each test runs under the heap guard and under the hook check.

use super::super::utils::*;

const HOLDERS: &str = r#"
use system.collections.map

class Num
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Holder
    public var n Num
    fn init(n Num)
        self.n = n

class Outer
    public var h Holder
    fn init(h Holder)
        self.h = h

class Bag
    public var m Map<String, Num>
    fn init(i int)
        self.m = Map<String, Num>()
        self.m.set("a", Num(i))

fn mk(i int) Holder
    return Holder(Num(i))

fn mk2(i int) Outer
    return Outer(Holder(Num(i)))

fn look(n Num) int
    return n.id
"#;

/// Runs `main`, written after the shared classes, and holds it to `expected`
/// under the heap guard and under the hook check.
fn assert_releases(main: &str, expected: &str) {
    let program = format!("{HOLDERS}\n{main}");
    assert_heap_guard_output(&program, expected);
    assert_hook_check_output(&program, expected);
}

#[test]
fn an_object_whose_field_is_lent_to_a_call_is_released_when_the_statement_ends() {
    assert_releases(
        "fn main()\n    println(f\"{look(mk(2).n)}\")\n    println(\"mid\")\n",
        "2\nclosed 2\nmid",
    );
}

#[test]
fn an_object_whose_field_of_a_field_is_lent_is_released_when_the_statement_ends() {
    assert_releases(
        "fn main()\n    println(f\"{look(mk2(2).h.n)}\")\n    println(\"mid\")\n",
        "2\nclosed 2\nmid",
    );
}

#[test]
fn an_object_a_condition_reads_through_is_released_before_the_next_statement() {
    assert_releases(
        "fn main()\n    if mk(2).n.id > 5\n        println(\"big\")\n    println(\"mid\")\n",
        "closed 2\nmid",
    );
}

#[test]
fn an_object_a_declaration_copies_a_number_out_of_is_released_by_the_declaration() {
    assert_releases(
        "fn main()\n    let y = mk(2).n.id\n    println(f\"{y}\")\n",
        "closed 2\n2",
    );
}

#[test]
fn objects_one_statement_reads_through_are_released_newest_first_when_it_ends() {
    assert_releases(
        "fn main()\n    let y = mk(2).n.id + mk(3).n.id\n    println(f\"{y}\")\n",
        "closed 3\nclosed 2\n5",
    );
}

#[test]
fn an_object_a_returned_value_is_read_out_of_is_released_before_the_caller_reads_it() {
    assert_releases(
        "fn ret() int\n    return mk(2).n.id\n\nfn main()\n    println(f\"{ret()}\")\n",
        "closed 2\n2",
    );
}

#[test]
fn an_object_read_through_on_every_pass_is_released_on_that_pass() {
    assert_releases(
        "fn main()\n    for i in 0..2\n        println(f\"{look(mk(i).n)}\")\n        println(\"pass\")\n",
        "0\nclosed 0\npass\n1\nclosed 1\npass",
    );
}

#[test]
fn an_object_a_declared_binding_borrows_a_resource_from_lives_as_long_as_the_binding() {
    assert_releases(
        "fn main()\n    let r = mk(2).n\n    println(\"mid\")\n    println(f\"{r.id}\")\n",
        "mid\n2\nclosed 2",
    );
}

#[test]
fn an_object_an_assigned_variable_borrows_a_resource_from_lives_as_long_as_the_variable() {
    assert_releases(
        "fn main()\n    var x = Num(5)\n    x = mk(2).n\n    println(\"mid\")\n    println(f\"{x.id}\")\n",
        "closed 5\nmid\n2\nclosed 2",
    );
}

#[test]
fn an_object_a_lent_entry_is_read_out_of_lives_as_long_as_the_binding_reading_it() {
    assert_releases(
        "fn main()\n    let r = Bag(4).m.value_at(0)\n    println(\"mid\")\n    println(f\"{r.id}\")\n",
        "mid\n4\nclosed 4",
    );
}

#[test]
fn an_object_a_statement_left_early_reads_through_is_released_once_on_the_way_out() {
    assert_releases(
        "fn first(c bool) int\n    if mk(2).n.id > 0 and c\n        return 1\n    return 0\n\n\
         fn main()\n    println(f\"{first(true)}\")\n    println(f\"{first(false)}\")\n",
        "closed 2\n1\nclosed 2\n0",
    );
}
