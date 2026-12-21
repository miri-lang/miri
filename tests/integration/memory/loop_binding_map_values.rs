// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value binding of a loop over a map is the entry under the key the
//! loop is at: after `for k, v in m: v.push(2)` every list `m` holds ends in
//! 2, `v += 1` increments every value and `v.x = 9` stores into each. An
//! assignment lands when the walked map starts at a binding a write may go
//! through — a `var`, an `out` parameter, a method's receiver — and is
//! refused over a `let` or a parameter its caller lends, as for a list. A key is never written, a call cannot take the entry `out`, and
//! a store that may add a key to the walked map is refused while the loop
//! writes its values. The loop walks the map itself, never a copy of it: a
//! copy taken inside the loop keeps the values it held. A loop nested
//! through the value binding, `for x in v`, writes `m[k][i]` the same way.

use crate::integration::utils::{
    assert_only_refusal, assert_refused_at, assert_runs_verified_with_output,
};

const IMMUTABILITY: &str = "MER_TYP_042";
const OUT_ENTRY: &str = "MER_TYP_054";
const ITERATED_PLACE_CHANGED: &str = "MER_TYP_100";

/// A program running `statement`, written through the value binding `v` of
/// a loop over `m`, once over a `var`, once over an `out` parameter and once
/// over a field of a method's receiver, then printing what `show` makes of
/// each result. `m` starts as `initial`, of type `ty`.
fn over_every_root(ty: &str, initial: &str, statement: &str, show: &str) -> String {
    format!(
        "use system.collections.list\nstruct P\n    x int\nclass Holder\n    var m {ty}\n    fn write_all()\n        for k, v in self.m\n            {statement}\nfn write_out(m out {ty})\n    for k, v in m\n        {statement}\nfn show(m {ty}) String\n    return {show}\nfn main()\n    var m = {initial}\n    for k, v in m\n        {statement}\n    var n = {initial}\n    write_out(n)\n    var h = Holder(m: {initial})\n    h.write_all()\n    println(f\"{{show(m)}} | {{show(n)}} | {{show(h.m)}}\")\n"
    )
}

#[test]
fn a_writing_method_on_the_value_binding_writes_every_entry() {
    let code = over_every_root(
        "{String: [int]}",
        "{\"a\": List([1]), \"b\": List([3])}",
        "v.push(k.length() + 1)",
        "f\"{m['a'].length()} {m['a'][1]} {m['b'][1]}\"",
    );
    assert_runs_verified_with_output(&code, "2 2 2 | 2 2 2 | 2 2 2");
}

#[test]
fn assigning_the_value_binding_writes_every_entry() {
    let code = over_every_root(
        "{String: int}",
        "{\"a\": 1, \"b\": 3}",
        "v = 7",
        "f\"{m['a']} {m['b']}\"",
    );
    assert_runs_verified_with_output(&code, "7 7 | 7 7 | 7 7");
}

#[test]
fn a_compound_assignment_to_the_value_binding_updates_every_entry() {
    let code = over_every_root(
        "{String: int}",
        "{\"a\": 1, \"b\": 3}",
        "v += 10",
        "f\"{m['a']} {m['b']}\"",
    );
    assert_runs_verified_with_output(&code, "11 13 | 11 13 | 11 13");
}

#[test]
fn a_field_store_through_the_value_binding_writes_the_entry() {
    let code = over_every_root(
        "{String: P}",
        "{\"a\": P(x: 1), \"b\": P(x: 2)}",
        "v.x = v.x * 10",
        "f\"{m['a'].x} {m['b'].x}\"",
    );
    assert_runs_verified_with_output(&code, "10 20 | 10 20 | 10 20");
}

#[test]
fn a_writing_method_over_a_let_map_writes_its_entries() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    let m = {\"a\": List([1])}\n    for k, v in m\n        v.push(2)\n    println(f\"{m['a'].length()}\")\n",
        "2",
    );
}

#[test]
fn a_copy_taken_inside_the_loop_keeps_its_values_and_every_entry_is_walked_once() {
    assert_runs_verified_with_output(
        "use system.collections.list\nfn main()\n    var m = {\"a\": List([1]), \"b\": List([2]), \"c\": List([3]), \"d\": List([4])}\n    var keys = List<String>()\n    for k, v in m\n        let snap = m\n        v.push(9)\n        keys.push(k)\n        println(f\"{snap[k].length()} {m[k].length()}\")\n    keys.sort()\n    println(f\"{keys.length()} {keys[0]}{keys[1]}{keys[2]}{keys[3]}\")\n",
        "1 2\n1 2\n1 2\n1 2\n4 abcd",
    );
}

