// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Elements read off a list or an array the index expression itself builds.
//! An element whose release runs a drop hook has one holder, the collection:
//! the read lends it, and the scope around the read releases the collection.

use super::super::utils::{assert_heap_guard_output, assert_runtime_error};

const HANDLES: &str = r#"
use system.io
use system.collections.list

class Handle
    public var id int
    public var name String
    fn init(id int)
        self.id = id
        self.name = f"n{id}"
    public fn is_first() bool
        return self.id == 1
    public fn label() String
        return self.name
    fn drop(self)
        println(f"closed {self.id}")

class Holder
    public var handle Handle
    fn init(id int)
        self.handle = Handle(id)

fn array(n int) [Handle; 2]
    return [Handle(n), Handle(n + 10)]

fn handles(n int) [Handle]
    return List([Handle(n), Handle(n + 10)])

fn holders(n int) [Holder]
    return List([Holder(n), Holder(n + 10)])

fn grid(n int) [[Handle]]
    return List([handles(n), handles(n + 1)])

fn look(handle Handle) int
    return handle.id
"#;

/// The program of `body` beside the functions building collections, run under
/// the heap guard and the single-holder check, printing `expected`.
fn assert_handles(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{HANDLES}\n{body}"), expected);
}

#[test]
fn a_field_of_an_element_of_a_returned_array_is_read_before_the_array_closes() {
    assert_handles(
        r#"fn main()
    println(f"{array(1)[1].id}")
    println("done")
"#,
        "11\ndone\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_field_of_an_element_of_a_returned_list_is_read_before_the_list_closes() {
    assert_handles(
        r#"fn main()
    println(f"{handles(1)[1].id}")
    println("done")
"#,
        "11\ndone\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_method_runs_on_an_element_of_a_returned_collection() {
    assert_handles(
        r#"fn main()
    println(array(1)[0].label())
    println(handles(2)[1].label())
    println("done")
"#,
        "n1\nn12\ndone\nclosed 2\nclosed 12\nclosed 1\nclosed 11",
    );
}

#[test]
fn an_element_of_a_list_literal_is_lent() {
    assert_handles(
        r#"fn main()
    println(f"{List([Handle(1), Handle(2)])[1].id}")
    println(f"{[Handle(3), Handle(4)][0].id}")
    println("done")
"#,
        "2\n3\ndone\nclosed 3\nclosed 4\nclosed 1\nclosed 2",
    );
}

#[test]
fn an_element_of_a_returned_list_is_lent_to_a_function() {
    assert_handles(
        r#"fn main()
    println(f"{look(handles(1)[1])}")
    println("done")
"#,
        "11\ndone\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_counted_field_read_off_a_lent_element_outlives_the_collection() {
    assert_handles(
        r#"fn name(n int) String
    let name = handles(n)[1].name
    return name

fn main()
    println(name(1))
"#,
        "closed 1\nclosed 11\nn11",
    );
}

#[test]
fn a_while_condition_closes_the_collection_before_the_body() {
    assert_handles(
        r#"fn main()
    var i = 0
    while handles(i)[1].id < 11
        println(f"body {i}")
        i = i + 1
    while array(i)[0].is_first()
        println(f"body {i}")
        i = i + 1
    println("done")
"#,
        "closed 0\nclosed 10\nbody 0\nclosed 1\nclosed 11\n\
         closed 1\nclosed 11\nbody 1\nclosed 2\nclosed 12\ndone",
    );
}

#[test]
fn a_loop_body_closes_the_collection_on_every_pass() {
    assert_handles(
        r#"fn main()
    for i in 0..2
        println(f"{handles(i)[0].id}")
    println("done")
"#,
        "0\nclosed 0\nclosed 10\n1\nclosed 1\nclosed 11\ndone",
    );
}

#[test]
fn a_pass_that_skips_the_read_closes_nothing() {
    assert_handles(
        r#"fn main()
    for i in 0..3
        if i < 2 and handles(i)[0].is_first()
            println("in")
    println("done")
"#,
        "closed 0\nclosed 10\nin\nclosed 1\nclosed 11\ndone",
    );
}

#[test]
fn an_element_of_a_returned_list_is_matched() {
    assert_handles(
        r#"fn main()
    match handles(5)[1]
        handle: println(f"{handle.id}")
    println("done")
"#,
        "15\ndone\nclosed 5\nclosed 15",
    );
}

#[test]
fn an_element_of_a_nested_list_is_lent() {
    assert_handles(
        r#"fn main()
    println(f"{grid(1)[1][0].id}")
    println("done")
"#,
        "2\ndone\nclosed 1\nclosed 11\nclosed 2\nclosed 12",
    );
}

#[test]
fn an_element_holding_a_handle_is_lent() {
    assert_handles(
        r#"fn main()
    println(f"{holders(1)[1].handle.id}")
    println("done")
"#,
        "11\ndone\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_binding_of_an_element_borrows_it_from_the_collection() {
    assert_handles(
        r#"fn main()
    let first = handles(1)[0]
    let last = array(2)[1]
    println(f"{first.id} {last.id}")
"#,
        "1 12\nclosed 2\nclosed 12\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_write_through_a_binding_of_an_element_reaches_the_collection() {
    assert_handles(
        r#"fn main()
    var first = handles(1)[0]
    first.id = 99
    println(f"{first.id}")
"#,
        "99\nclosed 99\nclosed 11",
    );
}

#[test]
fn a_binding_assigned_an_element_closes_the_value_it_held() {
    assert_handles(
        r#"fn main()
    var handle = handles(1)[0]
    println(f"{handle.id}")
    handle = Handle(70)
    println(f"{handle.id}")
    handle = handles(2)[0]
    println(f"{handle.id}")
"#,
        "1\n70\nclosed 70\n2\nclosed 2\nclosed 12\nclosed 1\nclosed 11",
    );
}

#[test]
fn a_binding_of_an_element_one_branch_chooses_borrows_it() {
    assert_handles(
        r#"fn chosen(is_first bool)
    let handle = handles(1)[0] if is_first else handles(2)[1]
    println(f"{handle.id}")

fn main()
    chosen(true)
    chosen(false)
"#,
        "1\nclosed 1\nclosed 11\n12\nclosed 2\nclosed 12",
    );
}

#[test]
fn a_binding_in_a_loop_body_closes_the_collection_on_every_pass() {
    assert_handles(
        r#"fn main()
    for i in 0..3
        let handle = handles(i)[1]
        if handle.id == 10
            continue
        if handle.id == 12
            break
        println(handle.label())
    println("done")
"#,
        "closed 0\nclosed 10\nn11\nclosed 1\nclosed 11\nclosed 2\nclosed 12\ndone",
    );
}

#[test]
fn a_binding_of_a_list_of_handles_borrows_it_from_the_outer_list() {
    assert_handles(
        r#"fn main()
    let row = grid(1)[1]
    let handle = row[0]
    println(f"{handle.id} {row.length()}")
"#,
        "2 2\nclosed 1\nclosed 11\nclosed 2\nclosed 12",
    );
}

#[test]
fn a_binding_of_a_string_element_outlives_the_list() {
    assert_handles(
        r#"fn words(n int) [String]
    return List([f"a{n}", f"b{n}"])

fn main()
    let word = words(1)[1]
    println(words(2)[0])
    println(word)
"#,
        "a2\nb1",
    );
}

#[test]
fn an_index_past_the_end_of_a_returned_list_stops_the_program() {
    assert_runtime_error(
        &format!("{HANDLES}\nfn main()\n    println(f\"{{handles(1)[2].id}}\")\n"),
        "out of bounds",
    );
}
