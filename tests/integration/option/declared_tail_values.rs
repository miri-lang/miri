// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The value a function body ends on is returned exactly as a `return` of it
//! is, so it is built at the declared return type: a `None` inside a tuple
//! or collection literal there, or inside an arm of a `match` there, is the
//! optional declared at its position, never a `void?` the other arms must
//! match.

use super::utils::*;

#[test]
fn a_tail_match_arm_with_none_in_a_tuple_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) (int, int?)
    match tree
        0: (0, None)
        _: (1, Some(tree))

fn main()
    let (a, b) = measure(0)
    let (c, d) = measure(7)
    println(f"{a} {b} {c} {d}")
"#,
        "0 None 1 Some(7)",
    );
}

#[test]
fn a_tail_match_arm_with_none_in_a_tuple_after_a_some_arm_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) (int, int?)
    match tree
        0: (0, Some(5))
        _: (1, None)

fn main()
    let (a, b) = measure(0)
    let (c, d) = measure(7)
    println(f"{a} {b} {c} {d}")
"#,
        "0 Some(5) 1 None",
    );
}

#[test]
fn a_tail_match_arm_with_none_first_in_the_tuple_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) (String?, int)
    match tree
        0: (None, 0)
        _: (Some("n" + "e"), 1)

fn main()
    let (a, b) = measure(0)
    let (c, d) = measure(3)
    println(f"{a} {b} {c} {d}")
"#,
        "None 0 Some(ne) 1",
    );
}

#[test]
fn a_tail_match_arm_with_none_in_a_nested_tuple_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) ((int, String?), int)
    match tree
        0: ((0, None), 0)
        _: ((1, Some("x" + "y")), tree)

fn main()
    let ((a, b), c) = measure(0)
    let ((d, e), f) = measure(4)
    println(f"{a} {b} {c} {d} {e} {f}")
"#,
        "0 None 0 1 Some(xy) 4",
    );
}

#[test]
fn a_tail_match_of_results_holding_a_none_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) Result<(int, int?), String>
    match tree
        0: Result.Ok((0, None))
        1: Result.Err("one")
        _: Result.Ok((tree, Some(tree)))

fn show(r Result<(int, int?), String>) String
    match r
        Result.Ok((a, b)): f"{a} {b}"
        Result.Err(e): e

fn main()
    println(f"{show(measure(0))}|{show(measure(1))}|{show(measure(2))}")
"#,
        "0 None|one|2 Some(2)",
    );
}

#[test]
fn a_tail_value_wrapping_a_none_in_a_variant_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn make() [String?; 1]?
    Some([None])

fn main()
    match make()
        Some(v): println(f"{v[0]}")
        None: println("absent")
"#,
        "None",
    );
}

#[test]
fn a_one_line_body_with_none_in_a_tuple_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) (int, int?): match tree
    0: (0, None)
    _: (1, Some(tree))

fn make() [String?; 1]?: Some([None])

fn main()
    let (a, b) = measure(0)
    let (c, d) = measure(6)
    let shown = match make()
        Some(v): f"{v[0]}"
        None: "absent"
    println(f"{a} {b} {c} {d} {shown}")
"#,
        "0 None 1 Some(6) None",
    );
}

#[test]
fn a_tail_match_arm_block_ending_on_a_tuple_with_none_takes_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn measure(tree int) (int, int?)
    match tree
        0:
            let zero = 0
            (zero, None)
        _: (1, Some(tree))

fn main()
    let (a, b) = measure(0)
    let (c, d) = measure(9)
    println(f"{a} {b} {c} {d}")
"#,
        "0 None 1 Some(9)",
    );
}

#[test]
fn a_tail_match_arm_naming_another_type_is_refused_at_the_declared_optional() {
    assert_compiler_error(
        r#"
fn measure(tree int) (int, int?)
    match tree
        0: (0, None)
        _: (1, "one")

fn main()
    let (a, _) = measure(0)
    println(f"{a}")
"#,
        "Match branch types mismatch: expected Tuple(int, int?), got Tuple(int, String)",
    );
}
