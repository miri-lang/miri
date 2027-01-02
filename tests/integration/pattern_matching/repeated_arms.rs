// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An arm that matches exactly what an earlier arm matches never runs, and is
//! refused, however it is spelled: a constant stands for the value it holds,
//! and a value matched where an optional is held stands for `Some(value)`, so
//! `CELL:` beside `1:` and `Some(5):` beside `5:` are the same arm written
//! twice. Two constants holding one array, `ROW:` beside `COL:`, are one arm
//! too. A guarded arm can fail its guard, so it repeats nothing and nothing
//! repeats it.

use super::utils::*;

/// Asserts `code` is refused, and only refused, with MER_PAR_010 at the first
/// line containing `marker`, saying `message`, beside a note pointing at the
/// first line containing `earlier`, the arm it repeats, saying `note`.
fn assert_repeats(code: &str, (marker, message): (&str, &str), (earlier, note): (&str, &str)) {
    let diagnostic = assert_only_refusal("MER_PAR_010", code, marker, message);
    let line = (code.lines().position(|line| line.contains(earlier)))
        .map(|index| index + 1)
        .unwrap_or_else(|| panic!("'{earlier}' is in the program:\n{code}"));
    let related = diagnostic.related.first();
    assert_eq!(
        related.map(|note| (note.message.as_str(), note.line)),
        Some((note, Some(line))),
        "the refusal points at the arm it repeats: {diagnostic:#?}"
    );
}

#[test]
fn a_literal_arm_over_an_optional_repeats_its_present_spelling() {
    assert_repeats(
        "
fn pick(o int?) int
    match o
        Some(5): 1
        5: 2
        _: 0
",
        ("5: 2", "this arm repeats 'Some(5)', so it never runs"),
        ("Some(5): 1", "first matched here, by 'Some(5)'"),
    );
}

#[test]
fn a_present_arm_repeats_the_literal_arm_before_it() {
    assert_repeats(
        "
fn pick(o int?) int
    match o
        5: 1
        Some(5): 2
        _: 0
",
        ("Some(5): 2", "this arm repeats 'Some(5)', so it never runs"),
        ("5: 1", "first matched here, by '5'"),
    );
}

#[test]
fn a_literal_arm_repeats_the_constant_arm_before_it() {
    assert_repeats(
        "
const CELL = 1

fn kind(n int) int
    match n
        CELL: 1
        1: 2
        _: 0
",
        ("1: 2", "this arm repeats '1', so it never runs"),
        ("CELL: 1", "first matched here, by 'CELL'"),
    );
}

#[test]
fn two_constants_holding_one_value_are_one_arm() {
    assert_repeats(
        "
const CELL = 1
const UNIT = 1

fn kind(n int) int
    match n
        CELL: 1
        UNIT: 2
        _: 0
",
        ("UNIT: 2", "this arm repeats '1', so it never runs"),
        ("CELL: 1", "first matched here, by 'CELL'"),
    );
}

#[test]
fn a_typed_constant_repeats_the_literal_it_holds() {
    assert_repeats(
        "
const WIDE i64 = 300

fn kind(n i64) int
    match n
        300: 1
        WIDE: 2
        _: 0
",
        ("WIDE: 2", "this arm repeats '300', so it never runs"),
        ("300: 1", "first matched here, by '300'"),
    );
}

#[test]
fn an_alternative_repeats_another_in_its_own_arm() {
    assert_repeats(
        "
fn pick(o int?) int
    match o
        5 | Some(5): 1
        _: 0
",
        (
            "5 | Some(5)",
            "this alternative repeats 'Some(5)', so it never matches",
        ),
        ("5 | Some(5)", "first matched here, by '5'"),
    );
}

#[test]
fn an_alternative_repeats_an_earlier_arm() {
    assert_repeats(
        "
const CELL = 1

fn kind(n int) int
    match n
        CELL: 1
        2 | 1: 2
        _: 0
",
        (
            "2 | 1: 2",
            "this alternative repeats '1', so it never matches",
        ),
        ("CELL: 1", "first matched here, by 'CELL'"),
    );
}

#[test]
fn a_tuple_element_over_an_optional_repeats_its_present_spelling() {
    assert_repeats(
        "
fn pick(o int?, n int) int
    match (o, n)
        (Some(1), 2): 1
        (1, 2): 2
        _: 0
",
        (
            "(1, 2): 2",
            "this arm repeats '(Some(1), 2)', so it never runs",
        ),
        ("(Some(1), 2): 1", "first matched here, by '(Some(1), 2)'"),
    );
}

#[test]
fn a_payload_naming_a_constant_repeats_the_literal_payload() {
    assert_repeats(
        "
const CELL = 1

enum Crate
    Full(int)
    Empty

fn pick(c Crate) int
    match c
        Crate.Full(1): 1
        Crate.Full(CELL): 2
        _: 0
",
        (
            "Crate.Full(CELL): 2",
            "this arm repeats 'Crate.Full(1)', so it never runs",
        ),
        ("Crate.Full(1): 1", "first matched here, by 'Crate.Full(1)'"),
    );
}

