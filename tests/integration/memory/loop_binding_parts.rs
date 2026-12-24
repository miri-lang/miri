// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A name a destructured loop variable binds is the part of the element it
//! takes apart: in `for (a, b) in pairs`, `a` is the place `pairs[i].0` and
//! `b` is `pairs[i].1`, nested parts included and with or without the index
//! name. A writing method, an assignment, a store through the name and an
//! `out` argument all write the element, under the rules of a plain loop
//! binding: an assignment over a `let` root is refused with the `var`
//! repair, a write through a loop over no place is refused as lost, and
//! changing the walked collection while the loop writes it is refused.
//! The parts of a map's value are the entry's parts, written the way the
//! value binding is. `let (q, r) = t` stays a copy.

use crate::integration::utils::{
    assert_heap_guard_output, assert_only_refusal, assert_refused_at, assert_runs_with_output,
};

const IMMUTABILITY: &str = "MER_TYP_042";
const OUT_ENTRY: &str = "MER_TYP_054";
const LOST_WRITE: &str = "MER_TYP_099";
const CHANGED_WHILE_WRITTEN: &str = "MER_TYP_100";

#[test]
fn a_writing_method_on_a_part_beside_the_index_writes_the_element() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2), (List([5, 6]), 3)])\n    for (a, b), i in pairs\n        a.push(i + 7)\n    println(f\"{pairs[0].0.length()} {pairs[0].0[1]} {pairs[1].0.length()} {pairs[1].0[2]}\")\n",
        "2 7 3 8",
    );
}

#[test]
fn a_writing_method_on_a_part_without_the_index_writes_the_element() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2)])\n    for (a, b) in pairs\n        a.push(9)\n    println(f\"{pairs[0].0.length()} {pairs[0].0[1]} {pairs[0].1}\")\n",
        "2 9 2",
    );
}

#[test]
fn assigning_a_part_over_a_var_root_writes_the_element() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2), (List([4]), 10)])\n    for (a, b) in pairs\n        b += 1\n        a = List([b])\n    println(f\"{pairs[0].1} {pairs[1].1} {pairs[0].0[0]} {pairs[1].0[0]}\")\n",
        "3 11 3 11",
    );
}

#[test]
fn a_nested_part_writes_the_element_with_and_without_the_index() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var ranges = List([(1, (List([0]), 5)), (2, (List([0]), 7))])\n    for (n, (lo, hi)) in ranges\n        lo.push(n)\n        hi += n\n    for (n, (lo, hi)), i in ranges\n        lo.push(i)\n        hi = hi * 10\n    println(f\"{ranges[0].1.0.length()} {ranges[0].1.0[1]} {ranges[1].1.0[2]} {ranges[0].1.1} {ranges[1].1.1}\")\n",
        "3 1 1 60 90",
    );
}

#[test]
fn an_element_store_through_a_part_writes_the_element() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1, 2]), 0)])\n    for (a, _) in pairs\n        a[0] = 8\n    println(f\"{pairs[0].0[0]} {pairs[0].0.length()}\")\n",
        "8 2",
    );
}

// TODO: the program runs and prints `3 4`, but the in-place write verifier
// refuses it: it does not count a tuple built from its parts as a block only
// its destination holds, so after a shared tuple is copied it cannot tell the
// copy is unshared where the call takes the part `out`. Enable this once the
// verifier counts a freshly built tuple as unshared, as it counts a struct.
#[test]
#[ignore = "the in-place write verifier does not count a freshly built tuple as unshared"]
fn an_out_argument_through_a_part_writes_the_element() {
    assert_heap_guard_output(
        "use system.collections.list\nfn grow(xs out [int])\n    xs.push(4)\nfn main()\n    var pairs = List([(List([1, 2]), 0)])\n    for (a, _) in pairs\n        grow(a)\n    println(f\"{pairs[0].0.length()} {pairs[0].0[2]}\")\n",
        "3 4",
    );
}

#[test]
fn a_loop_over_a_part_writes_the_element_it_lies_in() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var rows = List([(List([1, 2]), 10), (List([3]), 20)])\n    for (row, step) in rows\n        for x in row\n            x += step\n    println(f\"{rows[0].0[0]} {rows[0].0[1]} {rows[1].0[0]}\")\n",
        "11 12 23",
    );
}

#[test]
fn a_read_of_a_part_sees_a_write_made_earlier_in_the_pass() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2)])\n    for (a, b) in pairs\n        a.push(b)\n        println(f\"{a.length()} {b}\")\n",
        "2 2",
    );
}

