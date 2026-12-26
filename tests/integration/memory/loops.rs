// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// Tests for correct memory management inside loops.
// Objects created per-iteration must be dropped at iteration end,
// not accumulated until after the loop.

use super::super::utils::*;

#[test]
fn test_while_loop_list_per_iteration_no_accumulation() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var i = 0
    while i < 10
        let tmp = List([i, i + 1, i + 2])
        i += 1
    println("done")
"#,
        "done",
    );
}

#[test]
fn test_while_loop_class_per_iteration_no_accumulation() {
    assert_runs_with_output(
        r#"

class Event
    var id int

fn main()
    var i = 0
    while i < 20
        let e = Event(id: i)
        i += 1
    println("done")
"#,
        "done",
    );
}

#[test]
fn test_while_loop_class_with_list_field_per_iteration() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Frame
    var data [int]

fn main()
    var i = 0
    while i < 5
        let f = Frame(data: List([i, i * 2, i * 3]))
        i += 1
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_while_loop_managed_variable_reassigned_each_iter() {
    // Reassigning a managed variable inside a loop must free the previous value
    // at each iteration, not just at end of loop.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List([0])
    var i = 0
    while i < 10
        l = List([i])   // old l freed each time
        i += 1
    println(f"{l.length()}")
"#,
        "1",
    );
}

#[test]
fn test_for_range_list_per_iteration_no_leak() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    for i in 0..50
        let tmp = List([i])
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_for_range_accumulating_into_outer_list() {
    // Build a list across iterations; only the outer list should be live at the end.
    // Seed with one typed element so the List is List<int> rather than List<void>.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var result = List([0])
    for i in 1..5
        result.push(i)
    println(f"{result.length()}")
"#,
        "5",
    );
}

#[test]
fn test_nested_while_loops_managed_objects_no_leak() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var i = 0
    while i < 4
        var j = 0
        while j < 4
            let tmp = List([i, j])
            j += 1
        i += 1
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_nested_for_loops_with_class_no_leak() {
    assert_runs_with_output(
        r#"

class Cell
    var row int
    var col int

fn main()
    for r in 0..3
        for c in 0..3
            let cell = Cell(row: r, col: c)
    println("ok")
"#,
        "ok",
    );
}

#[test]
fn test_for_over_list_of_classes_no_leak() {
    // Iterating with element_at bumps RC; must be DecRef'd when loop var dies.
    assert_runs_with_output(
        r#"
use system.collections.list

class Item
    var v int

fn main()
    let items = List([Item(v: 1), Item(v: 2), Item(v: 3)])
    var total = 0
    for item in items
        total = total + item.v
    println(f"{total}")
"#,
        "6",
    );
}

#[test]
fn test_for_over_list_of_lists_no_leak() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    let matrix = List([List([1, 2]), List([3, 4]), List([5, 6])])
    var total = 0
    for row in matrix
        for i in 0..row.length()
            total = total + row.element_at(i)
    println(f"{total}")
"#,
        "21",
    );
}

#[test]
fn test_for_over_map_no_leak() {
    assert_runs_with_output(
        r#"
use system.collections.map

fn main()
    let m = {"a": 1, "b": 2, "c": 3}
    var count = 0
    for i in 0..m.length()
        let v = m.value_at(i)
        count = count + v
    println(f"{count}")
"#,
        "6",
    );
}

#[test]
fn test_while_loop_inner_alias_of_outer_no_double_free() {
    // Taking an alias of an outer List each iteration; alias drops at
    // iteration end, outer List must not be freed prematurely.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    let outer = List([1, 2, 3])
    var i = 0
    while i < 5
        let alias = outer   // IncRef
        i += 1
        // alias drops → DecRef; outer RC returns to 1
    println(f"{outer.length()}")
"#,
        "3",
    );
}

const HANDLE: &str = r#"
use system.io

class Handle
    public var id int
    public fn drop(self)
        println(f"dropped {self.id}")
"#;

/// A variable declared without a value holds nothing until it is assigned:
/// a pass through its loop that does not assign it releases nothing, the
/// value an earlier pass held included.
#[test]
fn a_loop_variable_bound_on_its_first_pass_only_is_released_once() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
fn main()
    var i = 0
    while i < 3
        var y Handle
        if i == 0
            y = Handle(id: 9)
        println(f"iter {i}")
        i = i + 1
    println("end")