#[test]
fn an_optional_payload_repeats_its_present_spelling() {
    assert_repeats(
        "
enum Slot
    Held(int?)
    Empty

fn pick(s Slot) int
    match s
        Slot.Held(Some(1)): 1
        Slot.Held(1): 2
        _: 0
",
        (
            "Slot.Held(1): 2",
            "this arm repeats 'Slot.Held(Some(1))', so it never runs",
        ),
        (
            "Slot.Held(Some(1)): 1",
            "first matched here, by 'Slot.Held(Some(1))'",
        ),
    );
}

#[test]
fn a_string_constant_repeats_the_string_it_holds() {
    assert_repeats(
        "
const NAME = \"ada\"

fn greet(s String) int
    match s
        NAME: 1
        \"ada\": 2
        _: 0
",
        ("\"ada\": 2", "this arm repeats '\"ada\"', so it never runs"),
        ("NAME: 1", "first matched here, by 'NAME'"),
    );
}

#[test]
fn a_string_over_an_optional_repeats_its_present_spelling() {
    assert_repeats(
        "
fn greet(s String?) int
    match s
        \"ada\": 1
        Some(\"ada\"): 2
        _: 0
",
        (
            "Some(\"ada\"): 2",
            "this arm repeats 'Some(\"ada\")', so it never runs",
        ),
        ("\"ada\": 1", "first matched here, by '\"ada\"'"),
    );
}

/// The parser refuses a pattern spelled twice before the checker could, and
/// the checker never reports it a second time.
#[test]
fn a_pattern_spelled_twice_is_refused_once() {
    assert_only_refusal(
        "MER_PAR_010",
        "
fn kind(n int) int
    match n
        5: 1
        5: 2
        _: 0
",
        "5: 2",
        "Duplicate Match Pattern",
    );
}

#[test]
fn a_guarded_arm_repeats_nothing() {
    assert_runs_with_output(
        "
const CELL = 5

fn pick(o int?, flag bool) int
    match o
        Some(5) if flag: 1
        5: 2
        _: 0

fn kind(n int, flag bool) int
    match n
        CELL if flag: 1
        5: 2
        _: 0

println(f\"{pick(Some(5), true)} {pick(Some(5), false)} {kind(5, true)} {kind(5, false)}\")
",
        "1 2 1 2",
    );
}

#[test]
fn an_arm_repeated_after_a_guarded_one_still_runs() {
    assert_runs_with_output(
        "
fn pick(o int?, flag bool) int
    match o
        5 if flag: 1
        5: 2
        _: 0

println(f\"{pick(Some(5), true)} {pick(Some(5), false)} {pick(None, true)}\")
",
        "1 2 0",
    );
}

#[test]
fn arms_that_compare_different_values_are_not_repeats() {
    assert_runs_with_output(
        "
const CELL = 1

fn pick(o int?) int
    match o
        Some(CELL): 1
        2: 2
        None: 3
        _: 0

println(f\"{pick(Some(1))} {pick(Some(2))} {pick(None)} {pick(Some(4))}\")
",
        "1 2 3 0",
    );
}

#[test]
fn two_array_constants_holding_one_value_are_one_arm() {
    assert_repeats(
        "
const ROW = [1, 2]
const COL = [1, 2]

fn pick(a [int; 2]) int
    match a
        ROW: 1
        COL: 2
        _: 0
",
        ("COL: 2", "this arm repeats '[1, 2]', so it never runs"),
        ("ROW: 1", "first matched here, by 'ROW'"),
    );
}

#[test]
fn an_array_constant_naming_another_repeats_it() {
    assert_repeats(
        "
const ROW = [1, 2]
const COPY = ROW

fn pick(a [int; 2]) int
    match a
        COPY: 1
        ROW: 2
        _: 0
",
        ("ROW: 2", "this arm repeats '[1, 2]', so it never runs"),
        ("COPY: 1", "first matched here, by 'COPY'"),
    );
}

#[test]
fn an_alternative_repeats_an_array_constant_in_its_own_arm() {
    assert_repeats(
        "
const ROW = [1, 2]
const COL = [1, 2]

fn pick(a [int; 2]) int
    match a
        ROW | COL: 1
        _: 0
",
        (
            "ROW | COL",
            "this alternative repeats '[1, 2]', so it never matches",
        ),
        ("ROW | COL", "first matched here, by 'ROW'"),
    );
}

#[test]
fn a_tuple_naming_an_array_constant_repeats_a_tuple_constant_holding_it() {
    assert_repeats(
        "
const ROW = [1, 2]
const PAIR = ([1, 2], 3)

fn pick(t ([int; 2], int)) int
    match t
        PAIR: 1
        (ROW, 3): 2
        _: 0
",
        (
            "(ROW, 3): 2",
            "this arm repeats '([1, 2], 3)', so it never runs",
        ),
        ("PAIR: 1", "first matched here, by 'PAIR'"),
    );
}

#[test]
fn nested_array_constants_holding_one_value_are_one_arm() {
    assert_repeats(
        "
const GRID = [[1, 2], [3, 4]]
const BOARD = [[1, 2], [3, 4]]

fn pick(g [[int; 2]; 2]) int
    match g
        GRID: 1
        BOARD: 2
        _: 0
",
        (
            "BOARD: 2",
            "this arm repeats '[[1, 2], [3, 4]]', so it never runs",
        ),
        ("GRID: 1", "first matched here, by 'GRID'"),
    );
}

#[test]
fn an_array_constant_over_an_optional_repeats_its_present_spelling() {
    assert_repeats(
        "
const ROW = [1, 2]
const COL = [1, 2]

fn pick(held [int; 2]?) int
    match held
        Some(ROW): 1
        COL: 2
        _: 0
",
        (
            "COL: 2",
            "this arm repeats 'Some([1, 2])', so it never runs",
        ),
        ("Some(ROW): 1", "first matched here, by 'Some(ROW)'"),
    );
}

#[test]
fn array_constants_holding_different_values_are_not_repeats() {
    assert_runs_with_output(
        "
const ROW = [1, 2]
const COL = [2, 1]
const PAIR = ([1, 2], 3)

fn pick(a [int; 2]) int
    match a
        ROW: 1
        COL: 2
        _: 0

fn pair(t ([int; 2], int)) int
    match t
        PAIR: 1
        (ROW, 4): 2
        (COL, 3): 3
        _: 0

println(f\"{pick([1, 2])} {pick([2, 1])} {pick([3, 3])}\")
println(f\"{pair(([1, 2], 3))} {pair(([1, 2], 4))} {pair(([2, 1], 3))} {pair(([2, 1], 4))}\")
",
        "1 2 0\n1 2 3 0",
    );
}

/// An `f32` constant holds the number it is written with rounded to `f32`,
/// so beside an arm comparing with that number at `f64` it is another arm.
#[test]
fn an_f32_constant_beside_the_wide_number_it_rounds_is_another_arm() {
    assert_runs_with_output(
        "
const X f32 = 1.1

fn pick(a f64) int
    match a
        X: 1
        1.1: 2
        _: 0

let single f32 = 1.1
println(f\"{pick(1.1)} {pick(single as f64)} {pick(2.0)}\")
",
        "2 1 0",
    );
}

/// Two `f32` constants written with different numbers that round to one
/// `f32` hold one value, so the second arm repeats the first.
#[test]
fn f32_constants_rounding_to_one_value_repeat() {
    assert_repeats(
        "
const X f32 = 1.1
const Y f32 = 1.1000000001

fn pick(a f64) int
    match a
        X: 1
        Y: 2
        _: 0
",
        ("Y: 2", "this arm repeats '1.1', so it never runs"),
        ("X: 1", "first matched here, by 'X'"),
    );
}

/// Over an `f32` a written number is compared as the `f32` it rounds to, so
/// two numbers rounding to one value are one arm, and so are a number and a
/// constant holding the value it rounds to, declared with a type or without.
#[test]
fn numbers_rounding_to_one_f32_repeat_over_an_f32() {
    for (first, second) in [
        ("1.1", "1.1000000001"),
        ("1.1", "WIDE"),
        ("SINGLE", "1.1"),
        ("WIDE", "SINGLE"),
        ("1.1", "NEAR"),
    ] {
        assert_repeats(
            &format!(
                "
const WIDE = 1.1
const NEAR = 1.1000000001
const SINGLE f32 = 1.1

fn pick(a f32) int
    match a
        {first}: 10
        {second}: 20
        _: 0
"
            ),
            (
                &format!("{second}: 20"),
                "this arm repeats '1.1', so it never runs",
            ),
            (
                &format!("{first}: 10"),
                &format!("first matched here, by '{first}'"),
            ),
        );
    }
}

/// The same two numbers are two values at `float`, and two arms.
#[test]
fn numbers_rounding_to_one_f32_are_two_arms_over_a_float() {
    assert_runs_with_output(
        "
const NEAR = 1.1000000001

fn pick(a float) int
    match a
        1.1: 1
        NEAR: 2
        _: 0

println(f\"{pick(1.1)} {pick(1.1000000001)}\")
",
        "1 2",
    );
}

/// `==` says the two zeros are equal, so an arm comparing with either matches
/// both.
#[test]
fn the_two_zeros_are_one_arm() {
    for subject in ["f32", "float"] {
        assert_repeats(
            &format!(
                "
const BELOW = -0.0

fn pick(a {subject}) int
    match a
        0.0: 1
        BELOW: 2
        _: 0
"
            ),
            ("BELOW: 2", "this arm repeats '-0.0', so it never runs"),
            ("0.0: 1", "first matched here, by '0.0'"),
        );
    }
}

#[test]
fn a_guarded_array_constant_arm_repeats_nothing() {
    assert_runs_with_output(
        "
const ROW = [1, 2]
const COL = [1, 2]

fn pick(a [int; 2], flag bool) int
    match a
        ROW if flag: 1
        COL: 2
        _: 0

println(f\"{pick([1, 2], true)} {pick([1, 2], false)} {pick([3, 3], true)}\")
",
        "1 2 0",
    );
}
