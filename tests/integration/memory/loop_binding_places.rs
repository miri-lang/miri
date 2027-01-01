// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `for` loop's binding is the element it iterates: `for row in G` binds
//! `row` to the place `G[i]`, and loops nest their places, so in
//! `for plane in G: for row in plane` the inner binding is `G[i][j]`.
//!
//! A constant is built anew wherever it is read, so a method that writes its
//! receiver, called on a binding whose place lies in a constant, writes a
//! copy nobody reads. It is refused once, as the same call written on the
//! constant's own path is, with a repair that copies the constant into a
//! `var` and loops over that. A loop that only reads a constant is accepted.
//!
//! A loop over a value that is no place — a call's result, an `Indexed`
//! class read through `element_at`, a user iterator — hands out copies, so a
//! method that writes the binding writes a copy nobody reads and is refused
//! as a lost write. A map's key and a set's element are found by their hash
//! and are never written in place. An assignment or an `out` argument
//! through a binding whose place starts at a `let` or a lent parameter is
//! refused naming that binding and its repair.
//!
//! While a body writes through its binding, a write that changes the
//! iterated collection itself — a push, a removal, a whole assignment, an
//! `out` argument, a method that writes the value the collection is a field
//! of — is refused; a write to one element of it is not.

use crate::integration::utils::{assert_only_refusal, assert_runs_with_output};

const IMMUTABILITY: &str = "MER_TYP_042";
const LOST_WRITE: &str = "MER_TYP_099";
const CHANGED_WHILE_WRITTEN: &str = "MER_TYP_100";
const BY_INDEX: &str = "iterate by index and write through the collection's own setter";
const APPLY_AFTER: &str = "collect the changes in a list, then apply them after the loop";

#[test]
fn sorting_the_rows_of_a_constant_through_a_loop_binding_is_refused_once() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[3, 1], [2, 0]]\nfn main()\n    for row in G\n        row.sort()\n    println(f\"{G[0][0]}\")\n",
        "row.sort()",
        "'row.sort()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for row in value'")
    );
}

#[test]
fn a_nested_loop_over_a_constant_is_refused_at_the_inner_write() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[[3, 1]], [[2, 0]]]\nfn main()\n    for plane in G\n        for row in plane\n            row.reverse()\n    println(f\"{G[0][0][0]}\")\n",
        "row.reverse()",
        "'row.reverse()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for plane in value'")
    );
}

#[test]
fn a_loop_over_a_path_into_a_constant_repairs_with_the_same_path() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "const G = [[[3, 1]], [[2, 0]]]\nfn main()\n    for row, i in G[1]\n        row.sort()\n    println(f\"{G[0][0][0]}\")\n",
        "row.sort()",
        "'row.sort()' writes the constant 'G', which is built anew wherever it is read, so the write would never be seen",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("copy the constant into a 'var' and loop over that: 'var value = G', then 'for row, i in value[1]'")
    );
}

#[test]
fn a_loop_that_only_reads_a_constant_is_accepted() {
    assert_runs_with_output(
        "const G = [[3, 1], [2, 0]]\nfn main()\n    var total = 0\n    for row in G\n        total += row.length() + row[0]\n    println(f\"{total} {G[0][0]}\")\n",
        "9 3",
    );
}

#[test]
fn a_write_through_a_binding_over_a_calls_result_is_lost() {
    let diagnostic = assert_only_refusal(
        LOST_WRITE,
        "use system.collections.list\nfn make() [[int]]\n    return List([List([3, 1])])\nfn main()\n    for row in make()\n        row.sort()\n",
        "row.sort()",
        "'row.sort()' writes the loop binding 'row', but 'make()' is no place a write can reach, so the write would be lost when the pass ends",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("bind it to a 'var' first: 'var items = make()', then 'for row in items'")
    );
}

