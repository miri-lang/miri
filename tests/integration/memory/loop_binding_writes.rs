// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop's binding is the element it iterates, so a method that
//! writes the binding writes that element: after `for row in g: row.sort()`
//! every row of `g` is sorted. Loops nest their places, so in
//! `for row in g: for c in row` the inner binding is `g[i][j]`.
//!
//! The write goes along the path from the binding the loop starts at — a
//! `var`, a `let`, an `out` parameter, a method's receiver, a parameter its
//! body writes — making each value on it the program's own first, so a
//! value another name shares is copied and that name keeps what it held. A
//! read of the binding is a read of the element as it stands, so it sees an
//! earlier write of the same pass, and a copy taken before a write keeps the
//! value it was taken from.

use crate::integration::utils::assert_runs_verified_with_output;

/// A program declaring `g`, two unsorted rows, as `declared` (`var` or
/// `let`), sorting each through `row`, then printing every element.
fn sorted_rows(declared: &str) -> String {
    format!(
        "use system.collections.list\nfn main()\n    {declared} g = List([List([3, 1, 2]), List([9, 7, 8])])\n    for row in g\n        row.sort()\n    println(f\"{{g[0][0]}} {{g[0][1]}} {{g[0][2]}} {{g[1][0]}} {{g[1][1]}} {{g[1][2]}}\")\n"
    )
}

#[test]
fn sorting_each_row_of_a_var_through_the_loop_binding_sorts_the_rows() {
    assert_runs_verified_with_output(&sorted_rows("var"), "1 2 3 7 8 9");
}

#[test]
fn sorting_each_row_of_a_let_through_the_loop_binding_sorts_the_rows() {
    assert_runs_verified_with_output(&sorted_rows("let"), "1 2 3 7 8 9");
}

#[test]
fn a_nested_loop_writes_the_class_instance_its_inner_binding_names() {
    assert_runs_verified_with_output(
        "use system.collections.list\nclass Counter\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn main()\n    var g = List([List([Counter(count: 0), Counter(count: 5)]), List([Counter(count: 9)])])\n    for row in g\n        for c in row\n            c.bump()\n    println(f\"{g[0][0].count} {g[0][1].count} {g[1][0].count}\")\n",
        "1 6 10",
    );
}

#[test]
fn reversing_growing_and_setting_each_row_lands_in_the_rows() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    for row in g\n        row.reverse()\n        row.push(0)\n        row.set(0, 4)\n    println(f\"{g[0][0]} {g[0][1]} {g[0][2]} {g[0][3]} | {g[1][0]} {g[1][1]} {g[1][2]} {g[1][3]}\")\n",
        "4 1 3 0 | 4 7 9 0",
    );
}

#[test]
fn a_loop_over_an_out_parameter_writes_the_callers_rows() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn sort_rows(rows out [[int]])\n    for row in rows\n        row.sort()\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    sort_rows(g)\n    println(f\"{g[0][0]} {g[1][0]}\")\n",
        "1 7",
    );
}

/// How a lent parameter behaves today: the body writes the copy of `rows`
/// it binds on entry, so the caller keeps its unsorted rows. The memory
/// model has a method called on a lent parameter write through to the
/// caller's value; once methods on lent parameters do, the caller sees the
/// sorted rows and this expectation becomes `caller 1 7`.
#[test]
fn a_loop_over_a_lent_parameter_sorts_the_bodys_copy_and_not_the_callers_rows() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn smallest_firsts(rows [[int]]) int\n    for row in rows\n        row.sort()\n    return rows[0][0] + rows[1][0]\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    println(f\"{smallest_firsts(g)}\")\n    println(f\"caller {g[0][0]} {g[1][0]}\")\n",
        "8\ncaller 3 9",
    );
}

#[test]
fn a_loop_over_a_field_of_self_writes_the_receivers_rows() {
    assert_runs_verified_with_output(
        "use system.collections.list\nclass Rows\n    var items [[int]]\n    fn sort_all()\n        for row in self.items\n            row.sort()\nfn main()\n    var r = Rows(items: List([List([3, 1, 2]), List([9, 7, 8])]))\n    r.sort_all()\n    println(f\"{r.items[0][0]} {r.items[1][0]}\")\n",
        "1 7",
    );
}

