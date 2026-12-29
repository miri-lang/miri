// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A literal, a regex literal, a name that names a constant or a variant of
//! another enum, written in an arm where the matched value is an optional,
//! compares with the value the optional holds: `5:` over an `int?` is the arm
//! `Some(5):`, at the top of the arm and at any optional place inside it.

use super::utils::*;

#[test]
fn a_literal_arm_matches_the_optional_holding_it() {
    assert_runs_with_output(
        "
fn pick(o int?) int
    match o
        5: 1
        _: 0

println(f\"{pick(Some(5))} {pick(Some(6))} {pick(None)}\")
",
        "1 0 0",
    );
}

/// The short spelling and the present spelling mix in one match and in one
/// arm's alternatives.
#[test]
fn a_literal_arm_mixes_with_its_present_spelling() {
    assert_runs_with_output(
        "
fn pick(o int?) int
    match o
        Some(5): 1
        6 | Some(7): 3
        8: 4
        _: 0

println(f\"{pick(Some(5))} {pick(Some(6))} {pick(Some(7))} {pick(Some(8))} {pick(None)}\")
",
        "1 3 3 4 0",
    );
}

#[test]
fn alternatives_of_literals_match_the_optional_holding_either() {
    assert_runs_with_output(
        "
fn pick(o int?) int
    match o
        5 | 6: 1
        None: 2
        _: 0

println(f\"{pick(Some(5))} {pick(Some(6))} {pick(Some(7))} {pick(None)}\")
",
        "1 1 0 2",
    );
}

#[test]
fn literals_of_every_scalar_kind_match_the_optional_holding_them() {
    assert_runs_with_output(
        r#"
fn kinds(s String?, r float?, b bool?, n i64?) String
    let a = match s
        "hi": "greeting"
        _: "other"
    let c = match r
        0.5: "half"
        _: "other"
    let d = match b
        true: "on"
        _: "off"
    let e = match n
        7: "seven"
        _: "other"
    return f"{a} {c} {d} {e}"

println(kinds(Some("hi"), Some(0.5), Some(true), Some(7)))
println(kinds(Some("ho"), None, Some(false), Some(8)))
"#,
        "greeting half on seven\nother other off other",
    );
}

#[test]
fn a_constant_arm_matches_the_optional_holding_its_value() {
    assert_runs_with_output(
        "
const CELL = 1
const TUBE = 2

fn width(piece int?) int
    match piece
        CELL: 10
        TUBE | 3: 20
        _: 30

println(f\"{width(Some(1))} {width(Some(2))} {width(Some(3))} {width(None)}\")
",
        "10 20 20 30",
    );
}

#[test]
fn a_constant_array_arm_matches_the_optional_holding_an_equal_array() {
    assert_runs_with_output(
        "
const LIMITS = [1, 2, 3]

fn pick(held [int; 3]?) int
    match held
        LIMITS: 1
        None: 2
        _: 0

println(f\"{pick(Some([1, 2, 3]))} {pick(Some([3, 2, 1]))} {pick(None)}\")
",
        "1 0 2",
    );
}

#[test]
fn a_variant_arm_matches_the_optional_holding_that_variant() {
    assert_runs_with_output(
        "
enum Shape
    Circle(int)
    Dot

fn pick(o Shape?) int
    match o
        Shape.Circle(r): r
        Shape.Dot: 9
        _: 0

println(f\"{pick(Some(Shape.Circle(4)))} {pick(Some(Shape.Dot))} {pick(None)}\")
",
        "4 9 0",
    );
}

#[test]
fn a_regex_arm_matches_the_optional_holding_a_matching_string() {
    assert_runs_with_output(
        r#"
fn pick(o String?) int
    match o
        re"a+": 1
        _: 0

println(f"{pick(Some('aa'))} {pick(Some('b'))} {pick(None)}")
"#,
        "1 0 0",
    );
}

/// `if let` is a match of one arm, so a literal there compares with what the
/// optional holds too.
#[test]
fn an_if_let_literal_matches_the_optional_holding_it() {
    assert_runs_with_output(
        "
fn pick(o int?) int
    if let 5 = o
        return 1
    return 0

println(f\"{pick(Some(5))} {pick(Some(6))} {pick(None)}\")
",
        "1 0 0",
    );
}

#[test]
fn a_literal_at_an_optional_tuple_element_matches_the_element_it_holds() {
    assert_runs_with_output(
        "
fn pick(o int?, k int) int
    match (o, k)
        (5, n): n
        (None, n): n * 10
        (_, n): n * 100

println(f\"{pick(Some(5), 1)} {pick(None, 2)} {pick(Some(6), 3)}\")
",
        "1 20 300",
    );
}

#[test]
fn a_literal_in_an_optional_payload_matches_the_payload_it_holds() {
    assert_runs_with_output(
        "
enum Slot
    Held(int?)
    Empty

fn pick(s Slot) int
    match s
        Slot.Held(5): 1
        Slot.Held(None): 2
        _: 0

println(f\"{pick(Slot.Held(Some(5)))} {pick(Slot.Held(None))} {pick(Slot.Held(Some(6)))} {pick(Slot.Empty)}\")
",
        "1 2 0 0",
    );
}

#[test]
fn a_literal_inside_a_present_arm_over_a_nested_optional_matches_the_inner_value() {
    assert_runs_with_output(
        "
fn pick(o Option<int?>) int
    match o
        Some(5): 1
        Some(None): 2
        _: 0

println(f\"{pick(Some(Some(5)))} {pick(Some(None))} {pick(Some(Some(6)))} {pick(None)}\")
",
        "1 2 0 0",
    );
}

#[test]
fn a_guarded_literal_arm_matches_only_when_its_guard_holds() {
    assert_runs_with_output(
        "
fn pick(o int?, on bool) int
    match o
        5 if on: 1
        _: 0

println(f\"{pick(Some(5), true)} {pick(Some(5), false)} {pick(None, true)}\")
",
        "1 0 0",
    );
}

/// A literal compared with what the optional holds takes the payload's width,
/// as it does inside `Some`.
#[test]
fn a_literal_arm_takes_the_width_of_the_optional_payload() {
    assert_runs_with_output(
        "
fn pick(o i8?) int
    match o
        5: 1
        127: 2
        _: 0

let five i8 = 5
let low i8 = 127
println(f\"{pick(Some(five))} {pick(Some(low))} {pick(None)}\")
",
        "1 2 0",
    );
}

#[test]
fn a_literal_too_wide_for_the_optional_payload_is_refused_as_inside_present() {
    let program = "
fn pick(o i8?) int
    match o
        300: 1
        _: 0

println(f\"{pick(None)}\")
";
    let present = program.replace("300: 1", "Some(300): 1");
    let refused = assert_refused_at(program, "MER_TYP_068", "300: 1");
    let refused_present = assert_refused_at(&present, "MER_TYP_068", "Some(300): 1");
    assert_eq!(refused.message, refused_present.message);
}

#[test]
fn a_literal_of_another_type_is_refused_as_inside_present() {
    let program = "
fn pick(o int?) int
    match o
        \"a\": 1
        _: 0

println(f\"{pick(None)}\")
";
    let present = program.replace("\"a\": 1", "Some(\"a\"): 1");
    let refused = assert_refused_at(program, "MER_TYP_062", "\"a\": 1");
    let refused_present = assert_refused_at(&present, "MER_TYP_062", "Some(\"a\"): 1");
    assert_eq!(refused.message, refused_present.message);
    assert_eq!(
        refused.message,
        "Pattern type mismatch: expected int, got String"
    );
}

/// A literal covers one value the optional can hold, so the other values
/// still need an arm.
#[test]
fn literal_arms_beside_absent_still_need_a_catch_all() {
    assert_compiler_error(
        "
fn pick(o int?) int
    match o
        5: 1
        None: 0

println(f\"{pick(None)}\")
",
        "Non-exhaustive match on Option. Missing variants: Some",
    );
}

/// `true` and `false` over a `bool?` cover every value it can hold.
#[test]
fn both_booleans_and_absent_cover_an_optional_bool() {
    assert_runs_with_output(
        "
fn pick(o bool?) int
    match o
        true: 1
        false: 2
        None: 0

println(f\"{pick(Some(true))} {pick(Some(false))} {pick(None)}\")
",
        "1 2 0",
    );
}
