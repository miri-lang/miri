// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An integer literal written as a pattern takes the integer type it is
//! matched against, as `let x u8 = 0` takes the declared one: a literal that
//! type holds is accepted and compared at that width, and one it cannot hold
//! is refused with the range diagnostic a binding gets.

use super::utils::*;

/// A program classifying values of the integer type `ty` by literal arms at
/// zero and at the type's largest value `max`, which prints one word per
/// value: the arm each value took.
fn width_program(ty: &str, max: &str) -> String {
    format!(
        r#"
fn classify(x {ty}) String
    match x
        0: "zero"
        {max}: "max"
        default: "other"

fn main()
    let a {ty} = 0
    let b {ty} = {max}
    let c {ty} = 7
    println(f"{{classify(a)}} {{classify(b)}} {{classify(c)}}")
"#
    )
}

/// A program matching the integer type `ty` against the literal `written`,
/// one past the largest value the type holds.
fn out_of_range_program(ty: &str, written: &str) -> String {
    format!(
        r#"
fn classify(x {ty}) String
    match x
        {written}: "past"
        default: "other"

fn main()
    let a {ty} = 0
    println(classify(a))
"#
    )
}

fn assert_width_arms_run(ty: &str, max: &str) {
    assert_runs_with_output(&width_program(ty, max), "zero max other");
}

fn assert_width_arm_refused(ty: &str, written: &str, max: &str) {
    assert_only_refusal(
        "MER_TYP_068",
        &out_of_range_program(ty, written),
        &format!("{written}: \"past\""),
        &format!("Integer literal '{written}' is out of range for {ty} (max {max})"),
    );
}

#[test]
fn literal_arms_on_a_u8_subject_compare_at_its_width() {
    assert_width_arms_run("u8", "255");
}

#[test]
fn literal_arms_on_an_i8_subject_compare_at_its_width() {
    assert_width_arms_run("i8", "127");
}

#[test]
fn literal_arms_on_a_u16_subject_compare_at_its_width() {
    assert_width_arms_run("u16", "65535");
}

#[test]
fn literal_arms_on_an_i16_subject_compare_at_its_width() {
    assert_width_arms_run("i16", "32767");
}

#[test]
fn literal_arms_on_a_u32_subject_compare_at_its_width() {
    assert_width_arms_run("u32", "4294967295");
}

#[test]
fn literal_arms_on_an_i32_subject_compare_at_its_width() {
    assert_width_arms_run("i32", "2147483647");
}

#[test]
fn literal_arms_on_a_u64_subject_compare_at_its_width() {
    assert_width_arms_run("u64", "18446744073709551615");
}

#[test]
fn literal_arms_on_an_i64_subject_compare_at_its_width() {
    assert_width_arms_run("i64", "9223372036854775807");
}

#[test]
fn a_literal_arm_past_u8_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("u8", "256", "255");
}

#[test]
fn a_literal_arm_past_i8_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("i8", "128", "127");
}

#[test]
fn a_literal_arm_past_u16_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("u16", "65536", "65535");
}

#[test]
fn a_literal_arm_past_i16_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("i16", "32768", "32767");
}

#[test]
fn a_literal_arm_past_u32_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("u32", "4294967296", "4294967295");
}

#[test]
fn a_literal_arm_past_i32_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("i32", "2147483648", "2147483647");
}

#[test]
fn a_literal_arm_past_u64_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("u64", "18446744073709551616", "18446744073709551615");
}

#[test]
fn a_literal_arm_past_i64_is_refused_with_the_range_diagnostic() {
    assert_width_arm_refused("i64", "9223372036854775808", "9223372036854775807");
}

#[test]
fn a_u32_subject_narrowed_by_a_cast_matches_its_largest_value() {
    assert_runs_with_output(
        r#"
fn main()
    let i = 4294967295
    let wide = i as u32
    let narrow = 5 as u32
    let a = match wide
        4294967295: 1
        default: 0
    let b = match narrow
        4294967295: 1
        default: 0
    println(f"{a} {b}")
"#,
        "1 0",
    );
}

#[test]
fn a_u64_arm_above_the_largest_i64_matches_only_its_own_value() {
    assert_runs_with_output(
        r#"
fn classify(x u64) String
    match x
        9223372036854775808: "half"
        18446744073709551614: "below max"
        default: "other"

fn main()
    let half u64 = 9223372036854775808
    let below u64 = 18446744073709551614
    let top u64 = 18446744073709551615
    let low u64 = 9223372036854775807
    println(f"{classify(half)} {classify(below)} {classify(top)} {classify(low)}")
"#,
        "half below max other other",
    );
}