#[test]
fn a_write_to_a_map_another_name_shares_leaves_that_name_its_values() {
    assert_runs_verified_with_output(
        "fn main()\n    var m = {\"a\": 1, \"b\": 2}\n    let before = m\n    for k, v in m\n        v *= 3\n    println(f\"{before['a']} {before['b']} {m['a']} {m['b']}\")\n",
        "1 2 3 6",
    );
}

#[test]
fn a_loop_over_an_empty_map_runs_no_pass() {
    assert_runs_verified_with_output(
        "use system.collections.map\nfn main()\n    var m = Map<String, int>()\n    var passes = 0\n    for k, v in m\n        v = 1\n        passes += 1\n    println(f\"{passes} {m.length()}\")\n",
        "0 0",
    );
}

#[test]
fn writes_before_a_continue_and_a_break_land() {
    assert_runs_verified_with_output(
        "fn main()\n    var m = {\"a\": 1, \"b\": 2, \"c\": 3}\n    var seen = 0\n    for k, v in m\n        v = 0\n        seen += 1\n        if seen < 3\n            continue\n        break\n    println(f\"{m['a'] + m['b'] + m['c']} {seen}\")\n",
        "0 3",
    );
}

#[test]
fn the_value_binding_walks_no_copy_of_a_map_it_alone_holds() {
    let stats = super::rc_stats::rc_stats(
        "use system.collections.list\nfn main()\n    var m = {\"a\": List([1]), \"b\": List([2]), \"c\": List([3])}\n    for k, v in m\n        v.push(2)\n    println(f\"{m['a'].length()}\")\n",
        &[],
    );
    assert!(stats.contains("cow_copy=0"), "{stats}");
}

#[test]
fn the_value_binding_counts_no_more_than_the_keyed_spelling() {
    let head = "use system.collections.list\nfn main()\n    var m = {\"a\": List([1]), \"b\": List([2]), \"c\": List([3])}\n";
    let tail = "    println(f\"{m['a'].length()}\")\n";
    let by_binding = format!("{head}    for k, v in m\n        v.push(2)\n{tail}");
    let by_key = format!("{head}    for k in m\n        m[k].push(2)\n{tail}");
    let counts = |code: &str| {
        let stats = super::rc_stats::rc_stats(code, &[]);
        let count = |name: &str| -> u64 {
            (stats.split_whitespace())
                .find_map(|part| part.strip_prefix(&format!("{name}=")))
                .and_then(|value| value.parse().ok())
                .unwrap_or_else(|| panic!("no {name} in {stats}"))
        };
        (count("dup"), count("drop"))
    };
    let (binding, key) = (counts(&by_binding), counts(&by_key));
    assert!(
        binding.0 <= key.0 && binding.1 <= key.1,
        "by binding {binding:?}, by key {key:?}"
    );
}

#[test]
fn assigning_a_value_binding_over_a_let_map_is_refused_with_the_var_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    let m = {\"a\": 1}\n    for k, v in m\n        v = 5\n    println(f\"{m['a']}\")\n",
        "v = 5",
        "Cannot write 'v': the loop binding 'v' is an entry of 'm', which is declared with 'let'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare 'm' with 'var' ('var m = …') so the loop writes its elements")
    );
}

#[test]
fn assigning_a_value_binding_over_a_lent_map_is_refused_with_the_out_repair() {
    assert_only_refusal(
        IMMUTABILITY,
        "fn bump(m {String: int})\n    for k, v in m\n        v += 1\nfn main()\n    bump({\"a\": 1})\n",
        "v += 1",
        "Cannot write 'v': the loop binding 'v' is an entry of 'm', a parameter its caller lends",
    );
}

#[test]
fn handing_the_value_binding_to_an_out_parameter_is_refused_as_an_entry() {
    let diagnostic = assert_refused_at(
        "fn bump(x out int)\n    x = x + 1\nfn main()\n    var m = {\"a\": 1}\n    for k, v in m\n        bump(v)\n    println(f\"{m['a']}\")\n",
        OUT_ENTRY,
        "bump(v)",
    );
    assert!(
        diagnostic.message.contains("an entry of the map 'm'"),
        "{diagnostic:#?}"
    );
}

#[test]
fn storing_under_a_key_of_the_walked_map_is_refused_while_the_loop_writes_its_values() {
    assert_refused_at(
        "use system.collections.list\nfn main()\n    var m = {\"a\": List([1])}\n    for k, v in m\n        v.push(2)\n        m[\"z\"] = List([0])\n    println(f\"{m.length()}\")\n",
        ITERATED_PLACE_CHANGED,
        "m[\"z\"]",
    );
}

