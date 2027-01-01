// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `set` and `update` answer whether they wrote. An ignored `false` is a lost
//! write, so a call that discards the answer is warned about (`MER_TYP_104`),
//! naming the method, and the program still runs.

use super::utils::*;

const IGNORED: &str = "MER_TYP_104";

/// Checks `code` and returns what the checker said, asserting it accepted it.
fn checked(code: &str) -> String {
    let result = crate::utils::miri_check(code);
    let output = result.output();
    assert!(result.success, "the program must still compile:\n{output}");
    output
}

#[test]
fn test_an_ignored_set_or_update_answer_is_warned_about_by_name() {
    let output = checked(
        r#"
use system.collections.arena

fn main()
    var counts = Arena<int>()
    let h = counts.insert(1)
    counts.set(h, 2)
    counts.update(h, fn(n out int): n += 1)
    println(f"{counts.get(h) ?? -1}")
"#,
    );
    assert_eq!(output.matches(IGNORED).count(), 2, "{output}");
    assert!(output.contains("`Arena.set`"), "names set:\n{output}");
    assert!(output.contains("`Arena.update`"), "names update:\n{output}");
}

#[test]
fn test_a_read_set_or_update_answer_and_the_other_methods_are_not_warned_about() {
    let output = checked(
        r#"
use system.collections.arena

fn main()
    var counts = Arena<int>()
    let h = counts.insert(1)
    counts.insert(5)
    counts.remove(h)
    counts.get(h)
    counts.contains(h)
    if not counts.set(h, 2): println("stale")
    let changed = counts.update(h, fn(n out int): n += 1)
    println(f"{changed}")
"#,
    );
    assert!(!output.contains(IGNORED), "{output}");
}

#[test]
fn test_a_warned_set_still_writes_its_element() {
    assert_runs_with_output(
        r#"
use system.collections.arena

fn main()
    var counts = Arena<int>()
    let h = counts.insert(1)
    counts.set(h, 2)
    counts.update(h, fn(n out int): n *= 10)
    println(f"{counts.get(h) ?? -1}")
"#,
        "20",
    );
}
