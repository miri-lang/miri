// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method whose body only returns what a runtime getter lends out of its
//! receiver hands that borrow on: the collection keeps owning the entry, the
//! call takes no reference of its own, and a resource entry keeps its one
//! holder while it is read. `Set` and `Map` read their entries so inside
//! `hash`, `equals`, `filter`, `map` and `reduce`, which are what these
//! programs call. A binding that keeps what it read takes a reference of its
//! own, so the value outlives the entry it was read from.

use super::super::utils::*;

const RESOURCE: &str = r#"use system.collections.map
use system.collections.set

class K implements Hashable
    var n int
    fn init(n int)
        self.n = n
    fn drop(self)
        println(f"drop {self.n}")
    public fn equals(other K) bool: self.n == other.n
    public fn hash() int: self.n
"#;

fn with_resource(body: &str) -> String {
    format!("{RESOURCE}\n{body}")
}

#[test]
fn hashing_a_map_reads_a_resource_value_without_a_second_holder() {
    let code = with_resource(
        r#"
fn main()
    var m = Map<String, K>()
    m.set("abc", K(3))
    println(f"{m.hash() == m.hash()}")
    println("read")
"#,
    );
    assert_heap_guard_output(&code, "true\nread\ndrop 3");
}

#[test]
fn comparing_sets_reads_a_resource_element_without_a_second_holder() {
    let code = with_resource(
        r#"
fn main()
    var s = Set<K>()
    s.add(K(5))
    var t = Set<K>()
    t.add(K(6))
    println(f"{s == s} {s == t} {s.hash() == t.hash()}")
    println("read")
"#,
    );
    assert_heap_guard_output(&code, "true false false\nread\ndrop 6\ndrop 5");
}

#[test]
fn a_map_built_for_the_read_lives_until_its_entries_are_read() {
    let code = with_resource(
        r#"
fn build() {String: K}
    var m = Map<String, K>()
    m.set("a", K(1))
    return m

fn main()
    println(f"{build().hash() != 0}")
    println("read")
"#,
    );
    assert_heap_guard_output(&code, "drop 1\ntrue\nread");
}

#[test]
fn hashing_a_set_of_maps_reads_each_inner_map_without_a_second_holder() {
    let code = with_resource(
        r#"
fn main()
    var inner = Map<String, K>()
    inner.set("a", K(7))
    var outer = Set<{String: K}>()
    outer.add(inner)
    println(f"{outer.hash() == outer.hash()} {outer.length()}")
"#,
    );
    assert_heap_guard_output(&code, "true 1\ndrop 7");
}

#[test]
fn a_key_kept_from_a_map_outlives_the_entry_it_was_read_from() {
    assert_heap_guard_output(
        r#"
use system.collections.map

fn main()
    var m = Map<String, String>()
    m.set("k" + "1", "v" + "1")
    var key = ""
    var value = ""
    for k, v in m
        key = k
        value = v
    m.clear()
    println(f"{key} {value} {m.length()}")
"#,
        "k1 v1 0",
    );
}

#[test]
fn library_methods_reading_counted_entries_copy_what_they_keep() {
    assert_heap_guard_output(
        r#"
use system.collections.map
use system.collections.set

fn main()
    var m = Map<String, String>()
    m.set("a" + "b", "x" + "y")
    m.set("c" + "d", "z" + "w")
    let doubled = m.map(fn(k String, v String) String: v + v)
    m.clear()
    let kept = doubled.filter(fn(k String, v String) bool: k == "ab")
    let joined = doubled.reduce("", fn(acc String, k String, v String) String: acc + k + v)
    var s = Set<String>()
    s.add("p" + "q")
    let marked = s.map(fn(e String) String: e + "!")
    s.clear()
    let copy = doubled.clone()
    let ab = kept.get("ab") ?? "none"
    println(f"{kept.length()} {ab} {joined.length()} {marked.contains('pq!')} {copy == doubled}")
"#,
        "1 xyxy 12 true true",
    );
}