/// A method that hands its receiver to a call reading it writes nothing, so
/// it loses nothing on a binding over no place. One handing it to a method
/// that writes it does.
#[test]
fn a_method_lending_its_receiver_on_loses_no_write() {
    let rows = |body: &str| {
        format!(
            "use system.collections.list

class Row
    public var n int
    fn bump()
        self.n += 1
    fn total(extra int) int
        {body}

fn shown(r Row) int
    return r.n

fn rows() [Row]
    return List([Row(n: 1), Row(n: 2)])

fn main()
    for r in rows()
        println(f\"{{r.total(10)}}\")
"
        )
    };
    assert_runs_with_output(&rows("return shown(self) + extra"), "11\n12");
    assert_only_refusal(
        LOST_WRITE,
        &rows("self.bump()\n        return self.n + extra"),
        "r.total(10)",
        "'r.total(10)' writes the loop binding 'r', but 'rows()' is no place a write can reach, so the write would be lost when the pass ends",
    );
}

#[test]
fn a_write_through_a_binding_an_indexed_class_hands_out_is_lost() {
    let diagnostic = assert_only_refusal(
        LOST_WRITE,
        "use system.collections.list\nclass Rows implements Indexed<[int]>\n    fn length() int\n        return 1\n    fn element_at(index int) [int]\n        return List([3, index])\nfn main()\n    for row in Rows()\n        row.sort()\n",
        "row.sort()",
        "'row.sort()' writes the loop binding 'row', but the loop reads each element of 'Rows()' through 'element_at', so the write would be lost when the pass ends",
    );
    assert_eq!(diagnostic.help.as_deref(), Some(BY_INDEX));
}

#[test]
fn a_write_through_a_binding_an_iterator_hands_out_is_lost() {
    let diagnostic = assert_only_refusal(
        LOST_WRITE,
        "class Source implements Iterable<[int]>\n    public fn iterator() Iterator<[int]>\n        return Once()\nclass Once implements Iterator<[int]>\n    public fn next() [int]?\n        return None\nfn main()\n    let source = Source()\n    for row in source\n        row.sort()\n",
        "row.sort()",
        "'row.sort()' writes the loop binding 'row', but the loop takes each element of 'source' from its iterator, so the write would be lost when the pass ends",
    );
    assert_eq!(diagnostic.help.as_deref(), Some(BY_INDEX));
}

#[test]
fn a_write_through_an_inner_binding_over_an_outer_loop_of_no_place_is_lost() {
    let diagnostic = assert_only_refusal(
        LOST_WRITE,
        "use system.collections.list\nfn make() [[[int]]]\n    return List([List([List([3, 1])])])\nfn main()\n    for plane in make()\n        for row in plane\n            row.sort()\n",
        "row.sort()",
        "'row.sort()' writes the loop binding 'row', but 'make()' is no place a write can reach, so the write would be lost when the pass ends",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("bind it to a 'var' first: 'var items = make()', then 'for plane in items'")
    );
}

#[test]
fn a_map_key_is_never_written_in_place() {
    assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    var m = {\"a\": 1}\n    for k, v in m\n        k = \"b\"\n",
        "k = \"b\"",
        "Cannot write 'k': the loop binding 'k' is a key of the map the loop walks, and a map finds each entry by the hash of its key, so a key is never written in place",
    );
}

#[test]
fn a_set_element_is_never_written_in_place() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    var s = {1, 2}\n    for x in s\n        x = 3\n",
        "x = 3",
        "Cannot write 'x': the loop binding 'x' is an element of the set the loop walks, and a set finds each element by its hash, so an element is never written in place",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("collect the new elements in a list, then remove the old ones and add the new ones after the loop")
    );
}

#[test]
fn an_assignment_through_a_binding_over_a_let_names_the_let_and_its_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn main()\n    let grid = List([List([3, 1])])\n    for row in grid\n        row[0] = 1\n",
        "row[0] = 1",
        "Cannot write 'row[0]': the loop binding 'row' is an element of 'grid', which is declared with 'let'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare 'grid' with 'var' ('var grid = …') so the loop writes its elements")
    );
}

#[test]
fn an_out_argument_through_a_binding_over_a_let_names_the_let() {
    assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn zero(x out int)\n    x = 0\nfn main()\n    let xs = List([1, 2])\n    for x in xs\n        zero(out x)\n",
        "zero(out x)",
        "Cannot write 'x': the loop binding 'x' is an element of 'xs', which is declared with 'let'",
    );
}

#[test]
fn an_assignment_through_a_binding_over_a_lent_parameter_names_the_out_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "use system.collections.list\nfn reset(rows [[int]])\n    for row in rows\n        row[0] = 0\nfn main()\n    reset(List([List([3, 1])]))\n",
        "row[0] = 0",
        "Cannot write 'row[0]': the loop binding 'row' is an element of 'rows', a parameter its caller lends",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare the parameter 'out' ('rows out [[int]]') so the loop writes its caller's value")
    );
}

#[test]
fn an_element_store_through_a_binding_over_a_var_writes_the_grid() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var grid = List([List([3, 1]), List([2, 0])])\n    for row in grid\n        row[0] = 1\n    println(f\"{grid[0][0]} {grid[0][1]} {grid[1][0]} {grid[1][1]}\")\n",
        "1 1 1 0",
    );
}

