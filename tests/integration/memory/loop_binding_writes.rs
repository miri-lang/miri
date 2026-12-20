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

use crate::integration::utils::assert_runs_with_output;
use crate::utils::miri_run_with_env_multiple;

/// Runs `code` with the MIR verifier on and asserts it prints `expected`.
fn assert_writes_land(code: &str, expected: &str) {
    let result = miri_run_with_env_multiple(code, &[("MIRI_VERIFY_MIR", "1")]);
    assert!(result.success, "the program failed:\n{}", result.output());
    assert!(
        result.output().contains(expected),
        "expected '{expected}' in:\n{}",
        result.output()
    );
    assert_runs_with_output(code, expected);
}

/// A program declaring `g`, two unsorted rows, as `declared` (`var` or
/// `let`), sorting each through `row`, then printing every element.
fn sorted_rows(declared: &str) -> String {
    format!(
        "use system.collections.list\nfn main()\n    {declared} g = List([List([3, 1, 2]), List([9, 7, 8])])\n    for row in g\n        row.sort()\n    println(f\"{{g[0][0]}} {{g[0][1]}} {{g[0][2]}} {{g[1][0]}} {{g[1][1]}} {{g[1][2]}}\")\n"
    )
}

#[test]
fn sorting_each_row_of_a_var_through_the_loop_binding_sorts_the_rows() {
    assert_writes_land(&sorted_rows("var"), "1 2 3 7 8 9");
}

#[test]
fn sorting_each_row_of_a_let_through_the_loop_binding_sorts_the_rows() {
    assert_writes_land(&sorted_rows("let"), "1 2 3 7 8 9");
}

#[test]
fn a_nested_loop_writes_the_class_instance_its_inner_binding_names() {
    assert_writes_land(
        "use system.collections.list\nclass Counter\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn main()\n    var g = List([List([Counter(count: 0), Counter(count: 5)]), List([Counter(count: 9)])])\n    for row in g\n        for c in row\n            c.bump()\n    println(f\"{g[0][0].count} {g[0][1].count} {g[1][0].count}\")\n",
        "1 6 10",
    );
}

#[test]
fn reversing_growing_and_setting_each_row_lands_in_the_rows() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    for row in g\n        row.reverse()\n        row.push(0)\n        row.set(0, 4)\n    println(f\"{g[0][0]} {g[0][1]} {g[0][2]} {g[0][3]} | {g[1][0]} {g[1][1]} {g[1][2]} {g[1][3]}\")\n",
        "4 1 3 0 | 4 7 9 0",
    );
}

#[test]
fn a_loop_over_an_out_parameter_writes_the_callers_rows() {
    assert_writes_land(
        "use system.collections.list\nfn sort_rows(rows out [[int]])\n    for row in rows\n        row.sort()\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    sort_rows(g)\n    println(f\"{g[0][0]} {g[1][0]}\")\n",
        "1 7",
    );
}

#[test]
fn a_loop_over_a_written_parameter_writes_the_bodys_own_copy() {
    assert_writes_land(
        "use system.collections.list\nfn smallest_firsts(rows [[int]]) int\n    for row in rows\n        row.sort()\n    return rows[0][0] + rows[1][0]\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    println(f\"{smallest_firsts(g)}\")\n    println(f\"caller {g[0][0]} {g[1][0]}\")\n",
        "8\ncaller 3 9",
    );
}

#[test]
fn a_loop_over_a_field_of_self_writes_the_receivers_rows() {
    assert_writes_land(
        "use system.collections.list\nclass Rows\n    var items [[int]]\n    fn sort_all()\n        for row in self.items\n            row.sort()\nfn main()\n    var r = Rows(items: List([List([3, 1, 2]), List([9, 7, 8])]))\n    r.sort_all()\n    println(f\"{r.items[0][0]} {r.items[1][0]}\")\n",
        "1 7",
    );
}

#[test]
fn a_write_after_a_skipped_pass_and_before_a_break_lands() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1]), List([9, 7]), List([6, 5]), List([4, 2])])\n    var i = 0\n    for row in g\n        i = i + 1\n        if i == 1\n            continue\n        row.sort()\n        if i == 3\n            break\n    println(f\"{g[0][0]} {g[1][0]} {g[2][0]} {g[3][0]}\")\n",
        "3 7 5 4",
    );
}