#[test]
fn a_write_after_a_skipped_pass_and_before_a_break_lands() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1]), List([9, 7]), List([6, 5]), List([4, 2])])\n    var i = 0\n    for row in g\n        i = i + 1\n        if i == 1\n            continue\n        row.sort()\n        if i == 3\n            break\n    println(f\"{g[0][0]} {g[1][0]} {g[2][0]} {g[3][0]}\")\n",
        "3 7 5 4",
    );
}

#[test]
fn a_return_from_inside_the_loop_keeps_the_writes_made_before_it() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn sort_until_empty(rows out [[int]]) int\n    var sorted = 0\n    for row in rows\n        if row.length() == 0\n            return sorted\n        row.sort()\n        sorted = sorted + 1\n    return sorted\nfn main()\n    var g = List([List([3, 1]), List([9, 7]), List<int>(), List([6, 5])])\n    let n = sort_until_empty(g)\n    println(f\"{n}: {g[0][0]} {g[1][0]} {g[3][0]}\")\n",
        "2: 1 7 6",
    );
}

#[test]
fn a_written_loop_over_an_empty_list_runs_no_pass() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List<List<int>>()\n    for row in g\n        row.sort()\n    println(f\"{g.length()} rows\")\n",
        "0 rows",
    );
}

#[test]
fn a_read_of_the_binding_after_a_write_sees_the_write() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        row.push(5)\n        println(f\"{row.length()} {row[3]}\")\n",
        "4 5",
    );
}

#[test]
fn a_copy_of_the_binding_taken_before_a_write_keeps_the_old_value() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        let snapshot = row\n        row.push(5)\n        println(f\"{snapshot.length()} {row.length()} {g[0].length()}\")\n",
        "3 4 4",
    );
}

#[test]
fn a_value_sharing_the_rows_keeps_them_when_the_loop_writes() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    let before = g\n    for row in g\n        row.sort()\n    println(f\"{g[0][0]} {before[0][0]} {g[1][0]} {before[1][0]}\")\n",
        "1 3 7 9",
    );
}

#[test]
fn an_inner_loop_over_an_outer_binding_writes_the_rows_of_each_plane() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var cube = List([List([List([3, 1]), List([2, 0])]), List([List([9, 8])])])\n    for plane in cube\n        for row in plane\n            row.sort()\n    println(f\"{cube[0][0][0]} {cube[0][1][0]} {cube[1][0][0]}\")\n",
        "1 0 8",
    );
}

#[test]
fn a_kept_copy_of_the_binding_and_the_index_binding_see_each_pass() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    var kept = List<List<int>>()\n    for row, i in g\n        row.sort()\n        kept.push(row)\n        row.push(i)\n    println(f\"{kept[0].length()} {kept[1].length()} {g[0].length()} {g[0][3]} {g[1][3]}\")\n",
        "3 3 4 0 1",
    );
}

#[test]
fn an_operand_beside_a_write_to_the_binding_sees_the_value_before_it() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn count_and(xs [int], _popped int?) int\n    return xs.length()\nfn main()\n    var g = List([List([3, 1, 2, 4])])\n    for row in g\n        let n = count_and(row, row.pop())\n        println(f\"{n} {row.length()} {g[0].length()}\")\n",
        "4 3 3",
    );
}

#[test]
fn a_closure_captures_the_element_as_it_stands_when_built() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        row.push(1)\n        let size = fn() int: row.length()\n        row.push(2)\n        println(f\"{size()} {row.length()}\")\n",
        "4 5",
    );
}

#[test]
fn sorting_each_row_of_an_array_through_the_loop_binding_sorts_the_rows() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var a = [List([3, 1]), List([2, 0])]\n    for row in a\n        row.sort()\n    println(f\"{a[0][0]} {a[1][0]}\")\n",
        "1 0",
    );
}