/// The loop over `es` below writes its elements through `e`; `CHANGE` is
/// the statement under test, written after that write.
fn written_loop(change: &str) -> String {
    format!(
        "use system.collections.list\nfn refill(xs out [[int]])\n    xs = List([List([0])])\nfn main()\n    var es = List([List([3, 1]), List([2, 0])])\n    for e in es\n        e.sort()\n        {change}\n    println(f\"{{es.length()}}\")\n"
    )
}

#[test]
fn changing_the_iterated_list_while_the_loop_writes_its_elements_is_refused() {
    for change in [
        "es.push(List([0]))",
        "es.remove_at(0)",
        "es = List([List([0])])",
        "refill(out es)",
    ] {
        let diagnostic = assert_only_refusal(
            CHANGED_WHILE_WRITTEN,
            &written_loop(change),
            change,
            "Cannot change 'es' while the loop over 'es' writes its elements through 'e'",
        );
        assert_eq!(diagnostic.help.as_deref(), Some(APPLY_AFTER), "{change}");
    }
}

#[test]
fn changing_a_row_that_may_be_the_iterated_one_is_refused() {
    assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nfn main()\n    var g = List([List([List([3, 1])])])\n    let j = 0\n    let k = 0\n    for e in g[k]\n        e.sort()\n        g[j].push(List([0]))\n",
        "g[j].push",
        "Cannot change 'g[j]' while the loop over 'g[k]' writes its elements through 'e'",
    );
}

#[test]
fn a_method_writing_the_receiver_whose_field_is_iterated_is_refused() {
    assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nclass Rows\n    var items [[int]]\n    fn add()\n        self.items.push(List([0]))\n    fn sort_all()\n        for row in self.items\n            row.sort()\n            self.add()\nfn main()\n    Rows(items: List([List([3, 1])])).sort_all()\n",
        "self.add()",
        "Cannot change 'self' while the loop over 'self.items' writes its elements through 'row'",
    );
}

#[test]
fn replacing_the_struct_whose_field_is_iterated_is_refused() {
    assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nstruct Bag\n    items [[int]]\nfn main()\n    var b = Bag(items: List([List([3, 1])]))\n    for row in b.items\n        row.sort()\n        b = Bag(items: List([List([0])]))\n",
        "b = Bag(items: List([List([0])]))",
        "Cannot change 'b' while the loop over 'b.items' writes its elements through 'row'",
    );
}

#[test]
fn writes_to_single_elements_beside_a_written_binding_are_accepted() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var es = List([List([3, 1]), List([2, 0])])\n    for e in es\n        e.sort()\n        es[0] = List([1])\n        es[1].sort()\n    println(f\"{es.length()} {es[0][0]} {es[0].length()} {es[1][0]} {es[1][1]}\")\n",
        "2 1 1 0 2",
    );
}

#[test]
fn a_body_that_only_reads_its_binding_may_change_the_list() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var es = List([List([3, 1]), List([2])])\n    for e in es\n        println(f\"walk {e[0]}\")\n        if e.length() > 1\n            es.push(List([0]))\n    println(f\"{es.length()} {es[2][0]}\")\n",
        "walk 3\nwalk 2\n3 0",
    );
}

#[test]
fn a_read_only_loop_growing_the_list_it_walks_walks_the_list_as_it_began() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([1, 2])])\n    for row in g\n        for c in row\n            row.push(c)\n    var h = List([List([5, 6])])\n    for c in h[0]\n        h[0].push(c)\n    println(f\"{g[0].length()} {h[0].length()} {h[0][2]} {h[0][3]}\")\n",
        "4 4 5 6",
    );
}

#[test]
fn a_read_only_loop_over_a_list_its_body_reverses_or_replaces_walks_it_as_it_began() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var g = List([List([1]), List([2]), List([3])])\n    for row in g\n        g.reverse()\n        println(f\"{row[0]}\")\n    println(f\"{g[0][0]}\")\n    var h = List([List([1]), List([2])])\n    for row in h\n        h = List([List([9])])\n        println(f\"{row[0]}\")\n    println(f\"{h.length()}\")\n",
        "1\n2\n3\n3\n1\n2\n1",
    );
}

#[test]
fn a_method_emptying_its_rows_through_a_loop_binding_changes_the_walked_row() {
    assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nclass Grid\n    var rows [[int]]\n    fn shrink()\n        for row in self.rows\n            row.clear()\nfn main()\n    var g = Grid(rows: List([List([1, 2, 3]), List([4, 5, 6])]))\n    for row in g.rows\n        for c in row\n            c += 1\n            g.shrink()\n    println(f\"{g.rows[0].length()}\")\n",
        "g.shrink()",
        "Cannot change 'g' while the loop over 'g.rows' writes its elements through 'row'",
    );
}

