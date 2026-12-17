// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Entries read off a map the index expression itself builds: a call's
//! result, a literal, a field or an element of one. Nothing names the map, so
//! the read releases it, and a counted entry stays readable until then.

use super::super::utils::{assert_heap_guard_output, assert_runtime_error};

const MAPS: &str = r#"
use system.io
use system.collections.list

class Named
    public var name String
    fn init(name String)
        self.name = name

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

class Holder
    public var words {String: String}
    fn init(n int)
        self.words = words(n)
    public fn all() {String: String}
        return self.words

fn numbers(n int) {String: int}
    return {"a": n, "b": 5}

fn words(n int) {String: String}
    return {"a": f"v{n}", "b": f"w{n}"}

fn names(n int) {String: Named}
    return {"a": Named(f"n{n}")}

fn nested(n int) {String: {String: String}}
    return {"x": words(n)}

fn handles(n int) {String: Handle}
    return {"a": Handle(n)}
"#;

/// The program of `body` beside the functions building maps, run under the
/// heap guard, printing `expected`.
fn assert_maps(body: &str, expected: &str) {
    assert_heap_guard_output(&format!("{MAPS}\n{body}"), expected);
}

#[test]
fn a_number_read_off_a_returned_map_releases_the_map() {
    assert_maps(
        r#"fn main()
    let bound = numbers(1)["a"]
    println(f"{bound} {numbers(2)['b']}")
"#,
        "1 5",
    );
}

#[test]
fn a_number_read_off_a_map_literal_releases_the_map() {
    assert_maps(
        r#"fn main()
    let bound = {"a": 1, "b": 2}["b"]
    println(f"{bound}")
"#,
        "2",
    );
}

#[test]
fn a_string_read_off_a_returned_map_outlives_the_map() {
    assert_maps(
        r#"fn main()
    let bound = words(1)["a"]
    println(words(2)["b"])
    println(f"{bound} {words(3)['a']}")
"#,
        "w2\nv1 v3",
    );
}

#[test]
fn a_string_read_off_a_map_literal_outlives_the_map() {
    assert_maps(
        r#"fn key(n int) String
    return f"k{n}"

fn main()
    let bound = {key(1): key(10), key(2): key(20)}[key(2)]
    println(bound)
"#,
        "k20",
    );
}

#[test]
fn a_field_of_an_entry_is_read_before_the_map_is_released() {
    assert_maps(
        r#"fn main()
    println(names(1)["a"].name)
    let entry = names(2)["a"]
    let name = names(3)["a"].name
    println(f"{entry.name} {name}")
"#,
        "n1\nn2 n3",
    );
}

#[test]
fn a_map_read_off_a_returned_map_is_indexed_in_turn() {
    assert_maps(
        r#"fn main()
    println(nested(1)["x"]["b"])
    let inner = nested(2)["x"]
    println(inner["a"])
"#,
        "w1\nv2",
    );
}

#[test]
fn a_map_held_by_a_temporary_object_is_released_with_it() {
    assert_maps(
        r#"fn main()
    println(Holder(1).words["a"])
    println(Holder(2).all()["b"])
    let holder = Holder(3)
    println(holder.words["a"] + holder.all()["b"])
"#,
        "v1\nw2\nv3w3",
    );
}

#[test]
fn a_map_indexed_in_a_loop_is_released_on_every_pass() {
    assert_maps(
        r#"fn main()
    var i = 0
    while numbers(i)["a"] < 2
        i = i + 1
    while words(i)["a"] != "v4"
        i = i + 1
    for k in 0..2: println(words(k)["a"])
    println(f"done {i}")
"#,
        "v0\nv1\ndone 4",
    );
}

#[test]
fn a_map_only_some_passes_index_is_released_once() {
    assert_maps(
        r#"fn main()
    for k in 0..3
        let chosen = words(k)["a"] if k == 0 else "none"
        let both = k < 1 and words(k)["b"] == "w0"
        println(f"{chosen} {both}")
"#,
        "v0 true\nnone false\nnone false",
    );
}

#[test]
fn an_entry_returned_from_a_function_outlives_the_map() {
    assert_maps(
        r#"fn number(n int) int
    return numbers(n)["a"]

fn word(n int) String
    if n > 0
        return words(n)["b"]
    words(n)["a"]

fn main()
    let closure = fn(n int) String: words(n)["a"]
    println(f"{number(2)} {word(1)} {word(0)} {closure(7)}")
"#,
        "2 w1 v0 v7",
    );
}

#[test]
fn an_entry_stored_elsewhere_outlives_the_map() {
    assert_maps(
        r#"fn main()
    var word = words(1)["a"]
    word = words(2)["a"]
    let list = [words(3)["a"], words(4)["b"]]
    let pair = (words(5)["a"], 1)
    let named = Named(words(6)["a"])
    println(f"{word} {list[0]}{list[1]} {pair.0} {named.name}")
"#,
        "v2 v3w4 v5 v6",
    );
}

#[test]
fn an_entry_nothing_reads_releases_the_map() {
    assert_maps(
        r#"fn main()
    numbers(1)["a"]
    words(1)["a"]
    println("done")
"#,
        "done",
    );
}

#[test]
fn a_conditional_map_releases_only_the_map_it_built() {
    assert_maps(
        r#"fn main()
    let bound = words(9)
    for i in 0..2
        println((bound if i == 0 else words(i))["a"])
    println(bound["b"])
"#,
        "v9\nv1\nw9",
    );
}

#[test]
fn a_map_read_off_a_returned_tuple_or_list_is_released_with_it() {
    assert_maps(
        r#"fn both(n int) ({String: String}, int)
    return (words(n), n)

fn several(n int) [{String: String}]
    return List([words(n), words(n + 1)])

fn main()
    let first = both(1).0["a"]
    let second = several(2)[1]["b"]
    println(f"{first} {second}")
"#,
        "v1 w3",
    );
}

#[test]
fn a_resource_lent_off_a_returned_map_is_not_released_by_the_callee() {
    assert_maps(
        r#"fn look(handle Handle) int
    return handle.id

fn main()
    for i in 1..3
        println(f"{look(handles(i)['a'])}")
    println("done")
"#,
        "1\nclosed 1\n2\nclosed 2\ndone",
    );
}

#[test]
fn a_generic_function_releases_the_map_it_indexes() {
    assert_maps(
        r#"fn second<V>(values {String: V}, other V) V
    return {"a": other, "b": values["b"]}["b"]

fn main()
    println(second(words(1), "z"))
    println(f"{second(numbers(1), 0)}")
"#,
        "w1\n5",
    );
}

#[test]
fn a_resource_read_off_a_returned_map_runs_its_hook_once() {
    assert_maps(
        r#"fn main()
    for i in 1..3
        println(f"{handles(i)['a'].id}")
    println("done")
"#,
        "1\nclosed 1\n2\nclosed 2\ndone",
    );
}

#[test]
fn a_key_a_returned_map_does_not_hold_stops_the_program() {
    assert_runtime_error(
        &format!("{MAPS}\nfn main()\n    println(words(1)[\"zz\"])\n"),
        "map key not found",
    );
}