#[test]
fn a_loop_over_an_indexed_row_keeps_walking_the_row_its_index_named() {
    assert_runs_verified_with_output(
        "use system.collections.list\nclass Counter\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn main()\n    var cs = List([List([Counter(count: 0), Counter(count: 0)]), List([Counter(count: 5), Counter(count: 7)])])\n    var k = 1\n    for c in cs[k]\n        c.bump()\n        k = 0\n    println(f\"{cs[0][0].count} {cs[0][1].count} {cs[1][0].count} {cs[1][1].count}\")\n",
        "0 0 6 8",
    );
}

#[test]
fn a_loop_calling_a_method_nothing_shows_writes_walks_the_list_as_it_began() {
    assert_runs_verified_with_output(
        "use system.collections.list\ntrait Shape\n    fn area() int\nclass Square implements Shape\n    var side int\n    fn init(side int)\n        self.side = side\n    public fn area() int: self.side * self.side\nfn main()\n    var shapes = List<Shape>()\n    shapes.push(Square(2))\n    shapes.push(Square(3))\n    var t = 0\n    for s in shapes\n        t = t + s.area()\n        shapes.clear()\n    println(f\"{t}\")\n",
        "13",
    );
}

#[test]
fn a_generic_body_writes_through_a_binding_over_a_list_of_its_parameter() {
    assert_runs_verified_with_output(
        "use system.collections.list\ntrait Sortable\n    fn tidy()\nclass Pile implements Sortable\n    var n int\n    fn tidy()\n        self.n = self.n + 1\nfn tidy_all<T extends Sortable>(xs out [T])\n    for x in xs\n        x.tidy()\nfn sort_all<T>(xs out [[T]])\n    for x in xs\n        x.reverse()\nfn main()\n    var ps = List([Pile(n: 0), Pile(n: 1)])\n    tidy_all(ps)\n    var a = List([List([1, 2])])\n    var b = List([List([\"x\", \"y\"])])\n    sort_all(a)\n    sort_all(b)\n    println(f\"{ps[0].n} {a[0][0]} {b[0][0]}\")\n",
        "1 2 y",
    );
}

/// A class with one list of rows, `Bag`, and `main`'s `PROGRAM` after it.
fn bag_program(rows: &str, program: &str) -> String {
    format!("use system.collections.list\nclass Bag\n    var items {rows}\n    fn clear_items()\n        self.items.clear()\n{program}")
}

#[test]
fn a_second_name_emptying_the_walked_list_ends_the_loop() {
    assert_runs_verified_with_output(
        &bag_program(
            "[int]",
            "fn main()\n    var a = Bag(items: List([1, 2, 3, 4]))\n    var b = a\n    for x in a.items\n        x = x + 1\n        b.items.clear()\n    println(f\"{a.items.length()}\")\n",
        ),
        "0",
    );
}

#[test]
fn a_callee_emptying_a_lent_instances_walked_list_ends_the_loop() {
    assert_runs_verified_with_output(
        &bag_program(
            "[[int]]",
            "fn shrink(b Bag)\n    b.clear_items()\nfn main()\n    var a = Bag(items: List([List([1]), List([2])]))\n    for row in a.items\n        row.push(0)\n        shrink(a)\n    println(f\"{a.items.length()}\")\n",
        ),
        "0",
    );
}

#[test]
fn another_object_emptying_the_walked_list_ends_the_loop() {
    assert_runs_verified_with_output(
        &bag_program(
            "[[int]]",
            "class Holder\n    var bag Bag\n    fn shrink()\n        self.bag.clear_items()\nfn main()\n    var a = Bag(items: List([List([1]), List([2])]))\n    var holder = Holder(bag: a)\n    for row in a.items\n        row.push(0)\n        holder.shrink()\n    println(f\"{a.items.length()}\")\n",
        ),
        "0",
    );
}

