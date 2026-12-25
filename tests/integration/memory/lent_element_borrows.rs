// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// An element read into a binding borrows it from its collection: the binding
// holds no reference of its own. Lending that binding to a function, a
// method or an operator hands the callee the element, never the block of the
// collection holding it, so a later write of the collection still lands in
// a block only it holds. A callee handed the whole collection may keep it,
// and the write then copies first. Each runs under the heap guard and the
// single-holder check, printing what the program computed.

use super::super::utils::assert_heap_guard_output;

const NUMS: &str = r#"
use system.io
use system.ops
use system.collections.list
use system.collections.map

class Num implements Addable
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    public fn peek() int
        return self.id
    public fn concat(other Num) Num
        return Num(self.id + other.id)

class Viewer
    public var seen int
    fn init()
        self.seen = 0
    public fn look(n Num) int
        return n.id

class Shelf
    public var items [Num]
    fn init()
        self.items = List<Num>()
        self.items.push(Num(1))
    public fn swap() int
        var y = self.items[0]
        let k = look(y)
        self.items[0] = Num(7)
        return k

fn look(n Num) int
    return n.id

fn kept(items [int]) [int]
    return items
"#;

/// `body` beside the classes above, run under the heap guard, printing
/// `expected`.
fn assert_nums(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{NUMS}\n{body}"), expected);
}

#[test]
fn an_element_borrow_lent_to_a_function_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    let k = look(y)
    l[0] = Num(7)
    println(f"{k}")
"#,
        "closed 1\n1\nclosed 7",
    );
}

#[test]
fn an_element_borrow_lent_to_an_operator_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    let z = Num(5) + y
    l[0] = Num(7)
    println(f"{z.id}")
"#,
        "closed 5\nclosed 1\n6\nclosed 6\nclosed 7",
    );
}

#[test]
fn a_let_element_borrow_lent_to_a_method_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    let y = l[0]
    let v = Viewer()
    let k = v.look(y)
    l[0] = Num(7)
    println(f"{k} {l[0].id} {v.seen}")
"#,
        "closed 1\n1 7 0\nclosed 7",
    );
}

#[test]
fn an_element_borrow_used_as_a_receiver_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    let k = y.peek()
    l[0] = Num(7)
    println(f"{k} {l[0].id}")
"#,
        "closed 1\n1 7\nclosed 7",
    );
}

#[test]
fn an_element_borrow_lent_before_a_push_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    var y = l[0]
    let k = look(y)
    l.push(Num(7))
    println(f"{k} {l.length()} {l[1].id}")
"#,
        "1 2 7\nclosed 1\nclosed 7",
    );
}

#[test]
fn an_element_borrow_lent_before_a_removal_leaves_its_list_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var l = List<Num>()
    l.push(Num(1))
    l.push(Num(2))
    var y = l[0]
    let k = look(y)
    let r = l.remove_at(1)
    println(f"{k} {l.length()} {r != None}")
"#,
        "1 1 true\nclosed 2\nclosed 1",
    );
}

#[test]
fn a_map_entry_borrow_lent_to_a_function_leaves_its_map_writable_in_place() {
    assert_nums(
        r#"
fn main()
    var m = Map<String, Num>()
    m["a"] = Num(1)
    var y = m["a"]
    let k = look(y)
    m["a"] = Num(7)
    println(f"{k}")
"#,
        "closed 1\n1\nclosed 7",
    );
}

#[test]
fn an_element_borrow_of_a_field_held_list_lent_to_a_function_leaves_the_list_writable() {
    assert_nums(
        r#"
fn main()
    var s = Shelf()
    let k = s.swap()
    println(f"{k} {s.items[0].id}")
"#,
        "closed 1\n1 7\nclosed 7",
    );
}

#[test]
fn a_list_a_callee_keeps_is_copied_before_its_element_is_written() {
    assert_nums(
        r#"
fn main()
    var l = List([1, 2])
    let k = kept(l)
    l[0] = 7
    println(f"{k[0]} {l[0]}")
"#,
        "1 7",
    );
}
