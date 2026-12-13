// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The right side of an assignment is evaluated first and once: before the
//! target's own indexes run, before the store releases what the target held,
//! and never again after the store. So a value naming a place read through
//! the target (`x = next[x]`, `n = n.kids[0]`), or through a binding the
//! target's index writes (`a[bump(j)] = xs[j]`), is the one the place held
//! when the assignment was reached, and so is the value of the assignment.

use super::utils::*;

const BUMP: &str = r#"
fn bump(j out int) int
    j = 2
    0
"#;

/// A node 1 whose first child, 2, has a child 3, and whose second is 5.
const TREE: &str = r#"
use system.collections.list

class Node
    public id int
    public kids [Node]

fn leaf(id int) Node: Node(id: id, kids: List<Node>())

fn tree() Node
    let two = Node(id: 2, kids: List([leaf(3)]))
    Node(id: 1, kids: List([two, leaf(5)]))
"#;

fn assert_bumped(body: &str, expected: &str) {
    assert_runs_with_output(&format!("{BUMP}\nfn main()\n{body}"), expected);
}

/// The program runs with every release checked against the heap's own
/// record, so a read of a released block fails rather than passing by luck.
fn assert_tree(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{TREE}\nfn main()\n{body}"), expected);
}

#[test]
fn a_list_link_that_is_no_valid_index_is_stored_in_the_index_it_was_read_at() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    let failure = List([-1, 0, 0])
    var border = 0
    border = failure[border]
    println(f"{border}")
"#,
        "-1",
    );
}

#[test]
fn an_array_link_past_the_end_is_stored_in_the_index_it_was_read_at() {
    assert_runs_with_output(
        r#"
fn main()
    let next = [5, 7, 9]
    var at = 1
    at = next[at]
    println(f"{at}")
"#,
        "7",
    );
}

#[test]
fn an_index_past_the_end_still_traps_before_the_store() {
    assert_runtime_error(
        r#"
fn main()
    let next = [5, 7, 9]
    var at = 3
    at = next[at]
    println(f"{at}")
"#,
        "the len is 3 but the index is 3",
    );
}

#[test]
fn a_link_is_followed_in_every_statement_position() {
    assert_runs_with_output(
        r#"
fn step(next [int; 3], start int) int
    var at = start
    at = next[at]
    at

fn main()
    let next = [5, 7, 9]
    var a = 1
    if a > 0: a = next[a]
    var b = 2
    match b
        2: b = next[b]
        _: b = 0
    var c = 0
    for _i in 0..1: c = next[c]
    println(f"{a} {b} {c} {step(next, 1)}")
"#,
        "7 9 5 7",
    );
}

#[test]
fn a_link_read_through_a_row_or_a_field_is_read_once() {
    assert_runs_with_output(
        r#"
struct Link
    next int

fn main()
    let rows = [[0, 9], [7, 1]]
    var row = 0
    row = rows[row][1]
    var column = 1
    column = rows[0][column]
    let links = [Link(next: 8), Link(next: 0)]
    var at = 0
    at = links[at].next
    println(f"{row} {column} {at}")
"#,
        "9 9 8",
    );
}

#[test]
fn a_map_entry_read_at_the_assigned_key_is_read_once() {
    assert_runs_with_output(
        r#"
fn main()
    let next = {1: 7}
    var at = 1
    let read = (at = next[at])
    println(f"{at} {read}")
    at = next.get(at) ?? at
    println(f"{at}")
"#,
        "7 7\n7",
    );
}

#[test]
fn a_compound_assignment_reads_its_right_side_once() {
    assert_runs_with_output(
        r#"
fn main()
    let next = [1, 2, 9]
    var at = 2
    at += next[at]
    println(f"{at}")
"#,
        "11",
    );
}

#[test]
fn the_value_of_an_assignment_is_the_value_stored() {
    assert_runs_with_output(
        r#"
fn main()
    let next = [1, 2, 9]
    var at = 1
    let read = (at = next[at])
    println(f"{at} {read}")
    at = 1
    var chained = 0
    chained = at = next[at]
    println(f"{at} {chained}")
"#,
        "2 2\n2 2",
    );
}

#[test]
fn an_element_stored_at_an_element_read_index_is_unchanged() {
    assert_runs_with_output(
        r#"
fn main()
    var parents = [1, 2, 2]
    var at = 0
    while parents[at] != at
        parents[at] = parents[parents[at]]
        at = parents[at]
    println(f"{at} {parents[0]} {parents[1]} {parents[2]}")
"#,
        "2 2 2 2",
    );
}

