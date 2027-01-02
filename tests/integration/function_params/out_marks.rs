// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A call spelling `out` before an argument writes it, whatever it calls and
//! however it is written: the values here are the ones the callee leaves.

use super::utils::*;

#[test]
fn a_marked_argument_is_written_by_every_kind_of_callee() {
    assert_runs_with_output(
        r#"
trait Steps
    fn step(n out int)

class ByTwo implements Steps
    var by int
    public fn step(n out int)
        n += self.by
    public static fn reset(n out int)
        n = 0

fn through(s Steps, n out int)
    s.step(out n)

fn bump(n out int)
    n += 1

fn keep<T>(slot out T, v T) T
    let old = slot
    slot = v
    return old

fn main()
    var k = 1
    bump(out k)
    println(f"{k}")
    let held = bump
    held(out k)
    println(f"{k}")
    let two = ByTwo(by: 2)
    two.step(out k)
    through(two, out k)
    println(f"{k}")
    println(f"{keep(out k, 40)} {k}")
    ByTwo.reset(out k)
    println(f"{k}")
"#,
        "2\n3\n7\n7 40\n0",
    );
}

#[test]
fn marked_places_and_a_lent_argument_stand_in_one_call() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Cell
    var n int

fn step(a out int, by int, b out int)
    a += by
    b += by * 10

fn main()
    var xs = List([1, 2])
    var c = Cell(n: 3)
    step(
        out xs[1],
        xs[0],
        out c.n
    )
    println(f"{xs[0]} {xs[1]} {c.n}")
"#,
        "1 3 13",
    );
}

/// `out` is a word only in front of an argument, so a variable may be named
/// it, handed over lent and written.
#[test]
fn a_variable_named_out_is_lent_and_written() {
    assert_runs_with_output(
        r#"
fn show(n int)
    println(f"{n}")

fn bump(n out int)
    n += 1

fn main()
    var out = 1
    show(out)
    bump(out out)
    show(out + 1)
"#,
        "1\n3",
    );
}

#[test]
fn a_static_method_is_handed_only_a_place_it_can_write() {
    assert_refused_at(
        r#"
class Maths
    public static fn double(n int, to out int)
        to = n * 2

fn main()
    let answer = 0
    Maths.double(21, out answer)
    println(f"{answer}")
"#,
        "MER_TYP_042",
        "Maths.double(21, out answer)",
    );
}

#[test]
fn a_named_argument_is_written_by_every_kind_of_callee() {
    assert_runs_with_output(
        r#"
trait Steps
    fn step(by int, n out int)

class ByTwo implements Steps
    var at int
    fn init(taken out int, at int)
        self.at = at
        taken += 1
    public fn step(by int, n out int)
        n += self.at * by
    public static fn reset(to int, n out int)
        n = to

fn through(s Steps, n out int)
    s.step(n: out n, by: 1)

fn bump(n out int, step int = 1, times int = 1)
    n += step * times

fn keep<T>(slot out T, v T) T
    let old = slot
    slot = v
    return old

fn main()
    var k = 1
    bump(n: out k)
    bump(n: out k, times: 3)
    bump(times: 2, n: out k, step: 5)
    println(f"{k}")
    let two = ByTwo(at: 2, taken: out k)
    two.step(3, n: out k)
    through(n: out k, s: two)
    println(f"{k}")
    println(f"{keep(v: 40, slot: out k)} {k}")
    ByTwo.reset(n: out k, to: 7)
    println(f"{k}")
    let add = fn(n out int, by int): n += by
    add(by: 3, n: out k)
    println(f"{k}")
"#,
        "15\n24\n24 40\n7\n10",
    );
}

/// The places a named argument marks are the ones a positional one does: a
/// field, an element, a counted value, and a binding named `out`.
#[test]
fn a_named_argument_hands_over_any_place() {
    assert_heap_guard_output(
        r#"
use system.collections.list

struct World
    grid List<int>
    name String

fn resize(grid out List<int>, by int)
    grid.push(by)

fn rename(name out String, tail String)
    name = name + tail

fn bump(count out int, step int)
    count += step

fn main()
    var world = World(grid: List([1]), name: "a" + "b")
    let before = world
    resize(grid: out world.grid, by: 4)
    rename(tail: "c", name: out world.name)
    bump(step: world.grid[1], count: out world.grid[0])
    println(f"{world.grid[0]} {world.grid[1]} {world.name}")
    println(f"{before.grid.length()} {before.grid[0]} {before.name}")
    var out = 1
    bump(count: out out, step: 2)
    bump(step: 3, count: out out)
    println(f"{out}")
"#,
        "5 4 abc\n1 1 ab\n6",
    );
}

/// Arguments are evaluated in the order the call writes them, whatever order
/// the parameters are declared in, the index of a place handed `out` included.
#[test]
fn named_arguments_are_evaluated_in_the_order_they_are_written() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn seen(n int) int
    println(f"{n}")
    return n

fn add(count out int, step int, times int)
    count += step * times

fn main()
    var xs = List([10, 20])
    add(times: seen(3), count: out xs[seen(1)], step: seen(2))
    add(out xs[seen(0)], times: seen(5), step: seen(4))
    println(f"{xs[0]} {xs[1]}")
"#,
        "3\n1\n2\n0\n5\n4\n30 26",
    );
}

#[test]
fn a_swap_by_name_exchanges_its_two_values() {
    assert_heap_guard_output(
        r#"
use system.memory

fn main()
    var x = "a" + "b"
    var y = "c" + "d"
    swap(b: out y, a: out x)
    println(f"{x} {y}")
"#,
        "cd ab",
    );
}
