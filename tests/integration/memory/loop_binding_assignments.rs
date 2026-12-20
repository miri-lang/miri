// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop's binding is the element it iterates, so an assignment
//! through the binding writes that element: after `for x in xs: x = 5` every
//! element of `xs` is 5, `x += 1` increments each, and `p.hp = 1` or
//! `row[0] = 9` stores into the element's field or slot. The write lands
//! when the walked place starts at a binding a write may go through — a
//! `var`, an `out` parameter, a method's receiver — or at a field or an
//! element of one.
//!
//! The same assignment over a `let` or a parameter its caller lends is
//! refused with that root's repair, over a constant it is refused as an
//! assignment to an immutable binding, and over a value that is no place it
//! is refused as a write that would be lost. A closure holds a copy of the
//! binding it captures, so an assignment to the binding inside one is
//! refused as a lost capture write.

use crate::integration::utils::{assert_only_refusal, assert_runs_verified_with_output};

const IMMUTABILITY: &str = "MER_TYP_042";
const LOST_WRITE: &str = "MER_TYP_099";
const LOST_CAPTURE_WRITE: &str = "MER_TYP_090";

/// The struct and class the programs below write through a loop binding.
const DECLARATIONS: &str = "use system.collections.list\nstruct Unit\n    hp int\n";

/// A program running `statement`, written through the binding `x` of a loop
/// over `xs`, once over a `var`, once over an `out` parameter and once over
/// a field of a method's receiver, then printing what `show` makes of each
/// result. `xs` starts as `initial`, of type `ty`.
fn over_every_root(ty: &str, initial: &str, statement: &str, show: &str) -> String {
    format!(
        "{DECLARATIONS}class Holder\n    var xs {ty}\n    fn write_all()\n        for x in self.xs\n            {statement}\nfn write_out(xs out {ty})\n    for x in xs\n        {statement}\nfn show(xs {ty}) String\n    return {show}\nfn main()\n    var xs = {initial}\n    for x in xs\n        {statement}\n    var ys = {initial}\n    write_out(ys)\n    var h = Holder(xs: {initial})\n    h.write_all()\n    println(f\"{{show(xs)}} | {{show(ys)}} | {{show(h.xs)}}\")\n"
    )
}

#[test]
fn assigning_the_loop_binding_writes_every_element() {
    let code = over_every_root(
        "[int]",
        "List([1, 2, 3])",
        "x = 5",
        "f\"{xs[0]} {xs[1]} {xs[2]}\"",
    );
    assert_runs_verified_with_output(&code, "5 5 5 | 5 5 5 | 5 5 5");
}

#[test]
fn a_compound_assignment_to_the_loop_binding_updates_every_element() {
    let code = over_every_root(
        "[int]",
        "List([1, 2, 3])",
        "x += 1",
        "f\"{xs[0]} {xs[1]} {xs[2]}\"",
    );
    assert_runs_verified_with_output(&code, "2 3 4 | 2 3 4 | 2 3 4");
}

#[test]
fn a_field_store_through_the_loop_binding_writes_the_element() {
    let code = over_every_root(
        "[Unit]",
        "List([Unit(hp: 7), Unit(hp: 9)])",
        "x.hp = 1",
        "f\"{xs[0].hp} {xs[1].hp}\"",
    );
    assert_runs_verified_with_output(&code, "1 1 | 1 1 | 1 1");
}

#[test]
fn an_element_store_through_the_loop_binding_writes_the_row() {
    let code = over_every_root(
        "[[int]]",
        "List([List([3, 1]), List([2, 0])])",
        "x[0] = 9",
        "f\"{xs[0][0]} {xs[0][1]} {xs[1][0]} {xs[1][1]}\"",
    );
    assert_runs_verified_with_output(&code, "9 1 9 0 | 9 1 9 0 | 9 1 9 0");
}

#[test]
fn an_out_argument_through_the_loop_binding_writes_the_element() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn zero(n out int)\n    n = 0\nfn main()\n    var xs = List([1, 2])\n    for x in xs\n        zero(x)\n    println(f\"{xs[0]} {xs[1]}\")\n",
        "0 0",
    );
}

