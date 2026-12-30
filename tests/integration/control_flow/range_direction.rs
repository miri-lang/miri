// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which way a range of integers runs.
//!
//! A `for` loop over a range of integers takes its direction from its values:
//! `2..5` runs 2, 3, 4, `5..2` runs 5, 4, 3, and `5..=2` runs 5, 4, 3, 2. A
//! bound known only at run time is compared when the loop starts. A `forall`
//! covers its range as an index set that runs upward and holds no negative
//! index: a range the compiler sees breaking either rule, or with no values,
//! is refused with the range to write instead, and one computed at run time
//! that breaks a rule stops the program.

use super::utils::*;

#[test]
fn a_for_over_written_bounds_runs_up_or_down_by_its_values() {
    assert_runs_with_output(
        r#"
fn main()
    for i in 2..5
        print(f"{i} ")
    println("")
    for i in 5..2
        print(f"{i} ")
    println("")
    for i in 5..=2
        print(f"{i} ")
    println("")
    for i in 2..=2
        print(f"{i} ")
    println("")
    for i in -1..-4
        print(f"{i} ")
    println("")
    for i in 3..3
        print(f"{i} ")
    println("end")
"#,
        "2 3 4 \n5 4 3 \n5 4 3 2 \n2 \n-1 -2 -3 \nend",
    );
}

#[test]
fn a_for_over_bounds_known_at_run_time_takes_its_direction_from_them() {
    assert_runs_with_output(
        r#"
fn walk(a int, b int)
    for i in a..b
        print(f"{i} ")
    print("| ")
    for i in a..=b
        print(f"{i} ")
    println("")

fn main()
    walk(1, 4)
    walk(4, 1)
    walk(2, 2)
    walk(0, -2)
"#,
        "1 2 3 | 1 2 3 4 \n4 3 2 | 4 3 2 1 \n| 2 \n0 -1 | 0 -1 -2 ",
    );
}

#[test]
fn a_for_over_a_range_value_takes_its_direction_from_its_fields() {
    assert_runs_with_output(
        r#"
fn sum(r Range<int>) int
    var total = 0
    for i in r
        total = total * 10 + i
    total

fn main()
    println(f"{sum(1..4)} {sum(4..1)} {sum(3..=1)} {sum(5..5)} {sum(5..=5)}")
"#,
        "123 432 321 0 5",
    );
}

#[test]
fn a_descending_for_ends_at_its_types_smallest_value_without_stepping_past_it() {
    assert_runs_with_output(
        r#"
fn main()
    let lo = 0 as u8
    let top = 2 as u8
    for b in top..=lo
        print(f"{b} ")
    let min = (0 - 128) as i8
    let near = (0 - 126) as i8
    for c in near..=min
        print(f"{c} ")
"#,
        "2 1 0 -126 -127 -128 ",
    );
}

#[test]
fn break_and_continue_in_a_descending_for_leave_and_step_as_in_an_ascending_one() {
    assert_runs_with_output(
        r#"
fn main()
    let hi = 9
    for i in hi..0
        if i == 7
            continue
        if i == 4
            break
        print(f"{i} ")
"#,
        "9 8 6 5 ",
    );
}

#[test]
fn a_descending_forall_range_the_compiler_sees_is_refused_with_the_upward_range() {
    let refused = [
        ("5..2", "write the same indices upward: `3..6`"),
        ("5..=2", "write the same indices upward: `2..=5`"),
        ("5..-1", "write the same indices upward: `0..6`"),
    ];
    for (range, repair) in refused {
        let program = format!("fn main()\n    forall i in {range}\n        println(f\"{{i}}\")\n");
        assert_compiler_error(&program, &format!("forall range {range} runs downward"));
        assert_compiler_error(&program, repair);
    }
    assert_compiler_error(
        r#"
fn main()
    forall i, j in 2..0, 0..2
        println(f"{i}{j}")
"#,
        "MER_TAR_005",
    );
}

#[test]
fn a_cpu_forall_over_bounds_known_at_run_time_runs_upward_and_an_equal_pair_runs_nothing() {
    assert_runs_with_output(
        r#"
fn cover(a int, b int)
    forall i in a..b
        print(f"{i} ")
    print("| ")
    forall i in a..=b
        print(f"{i} ")
    println("")

fn cover_through(a int, b int)
    forall i in a..=b
        print(f"{i} ")
    println("end")

fn main()
    cover(1, 3)
    cover(2, 2)
    cover_through(3, 2)
"#,
        "1 2 | 1 2 3 \n| 2 \nend",
    );
}