#[test]
fn an_element_value_is_read_before_the_target_index_runs() {
    assert_bumped(
        r#"
    var a = [0, 0]
    let xs = [10, 20, 30]
    var j = 1
    a[bump(j)] = xs[j]
    println(f"{a[0]} {j}")
"#,
        "20 2",
    );
}

#[test]
fn a_variable_value_is_read_before_the_target_index_runs() {
    assert_bumped(
        r#"
    var a = [1, 0]
    var j = 7
    a[bump(j)] = j
    var k = 7
    a[bump(k)] += k
    println(f"{a[0]} {j} {k}")
"#,
        "14 2 2",
    );
}

#[test]
fn a_map_value_is_read_before_the_target_key_runs() {
    assert_bumped(
        r#"
    var m = {0: 1}
    var j = 7
    m[bump(j)] = j
    println(f"{m[0]} {j}")
"#,
        "7 2",
    );
}

#[test]
fn a_field_value_is_read_before_the_target_index_runs() {
    assert_runs_with_output(
        &format!(
            r#"{BUMP}
struct Cell
    n int
    s String

fn main()
    var cells = [Cell(n: 0, s: "x")]
    let names = ["a", "b", "c"]
    var j = 1
    cells[bump(j)].s += names[j]
    var k = 7
    cells[bump(k)].n = k
    println(f"{{cells[0].s}} {{cells[0].n}} {{j}} {{k}}")
"#
        ),
        "xb 7 2 2",
    );
}

#[test]
fn a_string_appended_from_a_map_at_itself_is_read_once() {
    assert_runs_with_output(
        r#"
fn main()
    let next = {"a": "b"}
    var s = "a"
    s += next[s]
    println(s)
    s = "a"
    s = next[s]
    println(s)
"#,
        "ab\nb",
    );
}

#[test]
fn a_string_appended_to_keeps_its_value_when_the_appended_call_replaces_it() {
    assert_runs_with_output(
        r#"
fn tail(t out String) String
    t = "z"
    "!"

fn main()
    var s = "a"
    s = s + tail(s)
    println(s)
"#,
        "a!",
    );
}

#[test]
fn a_variable_takes_a_value_read_out_of_what_it_held() {
    assert_tree(
        r#"
    var n = tree()
    n = n.kids[0]
    println(f"{n.id} {n.kids.length()}")
    while n.kids.length() > 0: n = n.kids[0]
    println(f"{n.id}")
"#,
        "2 1\n3",
    );
}

#[test]
fn a_field_takes_a_value_read_out_of_what_it_held() {
    assert_tree(
        r#"
    var n = tree()
    n.kids = n.kids[0].kids
    println(f"{n.kids.length()} {n.kids[0].id}")
"#,
        "1 3",
    );
}

#[test]
fn an_element_takes_a_value_read_out_of_what_it_held() {
    assert_tree(
        r#"
    var n = tree()
    n.kids[0] = n.kids[0].kids[0]
    println(f"{n.kids[0].id} {n.kids[1].id}")
"#,
        "3 5",
    );
}

#[test]
fn a_field_takes_a_value_read_through_another_name_of_its_object() {
    assert_tree(
        r#"
    var n = tree()
    var m = n
    m.kids = n.kids[0].kids
    println(f"{m.kids[0].id}")
"#,
        "3",
    );
}

#[test]
fn the_value_of_an_assignment_read_out_of_its_target_is_the_value_stored() {
    assert_tree(
        r#"
    var n = tree()
    let kids = (n.kids = n.kids[0].kids)
    println(f"{n.kids[0].id} {kids.length()}")
    let last = (n = n.kids[0])
    println(f"{n.id} {last.id}")
"#,
        "3 1\n3 3",
    );
}

#[test]
fn a_fresh_value_read_from_its_store_is_released_once() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct Named
    name String

fn loud(s String) String: s + "!"

fn main()
    var l = List(["a"])
    var h = Named(name: "a")
    var m = {"k": "v"}
    let element = (l[0] = loud("b"))
    let field = (h.name = loud("c"))
    let entry = (m["k"] = loud("d"))
    println(f"{element} {field} {entry} {l[0]} {h.name} {m['k']}")
"#,
        "b! c! d! b! c! d!",
    );
}
