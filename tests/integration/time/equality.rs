// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A duration and an instant are values: two of them are equal when they
//! hold the same nanosecond count, however they were made.

use super::utils::*;

#[test]
fn durations_of_the_same_length_are_equal_whatever_unit_made_them() {
    assert_runs_with_output(
        r#"
use system.time

fn main()
    let a = Duration.from_millis(2)
    let b = Duration.from_micros(2000)
    let c = Duration.from_millis(3)
    println(f"{a == b} {a != b} {a == c}")
    println(f"{a.hash() == b.hash()}")
"#,
        "true false false\ntrue",
    );
}

#[test]
fn a_set_of_durations_holds_each_length_once() {
    assert_runs_with_output(
        r#"
use system.time
use system.collections.set

fn main()
    var seen = Set<Duration>()
    seen.add(Duration.from_seconds(1))
    seen.add(Duration.from_millis(1000))
    seen.add(Duration.from_nanos(1))
    println(f"{seen.length()} {seen.contains(Duration.from_micros(1_000_000))}")
"#,
        "2 true",
    );
}

#[test]
fn an_instant_equals_a_copy_of_itself_and_not_a_later_one() {
    assert_runs_with_output(
        r#"
use system.time
use system.testing

fn main()
    let clock = Clock()
    let start = clock.now()
    let copy = start
    clock.sleep(Duration.from_millis(2))
    let later = clock.now()
    assert_eq(start, copy)
    assert_ne(start, later)
    println(f"{start == copy} {start == later}")
"#,
        "true false",
    );
}