#[test]
fn many_literal_arms_on_a_u64_subject_dispatch_above_the_largest_i64() {
    assert_runs_with_output(
        r#"
fn classify(x u64) int
    match x
        1: 1
        2: 2
        3: 3
        9223372036854775808: 4
        18446744073709551615: 5
        default: 0

fn main()
    let a u64 = 18446744073709551615
    let b u64 = 9223372036854775808
    let c u64 = 3
    let d u64 = 9223372036854775807
    println(f"{classify(a)} {classify(b)} {classify(c)} {classify(d)}")
"#,
        "5 4 3 0",
    );
}

#[test]
fn a_literal_in_a_narrow_variant_payload_is_matched_at_the_payload_width() {
    assert_runs_with_output(
        r#"
enum Col
    Byte(u8, i16, int)

fn describe(c Col) String
    match c
        Col.Byte(0, s, n): f"zero {s} {n}"
        Col.Byte(255, s, n): f"max {s} {n}"
        Col.Byte(b, s, n): f"{b} {s} {n}"

fn main()
    println(f"{describe(Col.Byte(0, 5, 7))}; {describe(Col.Byte(255, 1, 2))}; {describe(Col.Byte(9, 3, 4))}")
"#,
        "zero 5 7; max 1 2; 9 3 4",
    );
}

#[test]
fn a_literal_past_a_variant_payload_width_is_refused_with_the_range_diagnostic() {
    assert_only_refusal(
        "MER_TYP_068",
        r#"
enum Col
    Byte(u8, i16, int)

fn main()
    let c = Col.Byte(0, 5, 7)
    match c
        Col.Byte(300, s, n): println(f"big {s} {n}")
        Col.Byte(b, s, n): println(f"{b} {s} {n}")
"#,
        "Col.Byte(300, s, n)",
        "Integer literal '300' is out of range for u8 (max 255)",
    );
}

#[test]
fn a_literal_inside_some_on_an_optional_u8_is_matched_at_u8() {
    assert_runs_with_output(
        r#"
fn describe(x u8?) String
    match x
        Some(3): "three"
        Some(255): "max"
        Some(v): f"other {v}"
        None: "none"

fn main()
    let a u8 = 3
    let b u8 = 255
    let c u8 = 4
    println(f"{describe(Some(a))} {describe(Some(b))} {describe(Some(c))} {describe(None)}")
"#,
        "three max other 4 none",
    );
}

#[test]
fn a_literal_inside_some_past_u8_is_refused_with_the_range_diagnostic() {
    assert_only_refusal(
        "MER_TYP_068",
        r#"
fn describe(x u8?) String
    match x
        Some(256): "past"
        Some(v): f"other {v}"
        None: "none"

fn main()
    let a u8 = 3
    println(describe(Some(a)))
"#,
        "Some(256)",
        "Integer literal '256' is out of range for u8 (max 255)",
    );
}

#[test]
fn literals_inside_a_tuple_pattern_take_each_element_width() {
    assert_runs_with_output(
        r#"
fn describe(p (u8, u16)) String
    match p
        (255, 65535): "both max"
        (0, n): f"zero then {n}"
        (a, b): f"{a} {b}"

fn main()
    let a u8 = 255
    let b u16 = 65535
    let c u8 = 0
    let d u16 = 9
    println(f"{describe((a, b))}; {describe((c, d))}; {describe((a, d))}")
"#,
        "both max; zero then 9; 255 9",
    );
}

#[test]
fn a_literal_inside_a_tuple_pattern_past_its_element_width_is_refused() {
    assert_only_refusal(
        "MER_TYP_068",
        r#"
fn describe(p (u8, u16)) String
    match p
        (1, 65536): "past"
        (a, b): f"{a} {b}"

fn main()
    let a u8 = 1
    let b u16 = 2
    println(describe((a, b)))
"#,
        "(1, 65536)",
        "Integer literal '65536' is out of range for u16 (max 65535)",
    );
}

#[test]
fn literal_alternatives_on_a_u8_subject_compare_at_its_width() {
    assert_runs_with_output(
        r#"
fn classify(x u8) String
    match x
        1 | 2: "small"
        200 | 255: "large"
        default: "other"

fn main()
    let a u8 = 2
    let b u8 = 255
    let c u8 = 3
    println(f"{classify(a)} {classify(b)} {classify(c)}")
"#,
        "small large other",
    );
}

#[test]
fn a_literal_alternative_past_u8_is_refused_with_the_range_diagnostic() {
    assert_only_refusal(
        "MER_TYP_068",
        r#"
fn classify(x u8) String
    match x
        1 | 300: "small"
        default: "other"

fn main()
    let a u8 = 2
    println(classify(a))
"#,
        "1 | 300",
        "Integer literal '300' is out of range for u8 (max 255)",
    );
}
