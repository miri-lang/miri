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
    forall i in n..bump(out n)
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

/// A host `forall` whose body `return`s at the position `body` spells it,
/// in `main`: element `i` is 1 where index `i` returned and 2 where it ran
/// the rest of its body.
fn assert_pass_return_ends_its_index(body: &str, expected: &str) {
    assert_runs_with_output(
        &format!(
            "
fn main()
    var out = [0, 0, 0, 0]
    forall i in 0..4
{body}
        out[i] = 2
    println(f\"{{out[0]}} {{out[1]}} {{out[2]}} {{out[3]}}\")
"
        ),
        expected,
    );
}

/// A `return` in a `forall` body ends that index's pass, as a thread's body
/// ends on the device; the other indices run, and `main` goes on after the
/// loop.
#[test]
fn a_return_in_a_forall_body_ends_only_its_own_index() {
    let plain_if = "        if i == 2\n            out[i] = 1\n            return\n";
    assert_pass_return_ends_its_index(plain_if, "2 2 1 2");
}

#[test]
fn a_return_in_an_else_if_branch_of_a_forall_body_ends_only_its_own_index() {
    let else_if = "        if i == 0\n            out[i] = 3\n        else if i == 2\n            out[i] = 1\n            return\n";
    assert_pass_return_ends_its_index(else_if, "2 2 1 2");
}

#[test]
fn a_return_in_a_match_arm_of_a_forall_body_ends_only_its_own_index() {
    let arm = "        match i\n            1\n                out[i] = 1\n                return\n            _\n                out[i] = 3\n";
    assert_pass_return_ends_its_index(arm, "2 1 2 2");
}

/// A `return` inside a loop of the body ends the index, not only that loop.
#[test]
fn a_return_in_a_loop_inside_a_forall_body_ends_its_index() {
    let nested = "        for k in 0..3\n            if i == 3 and k == 1\n                out[i] = 1\n                return\n";
    assert_pass_return_ends_its_index(nested, "2 2 2 1");
}

/// In a function returning a value, a bare `return` in a `forall` body still
/// ends the index, not the function, and the function returns what it says.
#[test]
fn a_return_in_a_forall_body_of_a_function_returning_a_value_ends_its_index() {
    assert_runs_with_output(
        r#"
fn total() int
    var out = [0, 0, 0, 0]
    forall i in 0..4
        if i == 1
            return
        out[i] = i + 1
    return out[0] + out[1] + out[2] + out[3]

fn main()
    println(f"{total()}")
"#,
        "8",
    );
}

/// In a function returning nothing, a `return` in a `forall` body leaves the
/// function no earlier than the loop's end.
#[test]
fn a_return_in_a_forall_body_does_not_leave_the_enclosing_function() {
    assert_runs_with_output(
        r#"
fn run()
    var out = [0, 0, 0, 0]
    forall i in 0..4
        if i == 2
            out[i] = 1
            return
        out[i] = 2
    println(f"{out[0]} {out[1]} {out[2]} {out[3]}")

fn main()
    run()
    println("after")
"#,
        "2 2 1 2\nafter",
    );
}

/// A value the body built before its `return` is released there, once: the
/// run ends with no leak and no double release.
#[test]
fn a_return_in_a_forall_body_releases_what_the_body_built() {
    assert_runs_with_output(
        r#"
fn main()
    var out = [0, 0, 0, 0]
    forall i in 0..4
        let s = f"item {i}"
        if i % 2 == 1
            return
        out[i] = s.length()
    println(f"{out[0]} {out[1]} {out[2]} {out[3]}")
"#,
        "6 0 6 0",
    );
}

/// In a two-axis `forall` a `return` ends one pair of indices.
#[test]
fn a_return_in_a_two_axis_forall_body_ends_only_its_own_pair() {
    assert_runs_with_output(
        r#"
fn main()
    forall x, y in 0..2, 0..3
        if y == 1
            return
        print(f"{x}{y} ")
    println("end")
"#,
        "00 02 10 12 end",
    );
}

/// A function written inside a `forall` body returns from itself: its
/// `return` is the function's, with the value it declares.
#[test]
fn a_return_in_a_lambda_inside_a_forall_body_returns_from_the_lambda() {
    assert_runs_with_output(
        r#"
fn main()
    var out = [0, 0, 0]
    forall i in 0..3
        let twice = fn(n int) int
            if n == 1
                return 10
            return n * 2
        out[i] = twice(i)
    println(f"{out[0]} {out[1]} {out[2]}")
"#,
        "0 10 4",
    );
}

/// A `forall` body produces no value, so a `return` there carries none: one
/// that does is refused at the value, in `main` and in a function returning
/// a value alike.
#[test]
fn a_return_with_a_value_in_a_forall_body_is_refused() {
    let message = "'return' in a 'forall' body takes no value: it ends this index's pass, \
                   and a 'forall' body produces no value";
    let in_main = "
fn main()
    var out = [0, 0, 0, 0]
    forall i in 0..4
        if i == 2
            return 5
        out[i] = 2
";
    let in_function = "
fn total() int
    var out = [0, 0, 0, 0]
    forall i in 0..4
        if i == 2
            return 5
        out[i] = 2
    return out[0]

fn main()
    println(f\"{total()}\")
";
    for source in [in_main, in_function] {
        let refusal = assert_only_refusal("MER_TAR_005", source, "return 5", message);
        assert_eq!(
            refusal.help.as_deref(),
            Some(
                "write `return` alone to end this index's pass, or store the value where \
                 the body writes its results, such as `out[i] = value`"
            )
        );
    }
}
