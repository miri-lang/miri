// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn map_overwrite_existing_key() {
    assert_runs_with_output(
        r#"
use system.collections.map

var m = {"a": 1}
m["a"] = 99
let v = m["a"]
println(f"{v}")
println(f"{m.length()}")
"#,
        "99\n1",
    );
}

#[test]
fn map_many_entries() {
    assert_runs_with_output(
        r#"
use system.collections.map

let m = {"a": 1, "b": 2, "c": 3, "d": 4, "e": 5}
let a = m["a"]
let b = m["b"]
let c = m["c"]
let d = m["d"]
let e = m["e"]
println(f"{a} {b} {c} {d} {e}")
println(f"{m.length()}")
"#,
        "1 2 3 4 5\n5",
    );
}

#[test]
fn map_int_keys() {
    assert_runs_with_output(
        r#"

let m = {1: "one", 2: "two", 3: "three"}
println(m[1])
println(m[2])
println(m[3])
"#,
        "one\ntwo\nthree",
    );
}

#[test]
fn map_clear_and_reuse() {
    assert_runs_with_output(
        r#"
use system.collections.map

var m = {"a": 1, "b": 2}
m.clear()
m["c"] = 3
m["d"] = 4
println(f"{m.length()}")
let c_val = m["c"]
println(f"{c_val}")
"#,
        "2\n3",
    );
}

#[test]
fn map_large_scale_operations() {
    assert_runs_with_output(
        r#"
use system.collections.map

let m = Map<int, int>()
for i in 0..150
    m.set(i, i * 2)

println(f"{m.length()}")

for i in 0..150
    m.remove(i)

println(f"{m.length()}")
"#,
        "150\n0",
    );
}

#[test]
fn map_nested_maps_rc() {
    assert_runs_with_output(
        r#"
use system.collections.map

fn make_nested() Map<String, Map<String, int>>
    let inner = {"a": 1}
    let outer = {"b": inner}
    return outer

fn main()
    let nested = make_nested()
    let inner = nested["b"]
    let val = inner["a"]
    println(f"{val}")
"#,
        "1",
    );
}

#[test]
fn map_super_deeply_nested() {
    assert_runs_with_output(
        r#"
use system.collections.map

let m = {"a": {"b": {"c": {"d": 42}}}}
let v1 = m["a"]["b"]["c"]["d"]
println(f"{v1}")
"#,
        "42",
    );
}

#[test]
fn map_complex_struct_objects() {
    assert_runs_with_output(
        r#"
use system.collections.map

struct User
    age int

fn main()
    let alice = User(age: 30)
    let m = {"alice": alice}
    let retrieved = m["alice"]
    println(f"{retrieved.age}")
"#,
        "30",
    );
}

#[test]
fn map_array_as_value() {
    assert_runs_with_output(
        r#"
use system.collections.map
use system.collections.array

let arr = [1, 2, 3]
let m = {"nums": arr}
let retrieved = m["nums"]
let val = retrieved[1]
println(f"{val}")
"#,
        "2",
    );
}

#[test]
fn map_complex_object_keys() {
    assert_runs_with_output(
        r#"
use system.collections.map

let p = (10, 20)
let m = {p: "here"}
let val = m[p]
println(val)
"#,
        "here",
    );
}

/// A tuple key survives every path that discards a key — overwriting an entry,
/// removing one, and clearing the map — each of which releases the key the map
/// was holding.
#[test]
fn map_tuple_keys_survive_overwrite_remove_and_clear() {
    assert_runs_with_output(
        r#"
use system.collections.map

let a = (1, 2)
let b = (3, 4)
var m = {a: "one"}
m.set(b, "two")
m.set(a, "uno")
println(m[a])
println(f"{m.length()}")
m.remove(b)
println(f"{m.length()}")
m.clear()
println(f"{m.length()}")
"#,
        "uno\n2\n1\n0",
    );
}

/// Removing an entry releases a tuple value the same as it releases a tuple
/// key: the value slot's callback is what frees it, since the map dropped its
/// reference without the map itself being dropped.
#[test]
fn map_tuple_value_released_when_its_entry_is_removed() {
    assert_runs_with_output(
        r#"
use system.collections.map

let p = (1, 2)
var m = {"k": p}
let stored = m["k"]
println(f"{stored.0}")
m.remove("k")
println(f"{m.length()}")
"#,
        "1\n0",
    );
}

/// A key the map hands back stays alive for as long as the binding that took
/// it, and the map keeps its own: reading a key out and cloning the map both
/// leave the entry and the original key usable. One entry only — a map's
/// iteration order follows its hash table, not insertion.
#[test]
fn map_object_key_handed_out_outlives_the_read() {
    assert_runs_with_output(
        r#"
use system.collections.map

class Point implements Equatable, Hashable
    public var x int
    public fn init(x int): self.x = x

let p = Point(7)
let m = {p: "one"}
var first = Point(0)
for key in m
    first = key
println(f"{first.x}")
let copy = m.clone()
println(f"{copy.length()}")
println(m[p])
println(f"{p.x}")
"#,
        "7\n1\none\n7",
    );
}