#[test]
fn a_return_from_inside_the_loop_keeps_the_writes_made_before_it() {
    assert_writes_land(
        "use system.collections.list\nfn sort_until_empty(rows out [[int]]) int\n    var sorted = 0\n    for row in rows\n        if row.length() == 0\n            return sorted\n        row.sort()\n        sorted = sorted + 1\n    return sorted\nfn main()\n    var g = List([List([3, 1]), List([9, 7]), List<int>(), List([6, 5])])\n    let n = sort_until_empty(g)\n    println(f\"{n}: {g[0][0]} {g[1][0]} {g[3][0]}\")\n",
        "2: 1 7 6",
    );
}

#[test]
fn a_written_loop_over_an_empty_list_runs_no_pass() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List<List<int>>()\n    for row in g\n        row.sort()\n    println(f\"{g.length()} rows\")\n",
        "0 rows",
    );
}

#[test]
fn a_read_of_the_binding_after_a_write_sees_the_write() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        row.push(5)\n        println(f\"{row.length()} {row[3]}\")\n",
        "4 5",
    );
}

#[test]
fn a_copy_of_the_binding_taken_before_a_write_keeps_the_old_value() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        let snapshot = row\n        row.push(5)\n        println(f\"{snapshot.length()} {row.length()} {g[0].length()}\")\n",
        "3 4 4",
    );
}

#[test]
fn a_value_sharing_the_rows_keeps_them_when_the_loop_writes() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    let before = g\n    for row in g\n        row.sort()\n    println(f\"{g[0][0]} {before[0][0]} {g[1][0]} {before[1][0]}\")\n",
        "1 3 7 9",
    );
}

#[test]
fn an_inner_loop_over_an_outer_binding_writes_the_rows_of_each_plane() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var cube = List([List([List([3, 1]), List([2, 0])]), List([List([9, 8])])])\n    for plane in cube\n        for row in plane\n            row.sort()\n    println(f\"{cube[0][0][0]} {cube[0][1][0]} {cube[1][0][0]}\")\n",
        "1 0 8",
    );
}

#[test]
fn a_kept_copy_of_the_binding_and_the_index_binding_see_each_pass() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2]), List([9, 7, 8])])\n    var kept = List<List<int>>()\n    for row, i in g\n        row.sort()\n        kept.push(row)\n        row.push(i)\n    println(f\"{kept[0].length()} {kept[1].length()} {g[0].length()} {g[0][3]} {g[1][3]}\")\n",
        "3 3 4 0 1",
    );
}

#[test]
fn an_operand_beside_a_write_to_the_binding_sees_the_value_before_it() {
    assert_writes_land(
        "use system.collections.list\nfn count_and(xs [int], _popped int?) int\n    return xs.length()\nfn main()\n    var g = List([List([3, 1, 2, 4])])\n    for row in g\n        let n = count_and(row, row.pop())\n        println(f\"{n} {row.length()} {g[0].length()}\")\n",
        "4 3 3",
    );
}

#[test]
fn a_closure_captures_the_element_as_it_stands_when_built() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1, 2])])\n    for row in g\n        row.push(1)\n        let size = fn() int: row.length()\n        row.push(2)\n        println(f\"{size()} {row.length()}\")\n",
        "4 5",
    );
}

#[test]
fn sorting_each_row_of_an_array_through_the_loop_binding_sorts_the_rows() {
    assert_writes_land(
        "use system.collections.list\nfn main()\n    var a = [List([3, 1]), List([2, 0])]\n    for row in a\n        row.sort()\n    println(f\"{a[0][0]} {a[1][0]}\")\n",
        "1 0",
    );
}

#[test]
fn a_loop_over_an_indexed_row_keeps_walking_the_row_its_index_named() {
    assert_writes_land(
        "use system.collections.list\nclass Counter\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn main()\n    var cs = List([List([Counter(count: 0), Counter(count: 0)]), List([Counter(count: 5), Counter(count: 7)])])\n    var k = 1\n    for c in cs[k]\n        c.bump()\n        k = 0\n    println(f\"{cs[0][0].count} {cs[0][1].count} {cs[1][0].count} {cs[1][1].count}\")\n",
        "0 0 6 8",
    );
}
