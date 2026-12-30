// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_forall_cpu_1d() {
    assert_runs_with_output(
        r#"
forall i in 0..5
    print(f"{i}")
    "#,
        "01234",
    );
}

#[test]
fn test_forall_cpu_1d_inclusive() {
    assert_runs_with_output(
        r#"
forall i in 1..=3
    print(f"{i}")
    "#,
        "123",
    );
}

#[test]
fn test_forall_cpu_2d() {
    assert_runs_with_output(
        r#"
forall x, y in 0..2, 0..3
    print(f"{x}-{y},")
    "#,
        "0-0,0-1,0-2,1-0,1-1,1-2,",
    );
}

#[test]
fn test_forall_cpu_3d() {
    assert_runs_with_output(
        r#"
forall x, y, z in 0..2, 0..2, 0..2
    print(f"({x},{y},{z})")
    "#,
        "(0,0,0)(0,0,1)(0,1,0)(0,1,1)(1,0,0)(1,0,1)(1,1,0)(1,1,1)",
    );
}

#[test]
fn test_forall_cpu_variable_bound() {
    assert_runs_with_output(
        r#"
var n = 3
forall i in 0..n
    print(f"{i}")
    "#,
        "012",
    );
}

#[test]
fn test_forall_cpu_2d_variable_bounds() {
    assert_runs_with_output(
        r#"
var a = 2
var b = 2
forall i, j in 0..a, 0..b
    print(f"{i}{j}")
    "#,
        "00011011",
    );
}

/// A range the compiler sees has no values is refused: the loop would run
/// nothing.
#[test]
fn test_forall_cpu_empty_range_is_refused() {
    assert_compiler_error(
        r#"
forall i in 0..0
    print(f"{i}")
    "#,
        "forall range 0..0 has no values",
    );
}

#[test]
fn test_forall_cpu_break() {
    assert_runs_with_output(
        r#"
forall i in 0..5
    if i == 3
        break
    print(f"{i}")
    "#,
        "012",
    );
}

#[test]
fn test_forall_cpu_continue() {
    assert_runs_with_output(
        r#"
forall i in 0..4
    if i == 1
        continue
    print(f"{i}")
    "#,
        "023",
    );
}

#[test]
fn test_forall_cpu_local_variable_per_iteration() {
    assert_runs_with_output(
        r#"
forall i in 0..3
    var x = i + 10
    print(f"{x}")
    "#,
        "101112",
    );
}

/// A CPU `forall` over an inclusive range ending at the maximum covers each
/// value once and ends.
#[test]
fn test_forall_inclusive_range_ending_at_the_maximum_runs_each_value() {
    assert_runs_with_output(
        r#"
fn main()
    var seen = [0, 0, 0]
    forall i in 9223372036854775805..=9223372036854775807
        seen[i - 9223372036854775805] = 1
    println(f"{seen[0]} {seen[1]} {seen[2]}")
"#,
        "1 1 1",
    );
}

/// A one-axis `forall` takes a written bounded range, as two- and three-axis
/// loops and `gpu forall` do; any other iterable is refused where it is
/// written rather than reaching lowering.
#[test]
fn test_forall_cpu_over_a_collection_is_refused() {
    for iterable in ["{1, 2, 3}", "[1, 2, 3]", "List([1, 2, 3])"] {
        assert_compiler_error(
            &format!("let c = {iterable}\nforall x in c\n    print(f\"{{x}}\")\n"),
            "forall dimension 0: range must be a bounded numeric range like '0..n'",
        );
    }
}

#[test]
fn test_forall_cpu_over_a_range_held_in_a_binding_is_refused() {
    assert_compiler_error(
        r#"
let r = 0..3
forall i in r
    print(f"{i}")
"#,
        "forall dimension 0: range must be a bounded numeric range like '0..n'",
    );
}

#[test]
fn a_field_names_the_end_of_a_forall_range() {
    assert_runs_with_output(
        r#"
class Grid
    public var width int
    fn init(width int)
        self.width = width

fn main()
    let grid = Grid(2)
    forall x, y in 0..grid.width, 0..=grid.width
        print(f"{x}{y} ")
    "#,
        "00 01 02 10 11 12",
    );
}

#[test]
fn a_forall_range_asks_for_its_end_once() {
    assert_runs_with_output(
        r#"
fn end() int
    print("asked ")
    return 3

fn main()
    forall i in 0..end()
        print(f"{i}")
    "#,
        "asked 012",
    );
}

#[test]
fn a_forall_range_reads_its_start_before_its_end_writes_it() {
    assert_runs_with_output(
        r#"
fn bump(n out int) int
    n = n + 3
    return n

fn main()
    var n = 1
    forall i in n..bump(n)
        print(f"{i}")
    "#,
        "123",
    );
}

/// Every bound of a two- or three-axis `forall` describes one index space, so
/// each is asked for once, left to right, before the first pass, and never
/// again while an outer axis steps.
#[test]
fn a_forall_over_several_ranges_asks_for_each_bound_once_before_the_first_pass() {
    assert_runs_with_output(
        r#"
fn at(s String, v int) int
    print(f"{s} ")
    return v

fn main()
    forall i, j in at("s0", 0)..at("e0", 2), at("s1", 0)..at("e1", 2)
        print(f"{i}{j} ")
    println("")
    forall i, j, k in 0..at("a", 2), 0..=at("b", 0), 0..at("c", 2)
        print(f"{i}{j}{k} ")
    "#,
        "s0 e0 s1 e1 00 01 10 11 \na b c 000 001 100 101 ",
    );
}

/// The bounds are asked for even when an outer range is empty and no pass
/// runs, as a device launch asks for its whole grid before it starts.
#[test]
fn a_forall_with_an_empty_outer_range_still_asks_for_every_bound_once() {
    assert_runs_with_output(
        r#"
fn at(s String, v int) int
    print(f"{s} ")
    return v

fn main()
    forall i, j in 0..at("e0", 0), at("s1", 0)..at("e1", 2)
        print(f"{i}{j} ")
    println("")
    forall i, j, k in 0..2, 0..at("b", 0), at("s2", 0)..=at("e2", 1)
        print(f"{i}{j}{k} ")
    "#,
        "e0 s1 e1 \nb s2 e2 ",
    );
}

/// A bound is read outside the loop, so a name in it means the binding the
/// loop is written beside, even where a loop variable shares that name.
#[test]
fn a_forall_bound_names_the_binding_outside_the_loop() {
    assert_runs_with_output(
        r#"
fn main()
    let i = 2
    forall i in 0..i
        print(f"{i} ")
    println("")
    let k = 1
    forall k in k..3
        print(f"{k} ")
    println("")
    let j = 2
    forall j, n in 0..3, 0..j
        print(f"{j}{n} ")
    "#,
        "0 1 \n1 2 \n00 01 10 11 20 21 ",
    );
}