#[test]
fn a_bounded_parameters_writing_method_makes_its_loop_written() {
    assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\ntrait Bump\n    fn bump()\nclass Counter implements Bump\n    var count int\n    fn bump()\n        self.count = self.count + 1\nfn bump_all<T implements Bump>(xs out [T], extra T)\n    for x in xs\n        x.bump()\n        xs.push(extra)\nfn main()\n    var cs = List([Counter(count: 0)])\n    bump_all(out cs, Counter(count: 9))\n",
        "xs.push",
        "Cannot change 'xs' while the loop over 'xs' writes its elements through 'x'",
    );
}

#[test]
fn a_binding_shadowing_the_walked_list_is_another_list() {
    assert_runs_with_output(
        "use system.collections.list\nfn main()\n    var es = List([List([3, 1])])\n    for e in es\n        e.sort()\n        if true\n            var es = List([1])\n            es.push(2)\n            println(f\"{es.length()}\")\n    println(f\"{es[0][0]} {es.length()}\")\n",
        "1 1",
    );
}

/// A write in the body of a loop over a parameter names the parameter,
/// whatever a block after the loop declares under its name.
#[test]
fn changing_a_walked_out_parameter_a_later_block_shadows_is_refused() {
    let diagnostic = assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nfn f(es out [[int]]) int\n    for e in es\n        e.sort()\n        es.push(List([0]))\n    if true\n        let es = List([List([9])])\n        return es.length()\n    return es.length()\nfn main()\n    var g = List([List([3, 1])])\n    println(f\"{f(out g)}\")\n",
        "es.push(List([0]))",
        "Cannot change 'es' while the loop over 'es' writes its elements through 'e'",
    );
    assert_eq!(diagnostic.help.as_deref(), Some(APPLY_AFTER));
}

/// The same for a lent parameter, which a `let` of the body's own scope may
/// redeclare after the loop: each write in the loop is one of the parameter.
#[test]
fn writing_a_walked_lent_parameter_a_later_let_redeclares_is_refused() {
    for (write, written) in [
        (
            "e.sort()",
            "'sort' writes 'e', a place in 'es', a parameter",
        ),
        ("es.push(List([0]))", "'push' writes 'es', a parameter"),
    ] {
        assert_only_refusal(
            "MER_TYP_042",
            &format!("use system.collections.list\nfn f(es [[int]]) int\n    for e in es\n        {write}\n    let es = List([List([9])])\n    es.push(List([1]))\n    return es.length()\nfn main()\n    println(f\"{{f(List([List([3, 1])]))}}\")\n"),
            write,
            &format!("{written} its caller lends: only a parameter declared 'out' is written for the caller"),
        );
    }
}

/// A function body's top level is its parameters' scope, and a `let` may
/// redeclare a lent parameter there: a loop over the name then walks the
/// `let`, and a write to the name in its body changes the `let`.
#[test]
fn changing_a_walked_let_that_redeclares_a_parameter_is_refused() {
    let diagnostic = assert_only_refusal(
        CHANGED_WHILE_WRITTEN,
        "use system.collections.list\nfn f(es [[int]]) int\n    let es = List([List([9, 4]), List([2, 1])])\n    for e in es\n        e.sort()\n        es.push(List([0]))\n    return es.length()\nfn main()\n    println(f\"{f(List([List([3, 1])]))}\")\n",
        "es.push(List([0]))",
        "Cannot change 'es' while the loop over 'es' writes its elements through 'e'",
    );
    assert_eq!(diagnostic.help.as_deref(), Some(APPLY_AFTER));
}

/// A loop over a lent parameter reads the caller's elements, and a loop over
/// the `let` redeclaring it writes that list's own.
#[test]
fn loops_over_a_parameter_and_the_let_redeclaring_it_walk_their_own_lists() {
    assert_runs_with_output(
        "use system.collections.list\nfn f(es [[int]]) int\n    for e in es\n        println(f\"{e[0]} {e[1]}\")\n    let es = List([List([9, 4]), List([2, 1])])\n    es.push(List([0]))\n    for e in es\n        e.sort()\n        println(f\"{e[0]}\")\n    return es.length()\nfn main()\n    let g = List([List([3, 1])])\n    println(f\"{f(g)} {g[0][0]}\")\n",
        "3 1\n4\n1\n0\n3 3",
    );
}