#[test]
fn a_part_of_a_let_takes_a_writing_method() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    let pairs = List([(List([1]), 2)])\n    for (a, b) in pairs\n        a.push(9)\n    println(f\"{pairs[0].0.length()}\")\n",
        "2",
    );
}

#[test]
fn assigning_a_part_of_a_let_is_refused_with_the_var_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn main()\n    let pairs = List([(List([1]), 2)])\n    for (a, b) in pairs\n        b = 3\n    println(f\"{pairs[0].1}\")\n",
        "b = 3",
        "Cannot write 'b': the loop binding 'b' is a part of an element of 'pairs', which is declared with 'let'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare 'pairs' with 'var' ('var pairs = …') so the loop writes its elements")
    );
}

#[test]
fn a_writing_method_on_a_part_of_a_loop_over_no_place_is_refused_as_lost() {
    let diagnostic = assert_refused_at(
        "use system.collections.list\nfn make_pairs() [([int], int)]\n    return List([(List([1]), 2)])\nfn main()\n    for (a, b) in make_pairs()\n        a.push(9)\n",
        LOST_WRITE,
        "a.push(9)",
    );
    assert!(
        diagnostic.message.contains("'make_pairs()' is no place"),
        "{diagnostic:#?}"
    );
}

#[test]
fn assigning_a_part_of_a_loop_over_a_literal_is_refused_as_lost() {
    assert_refused_at(
        "use system.collections.list\nfn main()\n    for (a, b), i in List([(1, 2)])\n        a = 5\n        println(f\"{a} {b} {i}\")\n",
        LOST_WRITE,
        "a = 5",
    );
}

#[test]
fn assigning_a_part_of_a_set_element_is_refused_once() {
    assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    var s = {(1, 2)}\n    for (x, y) in s\n        x = 3\n",
        "x = 3",
        "Cannot write 'x': the loop binding 'x' is an element of the set the loop walks, and a set finds each element by its hash, so an element is never written in place",
    );
}

#[test]
fn changing_the_walked_list_while_a_part_is_written_is_refused() {
    assert_refused_at(
        "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2)])\n    for (a, b) in pairs\n        a.push(9)\n        pairs.push((List([0]), 0))\n    println(f\"{pairs.length()}\")\n",
        CHANGED_WHILE_WRITTEN,
        "pairs.push(",
    );
}

#[test]
fn the_parts_of_a_map_value_write_the_entry() {
    assert_heap_guard_output(
        "use system.collections.list\nfn main()\n    var m = {\"a\": (List([1]), 2), \"b\": (List([5]), 7)}\n    for k, (s, e) in m\n        s.push(e)\n        e += 1\n    println(f\"{m['a'].0.length()} {m['a'].0[1]} {m['a'].1} {m['b'].0[1]} {m['b'].1}\")\n",
        "2 2 3 7 8",
    );
}

#[test]
fn handing_a_part_of_a_map_value_to_an_out_parameter_is_refused_as_an_entry() {
    let diagnostic = assert_refused_at(
        "fn bump(x out int)\n    x = x + 1\nfn main()\n    var m = {\"a\": (1, 2)}\n    for k, (s, e) in m\n        bump(e)\n    println(f\"{m['a'].1}\")\n",
        OUT_ENTRY,
        "bump(e)",
    );
    assert!(
        diagnostic
            .message
            .contains("a place in an entry of the map 'm'"),
        "{diagnostic:#?}"
    );
}

#[test]
fn a_destructuring_let_stays_a_copy() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var t = (List([1]), 2)\n    var (q, r) = t\n    q.push(5)\n    r = 9\n    println(f\"{t.0.length()} {t.1} {q.length()} {r}\")\n",
        "1 2 2 9",
    );
}

#[test]
fn a_part_counts_no_more_than_the_written_out_tuple_slot() {
    let head = "use system.collections.list\nfn main()\n    var pairs = List([(List([1]), 2), (List([3]), 4)])\n";
    let tail = "    println(f\"{pairs[0].0.length()}\")\n";
    let by_part = format!("{head}    for (a, b) in pairs\n        a.push(9)\n{tail}");
    let by_slot = format!("{head}    for p in pairs\n        p.0.push(9)\n{tail}");
    let counts = |code: &str| {
        let stats = super::rc_stats::rc_stats(code, &[]);
        let count = |name: &str| -> u64 {
            (stats.split_whitespace())
                .find_map(|part| part.strip_prefix(&format!("{name}=")))
                .and_then(|value| value.parse().ok())
                .unwrap_or_else(|| panic!("no {name} in {stats}"))
        };
        (count("dup"), count("drop"), count("cow_copy"))
    };
    assert_eq!(counts(&by_part), counts(&by_slot));
}
