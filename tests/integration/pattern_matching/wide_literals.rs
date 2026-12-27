// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Literal patterns on 128-bit subjects: every case is compared at the full
//! width, so a value above 2^64 matches only itself and never its low word.

use super::utils::*;

#[test]
fn test_wide_i128_literal_matches() {
    assert_runs_with_output(
        r#"
fn main()
    let y i128 = 5
    let r = match y
        5: "hit"
        default: "miss"
    println(r)
"#,
        "hit",
    );
}

#[test]
fn test_wide_i128_literal_falls_to_default() {
    assert_runs_with_output(
        r#"
fn main()
    let y i128 = 6
    let r = match y
        5: "hit"
        default: "miss"
    println(r)
"#,
        "miss",
    );
}

#[test]
fn test_wide_i128_literal_above_two_to_the_64_compares_high_word() {
    assert_runs_with_output(
        r#"
fn main()
    let y i128 = 18446744073709551621
    let low = match y
        5: "low word"
        default: "full width"
    let full = match y
        18446744073709551621: "hit"
        default: "miss"
    println(f"{low} {full}")
"#,
        "full width hit",
    );
}

#[test]
fn test_wide_i128_literal_near_max() {
    assert_runs_with_output(
        r#"
fn main()
    let y i128 = 170141183460469231731687303715884105727
    let r = match y
        170141183460469231731687303715884105726: "one below"
        170141183460469231731687303715884105727: "max"
        default: "miss"
    println(r)
"#,
        "max",
    );
}

#[test]
fn test_wide_i128_many_arms_match() {
    assert_runs_with_output(
        r#"
fn name(y i128) String
    return match y
        1: "one"
        2: "two"
        3: "three"
        4: "four"
        5: "five"
        18446744073709551616: "two to the 64"
        170141183460469231731687303715884105727: "max"
        default: "other"

fn main()
    println(f"{name(3)} {name(18446744073709551616)} {name(170141183460469231731687303715884105727)} {name(0)}")
"#,
        "three two to the 64 max other",
    );
}

#[test]
fn test_wide_u128_literal_pattern_is_refused_like_any_unsigned_subject() {
    assert_compiler_error(
        r#"
fn main()
    let y u128 = 340282366920938463463374607431768211455
    let r = match y
        340282366920938463463374607431768211455: "max"
        default: "miss"
    println(r)
"#,
        "Pattern type mismatch: expected u128",
    );
}
