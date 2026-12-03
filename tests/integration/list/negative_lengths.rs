// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A length or a count can not be negative. A method that takes one stops
//! the program at the call when it is given a negative value, naming the
//! method and the parameter, rather than looping, clamping or reading the
//! value as a huge unsigned one.

use super::utils::*;

/// A program that computes `delta` at run time, so no constant reaches the
/// call, and passes it where a length or count is expected.
fn passing_negative(call: &str) -> String {
    format!(
        r#"
use system.io
use system.collections.list

fn main()
    let limit = 3 - 10
    let delta = limit + 1
    var items = List([1, 2, 3])
    {call}
    println("unreachable")
"#
    )
}

#[test]
fn test_resize_to_a_negative_length_stops_at_the_call() {
    assert_runtime_error(
        &passing_negative("items.resize(delta, 0)"),
        "resize: length must be >= 0",
    );
}

#[test]
fn test_reserve_of_a_negative_capacity_stops_at_the_call() {
    assert_runtime_error(
        &passing_negative("items.reserve(delta)"),
        "reserve: capacity must be >= 0",
    );
}

#[test]
fn test_take_of_a_negative_count_stops_at_the_call() {
    assert_runtime_error(
        &passing_negative("println(f\"{items.take(delta).length()}\")"),
        "take: n must be >= 0",
    );
}

#[test]
fn test_skip_of_a_negative_count_stops_at_the_call() {
    assert_runtime_error(
        &passing_negative("println(f\"{items.skip(delta).length()}\")"),
        "skip: n must be >= 0",
    );
}

#[test]
fn test_zero_lengths_and_counts_are_admitted() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.list

fn main()
    let none = 5 - 5
    var items = List([1, 2, 3])
    items.reserve(none)
    let first = items.take(none).length()
    let rest = items.skip(none).length()
    items.resize(none, 0)
    println(f"{first} {rest} {items.length()}")
"#,
        "0 3 0",
    );
}