#[test]
fn a_nested_loop_doubles_every_cell() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([1, 2]), List([3])])\n    for row in g\n        for x in row\n            x *= 2\n    println(f\"{g[0][0]} {g[0][1]} {g[1][0]}\")\n",
        "2 4 6",
    );
}

#[test]
fn assigning_the_index_binding_to_the_element_binding_numbers_the_elements() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var xs = List([7, 7, 7])\n    for x, i in xs\n        x = i\n    println(f\"{xs[0]} {xs[1]} {xs[2]}\")\n",
        "0 1 2",
    );
}

#[test]
fn assignments_before_a_continue_a_break_and_a_return_land() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn first_negative(xs out [int]) int\n    var i = 0\n    for x in xs\n        x = x * 10\n        if x < 0\n            return i\n        i += 1\n    return -1\nfn main()\n    var xs = List([1, 2, 3, 4, 5])\n    for x in xs\n        x += 100\n        if x == 102\n            continue\n        x += 1000\n        if x == 1104\n            break\n    var ys = List([1, -2, 3])\n    let at = first_negative(ys)\n    println(f\"{xs[0]} {xs[1]} {xs[2]} {xs[3]} {xs[4]} | {at}: {ys[0]} {ys[1]} {ys[2]}\")\n",
        "1101 102 1103 1104 5 | 1: 10 -20 3",
    );
}

#[test]
fn an_assignment_in_a_loop_over_an_empty_list_runs_no_pass() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var xs = List<int>()\n    for x in xs\n        x = 5\n    println(f\"{xs.length()} elements\")\n",
        "0 elements",
    );
}

#[test]
fn a_value_sharing_the_list_keeps_it_when_the_loop_assigns() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var xs = List([1, 2])\n    let before = xs\n    for x in xs\n        x = 5\n    println(f\"{xs[0]} {before[0]} {xs[1]} {before[1]}\")\n",
        "5 1 5 2",
    );
}

#[test]
fn assigning_a_loop_binding_over_a_let_is_refused_with_the_var_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn main()\n    let xs = List([1, 2])\n    for x in xs\n        x = 5\n    println(f\"{xs[0]}\")\n",
        "x = 5",
        "Cannot write 'x': the loop binding 'x' is an element of 'xs', which is declared with 'let'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare 'xs' with 'var' ('var xs = …') so the loop writes its elements")
    );
}

#[test]
fn assigning_a_loop_binding_over_a_lent_parameter_is_refused_with_the_out_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn bump(xs [int])\n    for x in xs\n        x += 1\nfn main()\n    bump(List([1, 2]))\n",
        "x += 1",
        "Cannot write 'x': the loop binding 'x' is an element of 'xs', a parameter its caller lends",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare the parameter 'out' ('xs out List<int>') so the loop writes its caller's value")
    );
}

#[test]
fn assigning_a_loop_binding_over_a_constant_is_refused_as_an_immutable_binding() {
    assert_only_refusal(
        IMMUTABILITY,
        "const K = [1, 2]\nfn main()\n    for x in K\n        x = 5\n    println(f\"{K[0]}\")\n",
        "x = 5",
        "Cannot assign to immutable variable 'x'",
    );
}

#[test]
fn assigning_the_number_a_range_loop_counts_is_refused_as_an_immutable_binding() {
    assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    var r = 0..3\n    for i in r\n        i = 5\n    println(\"done\")\n",
        "i = 5",
        "Cannot assign to immutable variable 'i'",
    );
}

#[test]
fn assigning_a_loop_binding_over_a_call_result_is_refused_as_a_lost_write() {
    let diagnostic = assert_only_refusal(
        LOST_WRITE,
        "use system.collections.list\nfn make() [int]\n    return List([1, 2])\nfn main()\n    for x in make()\n        x = 5\n",
        "x = 5",
        "'x = 5' writes the loop binding 'x', but 'make()' is no place a write can reach, so the write would be lost when the pass ends",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("bind it to a 'var' first: 'var items = make()', then 'for x in items'")
    );
}

#[test]
fn a_closure_assigning_the_loop_binding_is_refused_as_a_lost_capture_write() {
    let diagnostic = crate::integration::utils::assert_refused_at(
        "use system.collections.list\nfn main()\n    var xs = List([1, 2])\n    for x in xs\n        let f = fn() int\n            x = 5\n            return x\n        println(f\"{f()}\")\n",
        LOST_CAPTURE_WRITE,
        "x = 5",
    );
    assert!(diagnostic.message.contains("'x'"), "{diagnostic:#?}");
}