#[test]
fn a_loop_nested_through_the_value_binding_writes_the_entry() {
    let code = over_every_root(
        "{String: [[int]]}",
        "{\"a\": List([List([1])]), \"b\": List([List([3])])}",
        "for x in v: x.push(9)",
        "f\"{m['a'][0].length()} {m['a'][0][1]} {m['b'][0][1]}\"",
    );
    assert_runs_verified_with_output(&code, "2 9 9 | 2 9 9 | 2 9 9");
}

#[test]
fn assigning_a_binding_nested_through_the_value_binding_writes_the_entry() {
    let code = over_every_root(
        "{String: [int]}",
        "{\"a\": List([1, 2]), \"b\": List([3])}",
        "for x in v: x = x * 10",
        "f\"{m['a'][0]} {m['a'][1]} {m['b'][0]}\"",
    );
    assert_runs_verified_with_output(&code, "10 20 30 | 10 20 30 | 10 20 30");
}

#[test]
fn a_compound_assignment_nested_through_the_value_binding_updates_the_entry() {
    let code = over_every_root(
        "{String: [int]}",
        "{\"a\": List([1, 2]), \"b\": List([3])}",
        "for x in v: x += 1",
        "f\"{m['a'][0]} {m['a'][1]} {m['b'][0]}\"",
    );
    assert_runs_verified_with_output(&code, "2 3 4 | 2 3 4 | 2 3 4");
}

#[test]
fn a_loop_over_a_field_of_the_value_binding_writes_the_entry() {
    let code = over_every_root(
        "{String: Q}",
        "{\"a\": Q(xs: List([1, 2])), \"b\": Q(xs: List([3]))}",
        "for x in v.xs: x = 7",
        "f\"{m['a'].xs[0]} {m['a'].xs[1]} {m['b'].xs[0]}\"",
    )
    .replace("struct P\n", "struct Q\n    xs [int]\nstruct P\n");
    assert_runs_verified_with_output(&code, "7 7 7 | 7 7 7 | 7 7 7");
}

#[test]
fn a_map_nested_in_the_value_binding_writes_its_entries() {
    let code = over_every_root(
        "{String: {String: int}}",
        "{\"a\": {\"x\": 1, \"y\": 2}}",
        "for j, w in v: w += 10",
        "f\"{m['a']['x']} {m['a']['y']}\"",
    );
    assert_runs_verified_with_output(&code, "11 12 | 11 12 | 11 12");
}

#[test]
fn a_nested_binding_over_a_let_map_is_refused_with_the_var_repair() {
    let diagnostic = assert_only_refusal(
        IMMUTABILITY,
        "fn main()\n    let m = {\"a\": [1]}\n    for k, v in m\n        for x in v\n            x = 5\n    println(f\"{m['a'][0]}\")\n",
        "x = 5",
        "Cannot write 'x': the loop binding 'x' is an element of 'm', which is declared with 'let'",
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare 'm' with 'var' ('var m = …') so the loop writes its elements")
    );
}

#[test]
fn handing_a_binding_nested_through_the_value_binding_to_an_out_parameter_is_refused() {
    let diagnostic = assert_refused_at(
        "fn bump(x out int)\n    x = x + 1\nfn main()\n    var m = {\"a\": [1]}\n    for k, v in m\n        for x in v\n            bump(x)\n    println(f\"{m['a'][0]}\")\n",
        OUT_ENTRY,
        "bump(x)",
    );
    assert!(
        diagnostic
            .message
            .contains("a place in an entry of the map 'm'"),
        "{diagnostic:#?}"
    );
}

#[test]
fn growing_the_list_a_nested_loop_walks_through_the_value_binding_is_refused() {
    assert_refused_at(
        "use system.collections.list\nfn main()\n    var m = {\"a\": List([1])}\n    for k, v in m\n        for x in v\n            x = 2\n            v.push(3)\n    println(f\"{m['a'][0]}\")\n",
        ITERATED_PLACE_CHANGED,
        "v.push(3)",
    );
}

#[test]
fn a_loop_nested_through_the_value_binding_walks_no_copy_of_a_map_it_alone_holds() {
    let stats = super::rc_stats::rc_stats(
        "use system.collections.list\nfn main()\n    var m = {\"a\": List([1, 2]), \"b\": List([3])}\n    for k, v in m\n        for x in v\n            x += 1\n    println(f\"{m['a'][0]}\")\n",
        &[],
    );
    assert!(stats.contains("cow_copy=0"), "{stats}");
}
