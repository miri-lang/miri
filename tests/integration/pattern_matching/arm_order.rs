// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko
//
// A match runs the first arm whose pattern matches and whose guard holds,
// whatever kinds of patterns the arms before it are: a literal arm written
// after a binding, a `_` or a guarded arm is reached only by a value those
// arms leave.

use super::utils::*;

#[test]
fn a_literal_arm_after_a_binding_or_a_guarded_binding_is_reached_only_by_what_they_leave() {
    assert_runs_with_output(
        r#"
fn size(piece int) int
    match piece
        n: n
        5: 50

fn size2(piece int) int
    match piece
        n if n > 3: 1
        5: 50
        _: 0

fn main()
    println(f"{size(5)} {size2(5)}")
    println(f"{size(2)} {size2(2)}")
"#,
        "5 1\n2 0",
    );
}

#[test]
fn a_literal_arm_after_a_default_arm_is_never_taken() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        _: 0
        5: 50

fn main()
    println(f"{pick(5)} {pick(1)}")
"#,
        "0 0",
    );
}

#[test]
fn a_failing_guard_on_a_binding_goes_on_to_a_later_literal_arm() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        n if n > 7: 1
        5: 50
        _: 0

fn main()
    println(f"{pick(5)} {pick(9)} {pick(2)}")
"#,
        "50 1 0",
    );
}

#[test]
fn a_literal_arm_between_two_guarded_arms_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        n if n > 6: 1
        7: 70
        5: 50
        n if n > 2: 2
        3: 30
        _: 0

fn main()
    println(f"{pick(7)} {pick(5)} {pick(3)} {pick(1)}")
"#,
        "1 50 2 0",
    );
}

#[test]
fn a_literal_arm_whose_guard_fails_goes_on_to_the_next_arm_in_order() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        5 if p > 9: 50
        n if n > 3: 1
        5: 60
        _: 0

fn main()
    println(f"{pick(5)} {pick(4)} {pick(1)}")
"#,
        "1 1 0",
    );
}

#[test]
fn an_alternative_whose_guard_fails_goes_on_to_the_next_arm_matching_its_own_value() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        1 | 2 if p > 5: 0
        2: 20
        1: 10
        _: 30

fn guarded(p int) int
    match p
        1 | 2 if p > 1: 12
        n if n == 1: 100
        1: 10
        _: 0

fn main()
    println(f"{pick(1)} {pick(2)} {pick(3)}")
    println(f"{guarded(1)} {guarded(2)} {guarded(3)}")
"#,
        "10 20 30\n100 12 0",
    );
}

#[test]
fn a_tuple_arm_with_a_literal_element_after_one_with_a_binding_element_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn pick(a int, b int) int
    match (a, b)
        (n, 0): n
        (5, 0): 50
        (5, m): m
        _: -1

fn main()
    println(f"{pick(5, 0)} {pick(5, 3)} {pick(1, 1)}")
"#,
        "5 3 -1",
    );
}

#[test]
fn an_optional_payload_literal_after_a_payload_binding_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn plain(o int?) int
    match o
        Some(n): n
        Some(5): 50
        None: 0

fn guarded(o int?) int
    match o
        Some(n) if n > 7: 1
        Some(5): 50
        None: 0
        Some(_): 2

fn main()
    println(f"{plain(Some(5))} {plain(None)}")
    println(f"{guarded(Some(5))} {guarded(Some(9))} {guarded(Some(3))} {guarded(None)}")
"#,
        "5 0\n50 1 2 0",
    );
}

#[test]
fn a_none_arm_after_a_binding_is_reached_only_by_what_the_binding_leaves() {
    assert_runs_with_output(
        r#"
fn plain(o int?) int
    match o
        x: 1
        None: 0

fn guarded(o int?, k int) int
    match o
        x if k > 0: 1
        None: 0
        Some(_): 2

fn main()
    println(f"{plain(None)} {plain(Some(3))}")
    println(f"{guarded(None, 1)} {guarded(None, 0)} {guarded(Some(3), 0)}")
"#,
        "1 1\n1 0 2",
    );
}

#[test]
fn a_counted_optional_passed_on_by_a_failing_guard_reaches_the_none_arm_after_it() {
    assert_runs_with_output(
        r#"
fn pick(o String?, k int) int
    match o
        x if k > 0: 1
        None: 0
        Some(s): s.length()

fn main()
    println(f"{pick(None, 1)} {pick(None, 0)} {pick(Some('abc'), 0)} {pick(Some('abc'), 1)}")
"#,
        "1 0 3 1",
    );
}

#[test]
fn an_enum_variant_arm_after_a_binding_or_a_guarded_payload_keeps_its_place() {
    assert_runs_with_output(
        r#"
enum Shape
    Circle(int)
    Square(int)
    Dot

fn after_binding(s Shape) int
    match s
        Shape.Circle(r): r
        other: 7
        Shape.Dot: 0

fn payloads(s Shape) int
    match s
        Shape.Circle(n) if n > 7: 1
        Shape.Circle(5): 50
        Shape.Circle(n): n
        _: 0

fn guarded_first(s Shape) int
    match s
        Shape.Circle(n) if n > 3: 1
        Shape.Circle(5): 50
        _: 0

fn main()
    println(f"{after_binding(Shape.Dot)} {after_binding(Shape.Circle(4))} {after_binding(Shape.Square(2))}")
    println(f"{payloads(Shape.Circle(5))} {payloads(Shape.Circle(9))} {payloads(Shape.Circle(2))} {payloads(Shape.Dot)}")
    println(f"{guarded_first(Shape.Circle(5))} {guarded_first(Shape.Circle(2))}")
"#,
        "7 4 7\n50 1 2 0\n1 0",
    );
}

#[test]
fn a_string_literal_arm_after_a_guarded_binding_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn word(s String) int
    match s
        w if w.length() > 3: 1
        "abcd": 50
        "ab": 2
        _: 0

fn repeated(s String) int
    match s
        "ab" if s.length() > 5: 50
        "ab": 2
        _: 0

fn main()
    println(f"{word('abcd')} {word('ab')} {word('xyz')}")
    println(f"{repeated('ab')} {repeated('q')}")
"#,
        "1 2 0\n2 0",
    );
}

#[test]
fn a_bool_literal_arm_after_a_guarded_binding_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn pick(b bool, k int) int
    match b
        x if k > 0: 1
        true: 2
        false: 3

fn main()
    println(f"{pick(true, 1)} {pick(true, 0)} {pick(false, 0)} {pick(false, 1)}")
"#,
        "1 2 3 1",
    );
}

#[test]
fn a_float_literal_arm_after_a_guarded_binding_keeps_its_place() {
    assert_runs_with_output(
        r#"
fn pick(x float) int
    match x
        y if y > 2.0: 1
        2.5: 50
        1.5: 2
        _: 0

fn main()
    println(f"{pick(2.5)} {pick(1.5)} {pick(0.5)}")
"#,
        "1 2 0",
    );
}

#[test]
fn literal_arms_before_any_binding_still_switch_on_the_value() {
    assert_runs_with_output(
        r#"
fn pick(p int) int
    match p
        1: 10
        2 | 3: 23
        n if n > 10: 1
        4: 40
        _: 0

fn main()
    println(f"{pick(1)} {pick(3)} {pick(11)} {pick(4)} {pick(7)}")
"#,
        "10 23 1 40 0",
    );
}
