// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A resource variable that borrows a value read out of a place on some
//! paths and holds one of its own on others: `var y = l[0]`, then, in a
//! nested block, `y = Handle(9)`. After the block the name reaches either
//! value, yet each value keeps one holder: the element its list, the handle
//! the variable, released where a store replaces it or where the variable's
//! scope ends. `y.drop()` is accepted where `y` holds a value of its own on
//! every path, and refused where it may still borrow.

use super::super::utils::*;

const HANDLE: &str = r#"
use system.io
use system.collections.list

class Handle
    public var id int
    public fn drop(self)
        println(f"dropped {self.id}")

fn make(i int) Handle
    return Handle(id: i)
"#;

fn with_handle(program: &str) -> String {
    format!("{HANDLE}{program}")
}

#[test]
fn a_borrowing_variable_reassigned_in_a_nested_block_keeps_one_holder_per_value() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1)])
    var y = l[0]
    if l.length() > 0
        y = Handle(id: 9)
    println(f"y {y.id}")
    println("end")
"#,
        ),
        "y 9\nend\ndropped 9\ndropped 1",
    );
}

#[test]
fn a_borrowing_variable_not_reassigned_on_the_path_taken_releases_nothing_of_its_own() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1)])
    var y = l[0]
    if l.length() > 5
        y = Handle(id: 9)
    println(f"y {y.id}")
    println("end")
"#,
        ),
        "y 1\nend\ndropped 1",
    );
}

#[test]
fn a_value_of_its_own_replaced_by_a_later_store_is_released_at_the_store() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1)])
    var y = l[0]
    if l.length() > 0
        y = Handle(id: 9)
    if l.length() > 0
        y = Handle(id: 10)
    println(f"y {y.id}")
    println("end")
"#,
        ),
        "dropped 9\ny 10\nend\ndropped 10\ndropped 1",
    );
}

#[test]
fn a_value_of_its_own_replaced_by_a_borrow_is_released_at_the_store() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    var l = List([Handle(id: 1), Handle(id: 2)])
    var y = make(7)
    if l.length() > 0
        y = l[1]
    println(f"y {y.id}")
    println("end")
"#,
        ),
        "dropped 7\ny 2\nend\ndropped 1\ndropped 2",
    );
}

#[test]
fn dropping_a_variable_given_a_value_of_its_own_on_every_branch_runs_the_hook_at_the_call() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    let c = true
    var l = List([Handle(id: 1)])
    var y = l[0]
    if c
        y = make(7)
    else
        y = make(8)
    y.drop()
    println("end")
"#,
        ),
        "dropped 7\nend\ndropped 1",
    );
}

#[test]
fn dropping_a_variable_given_a_value_of_its_own_in_every_match_arm_runs_the_hook_at_the_call() {
    assert_runs_with_output(
        &with_handle(
            r#"
fn main()
    let k = 2
    var l = List([Handle(id: 1)])
    var y = l[0]
    match k
        1: y = make(7)
        _: y = make(8)
    y.drop()
    println("end")
"#,
        ),
        "dropped 8\nend\ndropped 1",
    );
}

#[test]
fn dropping_a_variable_that_may_still_borrow_is_refused() {
    assert_refused_at(
        &with_handle(
            r#"
fn main()
    let c = true
    var l = List([Handle(id: 1)])
    var y = l[0]
    if c
        y = make(7)
    y.drop()
    println("end")
"#,
        ),
        "MER_OWN_005",
        "y.drop()",
    );
}

/// A cursor walking a chain rebinds itself to a read out of its own value,
/// around the loop: each node keeps the one holder the chain gives it.
#[test]
fn a_cursor_rebound_to_its_own_next_node_in_a_loop_keeps_one_holder_per_node() {
    assert_runs_with_output(
        r#"
use system.io

class Node
    public var id int
    public var next Node?
    public fn drop(self)
        println(f"dropped {self.id}")

class Holder
    public var first Node?

fn main()
    let h = Holder(first: Some(Node(id: 1, next: Some(Node(id: 2, next: Some(Node(id: 3, next: None)))))))
    var cur = h.first
    var n = 0
    var going = true
    while going
        match cur
            Some(c)
                n = n + c.id
                cur = c.next
            None: going = false
    println(f"sum {n}")
"#,
        "sum 6\ndropped 1\ndropped 2\ndropped 3",
    );
}

/// `Num`, a resource whose `+` makes a value of its own, so `y = y + n`
/// stores into the slot a variable held by path keeps its own values in and
/// then names that slot's value.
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
"#;

fn with_num(program: &str) -> String {
    format!("{NUM}{program}")
}

/// Two stores into the variable in one nested block: the second replaces
/// the sum the first stored, so that sum is released at the second store,
/// and the element the variable first named keeps its list as its one
/// holder.
#[test]
fn two_stores_in_a_nested_block_keep_one_holder_per_value() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    if l.length() > 0
        y = y + Num(3)
        y = y + Num(4)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 4\nclosed 4\n8\nclosed 8\nclosed 1",
    );
}

/// A store in a nested block, then two in the enclosing one: each store
/// releases the value of its own the one before it gave the variable.
#[test]
fn two_stores_after_a_nested_one_keep_one_holder_per_value() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    let c = l.length() > 0
    var y = l[0]
    if c
        y = Num(9)
    y = y + Num(3)
    y = y + Num(4)
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 9\nclosed 4\nclosed 12\n16\nclosed 16\nclosed 1",
    );
}

/// Two stores, then a nested one naming an element again: the sum the
/// variable held is released at that store, and the element keeps its list
/// as its one holder.
#[test]
fn two_stores_before_a_nested_element_read_keep_one_holder_per_value() {
    assert_heap_guard_output(
        &with_num(
            r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    let c = l.length() > 0
    var y = l[0]
    y = y + Num(3)
    y = y + Num(5)
    if c
        y = l[0]
    println(f"{y.id}")
"#,
        ),
        "closed 3\nclosed 5\nclosed 4\nclosed 9\n1\nclosed 1",
    );
}
