// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_tuple_for_loop() {
    assert_runs_with_output(
        r#"

let t = (1, 2, 3)
for x in t
    println(f"{x}")
"#,
        "1\n2\n3",
    );
}

#[test]
fn test_tuple_for_loop_sum() {
    assert_runs_with_output(
        r#"

let t = (10, 20, 30)
var sum = 0
for x in t
    sum = sum + x
println(f"{sum}")
"#,
        "60",
    );
}

/// A tuple whose elements are not all one type is refused, and the message
/// names the tuple as a program writes it.
#[test]
fn a_loop_over_a_tuple_of_mixed_types_names_the_tuple_as_written() {
    assert_compiler_error(
        r#"
let t = (1, "a")
for x in t
    println(f"{x}")
"#,
        "a for loop cannot walk the tuple '(int, String)'",
    );
}
