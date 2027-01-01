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