/// The element taken `out` goes back into the list the callee emptied
/// through a second name of the instance, which has no such element left:
/// the same bounds trap as the written-out `wipe(a.items[0], b)`.
#[test]
fn restoring_an_out_element_into_a_list_a_second_name_emptied_traps() {
    crate::integration::utils::assert_runtime_error(
        &bag_program(
            "[[int]]",
            "fn wipe(l out [int], b Bag)\n    b.items.clear()\n    l.push(1)\nfn main()\n    var a = Bag(items: List([List([5]), List([6])]))\n    var b = a\n    for row in a.items\n        row.push(0)\n        wipe(row, b)\n    println(f\"{a.items.length()}\")\n",
        ),
        "the len is 0 but the index is 0",
    );
}

/// A nested loop writing the class instances of each row makes no more
/// reference-counting operations than the same writes spelled by index.
#[test]
fn a_nested_written_loop_counts_no_more_than_its_indexed_spelling() {
    let counter = "use system.collections.list\nclass Counter\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn main()\n    var g = List([List([Counter(count: 0), Counter(count: 5)]), List([Counter(count: 9)])])\n";
    let shown = "    println(f\"{g[0][0].count} {g[0][1].count} {g[1][0].count}\")\n";
    let by_binding =
        format!("{counter}    for row in g\n        for c in row\n            c.bump()\n{shown}");
    let by_index = format!("{counter}    var i = 0\n    while i < g.length()\n        var j = 0\n        while j < g[i].length()\n            g[i][j].bump()\n            j = j + 1\n        i = i + 1\n{shown}");
    assert_eq!(
        super::rc_stats::rc_stats(&by_binding, &[]),
        super::rc_stats::rc_stats(&by_index, &[])
    );
}

#[test]
fn a_written_loop_over_resources_runs_each_drop_hook_once_after_the_loop() {
    assert_runs_verified_with_output(
        "use system.collections.list\nclass Res\n    var n int\n    fn bump()\n        self.n = self.n + 1\n    fn drop(self)\n        println(f\"drop {self.n}\")\nfn main()\n    var rs = List([Res(n: 1), Res(n: 5)])\n    for r in rs\n        r.bump()\n    println(\"done\")\n",
        "done\ndrop 2\ndrop 6",
    );
}

#[test]
fn a_writing_method_reached_through_a_trait_typed_element_writes_the_element() {
    assert_runs_verified_with_output(
        "use system.collections.list\ntrait Grower\n    fn grow()\n    fn height() int\nclass Tree implements Grower\n    var h int\n    fn grow()\n        self.h = self.h + 1\n    fn height() int\n        return self.h\nfn main()\n    var ts = List<Grower>()\n    ts.push(Tree(h: 5))\n    for t in ts\n        t.grow()\n    println(f\"{ts[0].height()}\")\n",
        "6",
    );
}

#[test]
fn a_second_name_for_a_let_root_keeps_the_rows_it_held() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    let g = List([List([3, 1])])\n    let h = g\n    for row in g\n        row.sort()\n    println(f\"{g[0][0]} {h[0][0]}\")\n",
        "1 3",
    );
}

#[test]
fn a_list_shared_whole_on_one_pass_is_copied_before_the_next_pass_writes() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1]), List([9, 7])])\n    var snaps = List<[[int]]>()\n    for row in g\n        row.sort()\n        snaps.push(g)\n    println(f\"{snaps[0][1][0]} {snaps[1][1][0]} {g[1][0]}\")\n",
        "9 7 7",
    );
}

#[test]
fn a_list_shared_by_the_outer_loop_is_copied_before_the_inner_loop_writes_it_again() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1]), List([9, 7])])\n    var snaps = List<[[int]]>()\n    var k = 0\n    while k < 2\n        for row in g\n            row.sort()\n            row.push(k)\n        snaps.push(g)\n        k += 1\n    println(f\"{snaps[0][0][0]} {snaps[0][0].length()} {snaps[1][0][0]} {snaps[1][0].length()}\")\n",
        "1 3 0 4",
    );
}

#[test]
fn a_closure_capturing_the_list_mid_loop_keeps_the_list_it_captured() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1]), List([9, 7])])\n    var first = fn() int: 0\n    var i = 0\n    for row in g\n        row.sort()\n        if i == 0\n            first = fn() int: g[1][0]\n        i += 1\n    println(f\"{first()} {g[1][0]}\")\n",
        "9 7",
    );
}
