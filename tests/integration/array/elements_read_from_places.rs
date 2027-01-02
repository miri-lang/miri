// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An array or list literal whose elements are read out of a place — a field,
//! an element, a payload — holds them as one built from whole variables does:
//! it orders them by their own type, counts what each holds, and releases it.

use super::super::utils::*;

const APP: &str = r#"
use system.io
use system.collections.array
use system.collections.list

struct World
    grid List<int>
    name String

class App
    public var world World

    fn init(world World)
        self.world = world

    public fn step()
        self.world.grid[0] = 9

fn app() App: App(World(grid: List([1, 2]), name: "a" + "b"))
"#;

fn with_app(program: &str) -> String {
    format!("{APP}\n{program}")
}

#[test]
fn an_array_of_float_fields_sorts_them_as_floats() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.array

struct Point
    x float
    y float
    z float

fn main()
    let p = Point(x: -1.0, y: -3.0, z: 2.0)
    var sorted = [p.x, p.y, p.z]
    sorted.sort()
    println(f"{sorted[0]} {sorted[1]} {sorted[2]}")
"#,
        "-3.0 -1.0 2.0",
    );
}

#[test]
fn an_array_of_unsigned_elements_of_a_list_sorts_them_unsigned() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.array
use system.collections.list

fn main()
    let high u64 = 18446744073709551615
    let xs = List([high, 1 as u64])
    var sorted = [xs[0], xs[1]]
    sorted.sort()
    println(f"{sorted[0]} {sorted[1]}")
"#,
        "1 18446744073709551615",
    );
}

#[test]
fn an_array_of_string_fields_sorts_them_by_their_text() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.array

class User
    public var name String

    fn init(name String)
        self.name = name

fn main()
    let first = User("b" + "c")
    let second = User("a" + "c")
    var names = [first.name, second.name]
    names.sort()
    println(f"{names[0]} {names[1]} {first.name}")
"#,
        "ac bc bc",
    );
}

#[test]
fn a_list_built_from_a_struct_in_a_field_counts_what_the_struct_holds() {
    assert_heap_guard_output(
        &with_app(
            r#"
fn main()
    let app = app()
    let kept = List([app.world, app.world])
    app.step()
    println(f"{kept[0].grid[0]} {kept[1].name} {app.world.grid[0]} {app.world.name}")
"#,
        ),
        "1 ab 9 ab",
    );
}

#[test]
fn a_list_built_from_an_element_of_a_list_counts_what_the_element_holds() {
    assert_heap_guard_output(
        &with_app(
            r#"
fn main()
    var worlds = List([World(grid: List([1]), name: "a" + "b")])
    let kept = List([worlds[0]])
    worlds[0].grid.push(7)
    worlds[0].grid[0] = 5
    println(f"{kept[0].grid.length()} {kept[0].grid[0]} {worlds[0].grid[0]} {kept[0].name}")
"#,
        ),
        "1 1 5 ab",
    );
}

#[test]
fn a_list_built_from_a_tuple_in_a_field_counts_what_the_tuple_holds() {
    assert_heap_guard_output(
        r#"
use system.io
use system.collections.list

class Entry
    public var pair (List<int>, int)

    fn init(pair (List<int>, int))
        self.pair = pair

fn main()
    let entry = Entry((List([1, 2]), 7))
    let kept = List([entry.pair])
    entry.pair.0.push(3)
    println(f"{kept[0].0.length()} {kept[0].1} {entry.pair.0.length()}")
"#,
        "2 7 3",
    );
}

#[test]
fn a_copied_array_built_from_a_field_keeps_its_elements_apart() {
    assert_heap_guard_output(
        &with_app(
            r#"
fn main()
    let app = app()
    var worlds = [app.world, app.world]
    let before = worlds
    let copied = worlds.clone()
    worlds[0].grid[0] = 5
    println(f"{worlds[0].grid[0]} {worlds[1].grid[0]} {before[0].grid[0]} {copied[0].grid[0]}")
    println(f"{app.world.grid[0]} {copied[1].name}")
"#,
        ),
        "5 1 1 1\n1 ab",
    );
}