"#
        ),
        "iter 0\ndropped 9\niter 1\niter 2\nend",
    );
}

/// A pass assigning a variable an earlier pass left unbound releases no old
/// value before it stores.
#[test]
fn a_loop_variable_bound_on_a_later_pass_releases_nothing_before_the_store() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
fn main()
    var i = 0
    while i < 3
        var y Handle
        if i != 1
            y = Handle(id: 10 + i)
        println(f"iter {i}")
        i = i + 1
    println("end")
"#
        ),
        "iter 0\ndropped 10\niter 1\niter 2\ndropped 12\nend",
    );
}

/// A variable bound on one branch only is released on that path, and
/// nothing is released on the other.
#[test]
fn a_variable_bound_on_one_branch_is_released_on_that_path_only() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
fn pick(c bool)
    var y Handle
    if c
        y = Handle(id: 9)
    println("end")

fn main()
    pick(true)
    pick(false)
"#
        ),
        "end\ndropped 9\nend",
    );
}

/// A loop over a list whose body pushes onto that list walks the block it
/// started with: the pushes copy the shared block and land in the new one,
/// so the loop sees the three old elements and the list ends with six.
#[test]
fn test_a_loop_pushing_onto_the_list_it_walks_sees_the_old_contents() {
    assert_heap_guard_output(
        r#"
use system.collections.list

fn main()
    var xs = List([1, 2, 3])
    for x in xs
        xs.push(x * 10)
        print(f"{x} ")
    println(f"{xs.length()} {xs[5]}")
"#,
        "1 2 3 6 30",
    );
}

/// A loop over an array whose body reassigns the array walks the array it
/// started with and holds it to the loop's end, where it is released once;
/// each replacement is released when the next one takes its place.
#[test]
fn a_loop_over_an_array_its_body_reassigns_iterates_the_original_and_releases_it_once() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
fn main()
    var xs = [Handle(id: 1), Handle(id: 2)]
    for x in xs
        xs = [Handle(id: 5), Handle(id: 6)]
        println(f"{x.id}")
    println("end")
"#
        ),
        "1\ndropped 5\ndropped 6\n2\ndropped 1\ndropped 2\nend\ndropped 5\ndropped 6",
    );
}

/// The same holds for a list: the loop reads the old elements, and each old
/// element's hook runs once, when the loop lets the old list go.
#[test]
fn a_loop_over_a_list_its_body_reassigns_iterates_the_original_and_releases_it_once() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
use system.collections.list

fn main()
    var xs = List([Handle(id: 1), Handle(id: 2)])
    for x in xs
        xs = List([Handle(id: 5), Handle(id: 6)])
        println(f"{x.id}")
    println("end")
"#
        ),
        "1\ndropped 5\ndropped 6\n2\ndropped 1\ndropped 2\nend\ndropped 5\ndropped 6",
    );
}

/// A loop over a field whose body stores a new list in that field walks the
/// list the field held when the loop began, and releases it once at the end.
#[test]
fn a_loop_over_a_field_its_body_reassigns_iterates_the_original_and_releases_it_once() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
use system.collections.list

class Shelf
    var items List<Handle>
    fn walk(self)
        for x in self.items
            self.items = List([Handle(id: 5), Handle(id: 6)])
            println(f"{x.id}")
        println("end")

fn main()
    var s = Shelf(List([Handle(id: 1), Handle(id: 2)]))
    s.walk()
    println("after")
"#
        ),
        "1\ndropped 5\ndropped 6\n2\ndropped 1\ndropped 2\nend\nafter\ndropped 5\ndropped 6",
    );
}

/// Leaving such a loop with break releases the original list once, every
/// element of it, the ones the loop never reached included.
#[test]
fn breaking_out_of_a_loop_whose_body_reassigns_its_list_releases_the_original_once() {
    assert_heap_guard_output(
        &format!(
            "{HANDLE}{}",
            r#"
use system.collections.list

fn main()
    var xs = List([Handle(id: 1), Handle(id: 2), Handle(id: 3)])
    for x, i in xs
        xs = List([Handle(id: 5)])
        println(f"{i} {x.id}")
        if i == 1
            break
    println("end")
"#
        ),
        "0 1\ndropped 5\n1 2\ndropped 1\ndropped 2\ndropped 3\nend\ndropped 5",
    );
}