#[test]
fn a_cpu_forall_over_bounds_computed_downward_at_run_time_stops_the_program() {
    assert_runtime_error(
        r#"
fn cover(a int, b int)
    forall i in a..b
        println(f"{i}")

fn main()
    cover(3, 1)
"#,
        "forall range 3..1 runs downward; a forall range runs upward (MER_RT_023)",
    );
    assert_runtime_error(
        r#"
fn cover(a int, b int)
    forall i in a..=b
        println(f"{i}")

fn main()
    cover(3, 1)
"#,
        "forall range 3..=1 runs downward",
    );
}

#[test]
fn a_forall_range_computed_with_a_negative_index_at_run_time_stops_the_program() {
    assert_runtime_error(
        r#"
fn below(n int) int
    n - 3

fn main()
    forall i in below(1)..2
        println(f"{i}")
"#,
        "forall range -2..2 holds a negative index -2 (MER_RT_023)",
    );
    assert_runtime_error(
        r#"
fn below(n int) int
    n - 3

fn main()
    forall i, j in 0..2, below(0)..=1
        println(f"{i}{j}")
"#,
        "MER_RT_023",
    );
}

#[test]
fn a_forall_range_the_compiler_sees_holding_a_negative_index_is_refused() {
    assert_compiler_error(
        r#"
fn main()
    forall i in -1..3
        println(f"{i}")
"#,
        "forall range -1..3 holds a negative index -1",
    );
    assert_compiler_error(
        r#"
const TOP = 2

fn main()
    forall i in 0..TOP - 5
        println(f"{i}")
"#,
        "to count down through negative numbers, loop with `for`",
    );
}

#[test]
fn a_forall_over_a_range_with_no_values_is_refused() {
    assert_compiler_error(
        r#"
fn main()
    forall i in 0..0
        println(f"{i}")
"#,
        "MER_TAR_005",
    );
    assert_compiler_error(
        r#"
const FROM = 4
const TO = 4

fn main()
    forall i, j in 0..2, FROM..TO
        println(f"{i}{j}")
"#,
        "has no values",
    );
    assert_compiler_error(
        r#"
const W = 3

fn main()
    forall i in W * 2..6
        println(f"{i}")
"#,
        "has no values",
    );
    assert_compiler_error(
        r#"
const N = 4

fn main()
    forall i in N..=N - 1
        println(f"{i}")
"#,
        "forall range 4..=3 has no values",
    );
}

#[test]
fn a_forall_over_one_value_is_accepted() {
    assert_runs_with_output(
        r#"
const N = 4

fn main()
    forall i in N..=N
        print(f"{i} ")
    forall i in N..N + 1
        print(f"{i} ")
"#,
        "4 4 ",
    );
}

/// A value is in a range when the range's `for` would visit it: `5..2` holds
/// 5, 4 and 3, and `5..=2` holds 2 too.
#[test]
fn membership_holds_the_values_a_for_visits_in_either_direction() {
    assert_runs_with_output(
        r#"
fn main()
    println(f"{3 in 2..5} {5 in 2..5} {4 in 5..2} {5 in 5..2} {2 in 5..2} {2 in 5..=2} {6 in 5..2}")
"#,
        "true false true true false true false",
    );
}

#[test]
fn membership_over_bounds_known_at_run_time_takes_its_direction_from_them() {
    assert_runs_with_output(
        r#"
fn holds(x int, a int, b int) String
    let r = a..b
    let q = a..=b
    f"{x in a..b}/{x in a..=b}/{x in r}/{x in q}"

fn main()
    println(f"{holds(4, 5, 2)} {holds(2, 5, 2)} {holds(2, 2, 5)} {holds(5, 2, 5)} {holds(1, 5, 2)}")
"#,
        "true/true/true/true false/true/false/true true/true/true/true false/true/false/true false/false/false/false",
    );
}

#[test]
fn membership_in_a_float_or_string_range_takes_its_direction_from_its_ends() {
    assert_runs_with_output(
        r#"
fn main()
    let hi = 2.5
    let lo = 0.5
    println(f"{1.0 in hi..lo} {0.5 in hi..lo} {0.5 in hi..=lo} {2.5 in hi..lo} {3.0 in hi..lo}")
    let z = "z"
    let a = "a"
    println(f"{'m' in z..a} {'a' in z..a} {'a' in z..=a} {'z' in z..a} {'m' in a..z}")
"#,
        "true false true true false\ntrue false true true true",
    );
}