#[test]
fn assigning_a_map_value_binding_stays_refused() {
    assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.map\nfn main()\n    var m = {\"a\": 1, \"b\": 2}\n    for k, v in m\n        v = 7\n    println(f\"{m.length()}\")\n",
        "v = 7",
        "Cannot assign to immutable variable 'v'",
    );
}

#[test]
fn a_closure_assigning_through_a_loop_over_a_captured_list_is_refused() {
    let diagnostic = crate::integration::utils::assert_refused_at(
        "use system.collections.list\nfn main()\n    var xs = List([1, 2])\n    let f = fn()\n        for x in xs\n            x += 1\n    f()\n    println(f\"{xs[0]} {xs[1]}\")\n",
        LOST_CAPTURE_WRITE,
        "x += 1",
    );
    assert!(diagnostic.message.contains("'x'"), "{diagnostic:#?}");
}

#[test]
fn a_closure_sorting_through_a_loop_over_a_captured_grid_is_refused() {
    crate::integration::utils::assert_refused_at(
        "use system.collections.list\nfn main()\n    var g = List([List([3, 1])])\n    let f = fn()\n        for row in g\n            row.sort()\n    f()\n    println(f\"{g[0][0]}\")\n",
        LOST_CAPTURE_WRITE,
        "row.sort()",
    );
}

#[test]
fn a_generic_function_assigns_through_a_loop_over_its_out_parameter() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn fill<T>(xs out [T], v T)\n    for x in xs\n        x = v\nfn flip<T>(g out [[T]])\n    for row in g\n        row.reverse()\nfn main()\n    var a = List([1, 2, 3])\n    fill(a, 7)\n    var names = List([\"a\", \"b\"])\n    fill(names, \"z\")\n    var g = List([List([\"x\", \"y\"]), List([\"p\", \"q\"])])\n    flip(g)\n    println(f\"{a[0]} {a[1]} {a[2]} {names[0]} {names[1]} {g[0][0]} {g[1][0]}\")\n",
        "7 7 7 z z y q",
    );
}

#[test]
fn narrow_and_float_elements_are_written_at_their_own_width() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var a = List<i32>()\n    a.push(1)\n    a.push(2)\n    a.push(3)\n    for x in a\n        x = x * 2\n    var b = List<u8>()\n    b.push(250)\n    b.push(3)\n    for x in b\n        x += 1\n    var f = List<f64>()\n    f.push(1.5)\n    f.push(2.5)\n    for x in f\n        x *= 2.0\n    println(f\"{a[0]} {a[1]} {a[2]} {b[0]} {b[1]} {f[0] == 3.0} {f[1] == 5.0}\")\n",
        "2 4 6 251 4 true true",
    );
}

#[test]
fn the_index_of_the_walked_path_is_evaluated_once_per_loop() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn pick() int\n    println(\"pick\")\n    return 1\nfn main()\n    var g = List([List([1, 2, 3]), List([4, 5])])\n    for x in g[pick()]\n        x += 1\n    for y in g[pick()]\n        println(f\"{y}\")\n    println(f\"{g[1][0]} {g[1][1]}\")\n",
        "pick\npick\n5\n6\n5 6",
    );
}

#[test]
fn a_binding_the_body_declares_under_the_loop_bindings_name_ends_with_its_scope() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    let k = 10\n    var xs = List([1, 2])\n    for k in xs\n        k += 1\n        let f = fn() int: k * 100\n        let k = 5\n        println(f\"{k} {f()}\")\n    for k in xs: k += 1\n    println(f\"{k} {xs[0]} {xs[1]}\")\n",
        "5 200\n5 300\n10 3 4",
    );
}

#[test]
fn a_cpu_forall_reads_the_element_a_written_loop_binding_names() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var ks = List([1, 2])\n    var dst = [0, 0, 0, 0]\n    for k in ks\n        k += 1\n        forall i in 0..4\n            dst[i] = dst[i] + k\n    println(f\"{ks[0]} {ks[1]} {dst[0]} {dst[3]}\")\n",
        "2 3 5 5",
    );
}
