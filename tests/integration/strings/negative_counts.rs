// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Repeating a string a negative number of times stops the program at the
//! call, whether it is written as a method or as `*`, rather than quietly
//! giving back an empty string.

use super::utils::*;

#[test]
fn test_repeat_of_a_negative_count_stops_at_the_call() {
    assert_runtime_error(
        r#"
use system.io

fn main()
    let times = 2 - 5
    println("ab".repeat(times))
"#,
        "repeat: count must be >= 0",
    );
}

#[test]
fn test_multiplying_a_string_by_a_negative_count_stops_at_the_call() {
    assert_runtime_error(
        r#"
use system.io

fn main()
    let times = 2 - 5
    println("ab" * times)
"#,
        "repeat: count must be >= 0",
    );
}

#[test]
fn test_repeat_of_zero_is_empty() {
    assert_runs_with_output(
        r#"
use system.io

fn main()
    let times = 5 - 5
    println(f"[{'ab'.repeat(times)}] [{'ab' * 2}]")
"#,
        "[] [abab]",
    );
}
