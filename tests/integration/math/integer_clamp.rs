// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `clamp` takes every number type `min` and `max` take, the integers
//! included, and returns its argument's type: a value below the range is the
//! low bound, one above it the high bound, and one inside it, the bounds
//! included, is itself.

use super::super::gpu::device::assert_gpu_runs_with_output;
use super::super::gpu::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use super::super::utils::*;

/// The program printing `clamp` of each of `values` into `low..=high`, all
/// bindings of the type `ty`, on one line.
fn clamped(ty: &str, low: &str, high: &str, values: &[&str]) -> String {
    let bindings: String = values
        .iter()
        .enumerate()
        .map(|(i, value)| format!("    let v{i} {ty} = {value}\n"))
        .collect();
    let calls: Vec<String> = (0..values.len())
        .map(|i| format!("{{clamp(v{i}, low, high)}}"))
        .collect();
    format!(
        r#"
use system.io
use system.math

fn main()
    let low {ty} = {low}
    let high {ty} = {high}
{bindings}    println(f"{}")
"#,
        calls.join(" ")
    )
}

/// `clamp` of a value below, inside, above, at the low bound and at the high
/// bound of `low..=high`, in that order, prints `low inside high low high`.
fn assert_clamps(ty: &str, low: &str, high: &str, below: &str, inside: &str, above: &str) {
    assert_runs_with_output(
        &clamped(ty, low, high, &[below, inside, above, low, high]),
        &format!("{low} {inside} {high} {low} {high}"),
    );
}

#[test]
fn clamp_of_an_i32_keeps_it_in_range() {
    assert_clamps("i32", "-5", "9", "-12", "3", "12");
    assert_clamps("i32", "-2147483648", "0", "-2147483648", "-1", "2147483647");
}

#[test]
fn clamp_of_an_i64_keeps_it_in_range() {
    assert_clamps(
        "i64",
        "-5000000000",
        "5000000000",
        "-9223372036854775808",
        "-7",
        "9223372036854775807",
    );
}

#[test]
fn clamp_of_a_u8_keeps_it_in_range() {
    assert_clamps("u8", "10", "200", "3", "128", "255");
}

/// Unsigned values with the top bit set are the larger ones, not negatives.
#[test]
fn clamp_of_a_u32_orders_values_above_the_sign_bit_as_unsigned() {
    assert_clamps("u32", "5", "3000000000", "1", "2147483648", "4294967295");
}

#[test]
fn clamp_of_an_int_keeps_it_in_range() {
    assert_clamps("int", "-5", "9", "-12", "3", "12");
}

/// The widest integers `min` and `max` take, `clamp` takes too.
#[test]
fn clamp_of_a_128_bit_integer_keeps_it_in_range() {
    assert_clamps(
        "i128",
        "-18446744073709551616",
        "18446744073709551616",
        "-170141183460469231731687303715884105728",
        "-1",
        "170141183460469231731687303715884105727",
    );
    assert_clamps(
        "u128",
        "18446744073709551615",
        "170141183460469231731687303715884105728",
        "1",
        "18446744073709551616",
        "340282366920938463463374607431768211455",
    );
}

/// `clamp` of an integer is the argument's type, so it binds where that type
/// is written without a conversion.
#[test]
fn clamp_of_an_integer_is_the_integer_type() {
    assert_runs_with_output(
        r#"
use system.io
use system.math

fn main()
    let x u8 = 250
    let y u8 = clamp(x, 0, 100)
    println(f"{y}")
"#,
        "100",
    );
}

/// Float arguments clamp as before, at their own width.
#[test]
fn clamp_of_a_float_is_unchanged() {
    assert_runs_with_output(
        r#"
use system.io
use system.math

fn main()
    let f float = 2.5
    let g f32 = -0.25
    let h f32 = clamp(g, 0.0, 1.0)
    println(f"{clamp(f, 0.0, 1.0)} {clamp(0.5, 0.0, 1.0)} {clamp(-3.0, -1.0, 1.0)} {h}")
"#,
        "1.0 0.5 -1.0 0.0",
    );
}

/// `clamp`'s three arguments are one type, as every set-bounded `system.math`
/// function's are: an `i32` beside an `int` is refused with the conversion
/// that repairs it, where `min` and `max` would combine them at `int`.
#[test]
fn clamp_of_integers_at_two_widths_is_refused() {
    assert_compiler_error(
        r#"
use system.math

fn main()
    let x i32 = 12
    let n int = 9
    let c = clamp(x, 0, n)
"#,
        "expected i32, got int",
    );
}

/// A value that is not a number is refused at the call.
#[test]
fn clamp_of_a_bool_is_refused() {
    assert_compiler_error(
        r#"
use system.math

fn main()
    let c = clamp(true, false, true)
"#,
        "bool is not one of the types",
    );
}

/// The integer program a kernel clamps in.
const KERNEL_CLAMP_I32: &str = "
use system.math

fn main()
    let lo i32 = -5
    let hi i32 = 9
    gpu let a = [-12 as i32, -5 as i32, 3 as i32, 9 as i32, 12 as i32]
    gpu var dst = [0 as i32, 0 as i32, 0 as i32, 0 as i32, 0 as i32]
    gpu forall i in 0..5
        dst[i] = clamp(a[i], lo, hi)
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]} {result[3]} {result[4]}')
";

/// The kernel calls the device's own `clamp` on the integer buffer, and the
/// shader validates.
#[test]
fn clamp_of_an_i32_in_a_kernel_emits_wgsl_clamp() {
    let wgsl = compile_to_wgsl(KERNEL_CLAMP_I32);
    assert!(wgsl.contains("clamp("), "{wgsl}");
    assert_gpu_wgsl_valid(KERNEL_CLAMP_I32);
}

#[test]
fn clamp_of_a_u32_in_a_kernel_emits_valid_wgsl() {
    assert_gpu_wgsl_valid(
        "
use system.math

fn main()
    let lo u32 = 5
    let hi u32 = 3000000000
    gpu let a = [1 as u32, 2147483648 as u32, 4294967295 as u32]
    gpu var dst = [0 as u32, 0 as u32, 0 as u32]
    gpu forall i in 0..3
        dst[i] = clamp(a[i], lo, hi)
",
    );
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn clamp_of_an_i32_in_a_kernel_keeps_it_in_range_gpu() {
    assert_gpu_runs_with_output(KERNEL_CLAMP_I32, "-5 -5 3 9 9");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn clamp_of_a_u32_in_a_kernel_orders_values_as_unsigned_gpu() {
    assert_gpu_runs_with_output(
        "
use system.math

fn main()
    let lo u32 = 5
    let hi u32 = 3000000000
    gpu let a = [1 as u32, 2147483648 as u32, 4294967295 as u32, 5 as u32, 3000000000 as u32]
    gpu var dst = [0 as u32, 0 as u32, 0 as u32, 0 as u32, 0 as u32]
    gpu forall i in 0..5
        dst[i] = clamp(a[i], lo, hi)
    let result = dst
    println(f'{result[0]} {result[1]} {result[2]} {result[3]} {result[4]}')
",
        "5 2147483648 3000000000 5 3000000000",
    );
}
