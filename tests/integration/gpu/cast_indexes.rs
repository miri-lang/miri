// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A cast keeps an index's form only where its type holds every value the
//! index takes. A narrowing cast wraps (`256 as u8` is 0), so `out[i as u8]`
//! over `0..512` reaches element 0 from threads 0 and 256 and is refused,
//! while over `0..256` the cast changes nothing and the write is one per
//! thread. A cast to a type that holds every value of the one cast from
//! keeps the form whatever the range, and a cast of a value every thread
//! shares stays shared. Where the range is not known while the body is
//! checked, a narrowing cast leaves the index no form.

use super::guarded_writes::{pass, refusal};
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::assert_refused_at;

const CAST_REASON: &str = "casts to a type that may not hold it";

#[test]
fn an_index_a_narrowing_cast_wraps_is_refused() {
    let body = "        out[i as u8] = 7\n";
    let (message, _) = refusal(&pass("i in 0..512", body), "out[i as u8] = 7");
    assert!(message.contains(CAST_REASON), "{message}");
}

#[test]
fn an_index_a_narrowing_cast_holds_whole_is_accepted() {
    let body = "        out[i as u16] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..16", body));
}

#[test]
fn an_index_a_cast_pushes_past_its_type_is_refused() {
    let body = "        out[(i + 300) as u8] = 7\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[(i + 300) as u8] = 7");
    assert!(message.contains(CAST_REASON), "{message}");
}

#[test]
fn a_guard_a_narrowing_cast_wraps_pins_nothing() {
    let body = "        if i as u8 == 0\n            out[0] = 7\n";
    refusal(&pass("i in 0..512", body), "out[0] = 7");
}

#[test]
fn a_guard_a_narrowing_cast_holds_whole_pins_the_coordinate() {
    let body = "        if i as u8 == 0\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..16", body));
}

#[test]
fn a_cast_to_the_coordinates_own_type_keeps_the_index_over_a_run_time_range() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..n
        out[i as int] = 7

fn main()
    run(8)
",
    );
}

#[test]
fn a_narrowing_cast_over_a_run_time_range_is_refused() {
    let program = "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..n
        out[i as i32] = 7

fn main()
    run(8)
";
    let refusal = assert_refused_at(program, super::guarded_writes::RACE_CODE, "out[i as i32]");
    assert!(refusal.message.contains(CAST_REASON), "{}", refusal.message);
}

#[test]
fn a_cast_narrowing_within_the_range_then_widening_keeps_the_index() {
    let body = "        let k = i as u8\n        out[k as u16] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..16", body));
}

#[test]
fn a_widening_cast_keeps_a_form_no_range_bounds() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 600>()
    gpu forall i in 0..16
        let m = n as u8
        out[(i as u16) + (m as u16)] = 7

fn main()
    run(8)
",
    );
}

#[test]
fn a_cast_of_a_value_every_thread_shares_stays_shared() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 64>()
    gpu forall i in 0..8
        let m = n as u8
        out[i + m] = 7

fn main()
    run(8)
",
    );
}

#[test]
fn a_read_through_a_cast_that_wraps_beside_a_write_is_refused() {
    let body = "        out[i] = out[(i + 1) as u8]\n";
    let (message, _) = refusal(&pass("i in 0..512", body), "out[i] = out[(i + 1) as u8]");
    assert!(message.contains("is not an affine form"), "{message}");
}

#[test]
fn a_kernel_index_narrowed_by_a_cast_is_refused_in_the_kernel() {
    let program = "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    dst[kernel.global_idx.x as u8] = 1

fn main()
    gpu var out = Array<int, 256>()
    fill(out).launch(Dim3(4, 1, 1), Dim3(32, 1, 1))
";
    let (message, _) = refusal(program, "dst[kernel.global_idx.x as u8] = 1");
    assert!(message.contains(CAST_REASON), "{message}");
}

#[test]
fn an_inline_narrowing_cast_of_a_shared_value_stays_shared() {
    assert_gpu_wgsl_valid(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 600>()
    gpu forall i in 0..16
        out[(i as u16) + (n as u16)] = 7

fn main()
    run(8)
",
    );
}

#[test]
fn two_casts_of_shared_values_are_not_read_as_one_value() {
    assert_refused_at(
        "
use system.gpu

fn run(n int, m int)
    gpu var out = Array<int, 600>()
    gpu forall i in 0..16
        out[(i as u16) + (n as u16)] = 7
        out[(i as u16) + (m as u16)] = 8

fn main()
    run(8, 9)
",
        super::guarded_writes::RACE_CODE,
        "out[(i as u16) + (m as u16)] = 8",
    );
}
