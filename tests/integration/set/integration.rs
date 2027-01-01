// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_set_passed_to_and_returned_from_function() {
    assert_runs_with_output(
        r#"
use system.collections.set

fn modify_and_return_set(s Set<int>) Set<int>
    var own = s
    own.add(99)
    return own

fn main()
    let s = {1, 2, 3}
    let s2 = modify_and_return_set(s)
    println(f"{s2.length()}")
    println(f"{s2.contains(99)}")
    println(f"{s2.contains(1)}")
"#,
        "4\ntrue\ntrue",
    );
}
