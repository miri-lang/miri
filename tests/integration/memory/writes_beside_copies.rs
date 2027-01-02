// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A write into a collection inside a value with no block of its own — a
//! struct, an optional of one, an optional member, an element of a list —
//! while a copy of that value is held elsewhere. The copy counts each
//! collection a second time, so the write makes the collection its own first
//! and the copy keeps what it held.
//!
//! An element handed to an `out` parameter is stored back after the call, so
//! what was made the writer's own before the call still is after it: the
//! function called is handed nothing that reaches the collection.

use super::super::utils::*;

const WORLD: &str = r#"
use system.io
use system.collections.list

struct World
    grid List<int>
    name String

fn grow(grid out List<int>, by int)
    grid.push(by)

fn rename(name out String, tail String)
    name = name + tail

fn bump(count out int, step int)
    count += step

fn world() World: World(grid: List([1, 2]), name: "a" + "b")
"#;

const CELLS: &str = r#"
use system.io
use system.collections.list

struct Cell
    count int
    tags List<int>

struct Board
    id int
    cells List<Cell>

fn bump(count out int, step int)
    count += step

fn refill(cell out Cell, tag int)
    cell.count += 1
    cell.tags.push(tag)

fn board() Board
    return Board(id: 1, cells: List([Cell(count: 1, tags: List([5])), Cell(count: 2, tags: List([6]))]))
"#;

fn with_world(program: &str) -> String {
    format!("{WORLD}\n{program}")
}

fn with_cells(program: &str) -> String {
    format!("{CELLS}\n{program}")
}

#[test]
fn every_member_of_a_copied_struct_is_handed_out_and_the_copy_keeps_its_own() {
    assert_heap_guard_output(
        &with_world(
            r#"
fn main()
    var world = world()
    let before = world
    grow(out world.grid, 4)
    rename(out world.name, "c")
    bump(out world.grid[0], world.grid[1])
    println(f"{world.grid[0]} {world.grid[2]} {world.name}")
    println(f"{before.grid.length()} {before.grid[0]} {before.name}")
"#,
        ),
        "3 4 abc\n2 1 ab",
    );
}

#[test]
fn an_element_handed_out_first_makes_the_list_of_a_copied_struct_its_own() {
    assert_heap_guard_output(
        &with_world(
            r#"
fn main()
    var world = world()
    let before = world
    bump(out world.grid[0], 4)
    bump(out world.grid[1], 4)
    println(f"{world.grid[0]} {world.grid[1]}")
    println(f"{before.grid[0]} {before.grid[1]}")
"#,
        ),
        "5 6\n1 2",
    );
}

/// The struct is copied again on every pass, so each pass has to make the
/// list its own after the copy it took.
#[test]
fn an_element_handed_out_in_a_loop_that_copies_the_struct_leaves_each_copy_alone() {
    assert_heap_guard_output(
        &with_world(
            r#"
fn main()
    var world = world()
    var seen = List<World>()
    for i in 0..3
        seen.push(world)
        bump(out world.grid[0], 10)
    println(f"{world.grid[0]}")
    println(f"{seen[0].grid[0]} {seen[1].grid[0]} {seen[2].grid[0]}")
"#,
        ),
        "31\n1 11 21",
    );
}

#[test]
fn an_element_inside_a_nested_struct_is_handed_out_beside_a_copy() {
    assert_heap_guard_output(
        &with_world(
            r#"
struct Save
    slot int
    world World

fn main()
    var save = Save(slot: 1, world: world())
    let before = save
    let inner = save.world
    bump(out save.world.grid[1], 4)
    println(f"{save.world.grid[1]} {before.world.grid[1]} {inner.grid[1]}")
"#,
        ),
        "6 2 2",
    );
}

#[test]
fn an_element_inside_an_optional_struct_is_handed_out_beside_a_copy() {
    assert_heap_guard_output(
        &with_world(
            r#"
fn first(held World?) int
    match held
        Some(w): w.grid[0]
        None: 0

fn main()
    var held = Some(world())
    let before = held
    match held
        Some(var w): bump(out w.grid[0], 4)
        None: println("none")
    println(f"{first(held)} {first(before)}")
"#,
        ),
        "5 1",
    );
}

#[test]
fn an_element_of_an_optional_list_member_is_handed_out_beside_a_copy() {
    assert_heap_guard_output(
        &with_world(
            r#"
struct Layer
    grid List<int>?
    id int

fn first(layer Layer) int
    match layer.grid
        Some(grid): grid[0]
        None: 0

fn main()
    var layer = Layer(grid: Some(List([1, 2])), id: 7)
    let before = layer
    match layer.grid
        Some(var grid): bump(out grid[0], 4)
        None: println("none")
    println(f"{first(layer)} {first(before)}")
"#,
        ),
        "5 1",
    );
}

#[test]
fn an_element_inside_a_struct_in_a_list_is_handed_out_beside_a_copy_of_the_list() {
    assert_heap_guard_output(
        &with_world(
            r#"
fn main()
    var worlds = List([world(), world()])
    let before = worlds
    let second = worlds[1]
    bump(out worlds[1].grid[0], 4)
    println(f"{worlds[1].grid[0]} {before[1].grid[0]} {second.grid[0]} {worlds[0].grid[0]}")
"#,
        ),
        "5 1 1 1",
    );
}

#[test]
fn a_struct_kept_by_a_closure_or_an_instance_keeps_its_list_when_the_original_is_written() {
    assert_heap_guard_output(
        &with_world(
            r#"
class Keeper
    public var held World

    fn init(held World)
        self.held = held

fn main()
    var world = world()
    let keeper = Keeper(world)
    let look = fn() int: world.grid[0]
    bump(out world.grid[0], 4)
    println(f"{world.grid[0]} {keeper.held.grid[0]} {look()}")
"#,
        ),
        "5 1 1",
    );
}

#[test]
fn a_field_and_a_list_of_an_element_are_handed_out_beside_a_copy() {
    assert_heap_guard_output(
        &with_cells(
            r#"
fn main()
    var board = board()
    let before = board
    refill(out board.cells[0], 9)
    bump(out board.cells[0].count, 10)
    bump(out board.cells[0].tags[0], 10)
    println(f"{board.cells[0].count} {board.cells[0].tags[0]} {board.cells[0].tags.length()}")
    println(f"{before.cells[0].count} {before.cells[0].tags[0]} {before.cells[0].tags.length()}")
"#,
        ),
        "12 15 2\n1 5 1",
    );
}

#[test]
fn elements_of_every_cell_are_handed_out_in_a_loop_beside_a_copy() {
    assert_heap_guard_output(
        &with_cells(
            r#"
fn main()
    var board = board()
    let before = board
    for i in 0..2
        bump(out board.cells[i].count, 3)
        bump(out board.cells[i].tags[0], 3)
    println(f"{board.cells[0].count} {board.cells[1].count} {board.cells[1].tags[0]}")
    println(f"{before.cells[0].count} {before.cells[1].count} {before.cells[1].tags[0]}")
"#,
        ),
        "4 5 9\n1 2 6",
    );
}
