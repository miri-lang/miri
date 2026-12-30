// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which ranges a `gpu forall` covers.
//!
//! A range is an index set that runs upward and holds no negative index. A
//! range the compiler sees running downward (`7..3`) is refused with the same
//! indices written upward (`4..8`); bounds known only at run time are checked
//! before the launch, which an equal pair (`a..a`) passes with no threads,
//! and a range that runs downward or holds a negative index stops the program
//! there. Membership in a kernel still follows `for`, which counts down.

use super::device::{assert_gpu_runs_with_output, gpu_float_available};
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{
    assert_compiler_error, assert_refused_at, assert_runtime_error, assert_type_checks,
};

/// Passes whose bounds are known only at run time: an upward range, an equal
/// pair that covers nothing (`2..2`) or one index (`2..=2`), and an inclusive
/// range whose end is one below its start, which covers nothing.
const RUNTIME_BOUNDS: &str = "
use system.io
use system.collections.array

fn fill(a int, b int)
    gpu var dst = Array<int, 6>()
    gpu forall i in a..b
        dst[i] = 1
    gpu forall i in a..=b
        dst[i] = dst[i] + 10
    let h = dst
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {h[4]} {h[5]}')

fn fill_through(a int, b int)
    gpu var dst = Array<int, 6>()
    gpu forall i in a..=b
        dst[i] = 7
    let h = dst
    println(f'{h[0]} {h[3]}')

fn main()
    fill(1, 4)
    fill(2, 2)
    fill_through(3, 2)
";

#[test]
fn gpu_forall_over_runtime_bounds_compiles() {
    assert_type_checks(RUNTIME_BOUNDS);
    assert_gpu_wgsl_valid(RUNTIME_BOUNDS);
}

#[test]
fn gpu_forall_over_runtime_bounds_runs_upward_and_an_equal_pair_launches_no_thread() {
    assert_gpu_runs_with_output(RUNTIME_BOUNDS, "0 11 11 11 10 0\n0 0 10 0 0 0\n0 0");
}

#[test]
fn gpu_forall_over_a_descending_literal_range_is_refused_with_the_upward_range() {
    let program = "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 7..3
        dst[i] = 1
";
    let refusal = assert_refused_at(program, "MER_TAR_005", "gpu forall i in");
    assert!(
        refusal.message.contains("forall range 7..3 runs downward"),
        "{}",
        refusal.message
    );
    assert_compiler_error(program, "write the same indices upward: `4..8`");
    assert_compiler_error(
        "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in 4..-1
        dst[i] = 1
",
        "write the same indices upward: `0..5`",
    );
}

#[test]
fn gpu_forall_over_bounds_computed_downward_stops_before_the_launch() {
    if !gpu_float_available() {
        eprintln!("[skipped: no compatible GPU adapter available]");
        return;
    }
    assert_runtime_error(
        "
use system.io
use system.collections.array

fn cover(a int, b int)
    gpu var dst = Array<int, 4>()
    gpu forall i in a..b
        dst[i] = 1
    let h = dst
    println(f'{h[0]}')

fn main()
    cover(3, 1)
",
        "forall range 3..1 runs downward; a forall range runs upward (MER_RT_023)",
    );
}

#[test]
fn gpu_forall_range_computed_with_a_negative_index_stops_before_the_launch() {
    if !gpu_float_available() {
        eprintln!("[skipped: no compatible GPU adapter available]");
        return;
    }
    assert_runtime_error(
        "
use system.io
use system.collections.array

fn below(n int) int
    n - 3

fn main()
    gpu var dst = Array<int, 4>()
    gpu forall i in below(1)..3
        dst[i] = 1
    let h = dst
    println(f'{h[0]}')
",
        "forall range -2..3 holds a negative index -2 (MER_RT_023)",
    );
}

#[test]
fn gpu_forall_range_the_compiler_sees_holding_a_negative_index_is_refused() {
    let program = "
use system.collections.array

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall i in -2..3
        dst[i] = 1
";
    let refusal = assert_refused_at(program, "MER_TAR_005", "gpu forall i in");
    assert!(
        refusal.message.contains("holds a negative index -2"),
        "{}",
        refusal.message
    );
}

#[test]
fn gpu_forall_over_a_range_with_no_values_is_refused() {
    assert_compiler_error(
        "
use system.collections.array

const N = 3

fn main()
    gpu var dst = Array<int, 8>()
    gpu forall x, y in 0..4, N..N
        dst[x] = y
",
        "has no values",
    );
}

/// Membership in a kernel holds the values the range's `for` would visit,
/// for written bounds and for bounds the kernel captures.
const KERNEL_MEMBERSHIP: &str = "
use system.io
use system.collections.array

fn mark(a int, b int)
    gpu var dst = Array<int, 8>()
    gpu forall i in 0..8
        if i in 6..2
            dst[i] = 1
        if i in a..=b
            dst[i] = dst[i] + 10
    let h = dst
    println(f'{h[0]} {h[1]} {h[2]} {h[3]} {h[4]} {h[5]} {h[6]} {h[7]}')

fn main()
    mark(1, 3)
    mark(7, 5)
";

#[test]
fn kernel_membership_compiles() {
    assert_type_checks(KERNEL_MEMBERSHIP);
    assert_gpu_wgsl_valid(KERNEL_MEMBERSHIP);
}

#[test]
fn kernel_membership_holds_the_values_a_for_visits() {
    assert_gpu_runs_with_output(KERNEL_MEMBERSHIP, "0 10 10 11 1 1 1 0\n0 0 0 1 1 11 11 10");
}
