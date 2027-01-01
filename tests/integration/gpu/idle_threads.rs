// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A kernel whose every effect sits under a guard pinning a coordinate
//! launches threads along that coordinate that do nothing. The compiler
//! warns and offers the narrowed launch, never narrowing it by itself: a
//! `forall` pass gets the range the guard leaves, a `gpu fn` the launch one
//! wide there. Threads that contribute anything outside the guard — a write,
//! an atomic operation, a warp operation — keep the launch quiet, as do
//! ordering guards, which pin nothing.

use super::device::assert_gpu_runs_with_output;
use super::helpers::assert_gpu_wgsl_valid;
use crate::utils::miri_check_json;
use miri::diagnostics::json::JsonDiagnostic;

const IDLE_CODE: &str = "MER_TAR_011";

/// The idle-thread warning `program` gets, the envelope's `ok` asserted
/// untouched by it.
fn idle_warning(program: &str) -> JsonDiagnostic {
    let envelope = miri_check_json(program);
    assert!(envelope.ok, "a warning never fails the check: {envelope:?}");
    let mut warnings = (envelope.diagnostics.into_iter())
        .filter(|diagnostic| diagnostic.code.as_deref() == Some(IDLE_CODE));
    let warning = warnings
        .next()
        .unwrap_or_else(|| panic!("no {IDLE_CODE} for:\n{program}"));
    assert_eq!(warning.severity, "warning");
    assert!(warnings.next().is_none(), "one warning per launch");
    warning
}

/// Asserts `program` checks with no idle-thread warning.
fn assert_quiet(program: &str) {
    let envelope = miri_check_json(program);
    assert!(envelope.ok, "the program checks: {envelope:?}");
    let idle: Vec<_> = (envelope.diagnostics.iter())
        .filter(|diagnostic| diagnostic.code.as_deref() == Some(IDLE_CODE))
        .collect();
    assert!(idle.is_empty(), "unexpected {IDLE_CODE}: {idle:?}");
}

/// A `forall` pass over `out`, ranging `ranges` with `body`, that prints
/// the first two elements.
fn pass(ranges: &str, body: &str) -> String {
    format!(
        "
fn main()
    gpu var out = [0, 0, 0, 0, 0, 0, 0, 0]
    gpu forall {ranges}
{body}    let host = out
    println(f\"{{host[0]}} {{host[3]}}\")
"
    )
}

const GUARDED_PASS_BODY: &str = "        if i == 0\n            out[0] = 7\n";

#[test]
fn a_pass_whose_only_write_one_thread_makes_warns_with_the_counts() {
    let warning = idle_warning(&pass("i in 0..4", GUARDED_PASS_BODY));
    assert_eq!(warning.line, Some(4), "{warning:?}");
    assert!(
        warning
            .message
            .contains("of the 4 threads launched, 1 does work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("'gpu forall i in 0..1'"), "{help}");
}

#[test]
fn the_narrowed_pass_the_warning_offers_is_quiet_and_valid() {
    let narrowed = pass("i in 0..1", GUARDED_PASS_BODY);
    assert_quiet(&narrowed);
    assert_gpu_wgsl_valid(&narrowed);
}

#[cfg_attr(not(feature = "gpu_hardware"), ignore)]
#[test]
fn the_narrowed_pass_prints_what_the_wide_one_does() {
    use crate::integration::utils::assert_runs_with_output;
    assert_runs_with_output(&pass("i in 0..4", GUARDED_PASS_BODY), "7 0");
    assert_runs_with_output(&pass("i in 0..1", GUARDED_PASS_BODY), "7 0");
}

#[test]
fn a_guard_pinning_another_thread_offers_its_own_range() {
    let body = "        if i == 3\n            out[3] = 7\n";
    let help = idle_warning(&pass("i in 0..4", body))
        .help
        .unwrap_or_default();
    assert!(help.contains("'gpu forall i in 3..4'"), "{help}");
}

#[test]
fn a_guard_pinning_one_coordinate_of_two_narrows_that_one_alone() {
    let body = "        if x == 0\n            out[y] = 7\n";
    let warning = idle_warning(&pass("x, y in 0..4, 0..2", body));
    assert!(
        warning
            .message
            .contains("of the 8 threads launched, 2 do work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("'gpu forall x, y in 0..1, 0..2'"), "{help}");
}

#[test]
fn a_guard_over_a_run_time_range_warns_without_counts() {
    let warning = idle_warning(
        "
use system.collections.array

fn fill(n int)
    gpu var out = Array<int, 8>()
    gpu forall i in 0..n
        if i == 0
            out[0] = 7

fn main()
    fill(4)
",
    );
    assert!(
        warning
            .message
            .contains("every thread with another 'i' does nothing"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(
        help.contains(
            "'gpu forall i in 0..1', run only when the range holds the value the guard pins"
        ),
        "{help}"
    );
}

#[test]
fn a_guard_pinning_a_shared_value_offers_its_range_only_where_the_pass_holds_it() {
    let warning = idle_warning(
        "
fn main()
    gpu var out = [0, 0, 0, 0]
    for k in 0..3
        gpu forall i in 0..4
            if i == k
                out[i] = 7
    let host = out
    println(f\"{host[0]}\")
",
    );
    let help = warning.help.unwrap_or_default();
    assert!(
        help.contains(
            "'gpu forall i in k..k + 1', run only when the range holds the value the guard pins"
        ),
        "{help}"
    );
}

#[test]
fn a_guard_pinning_both_coordinates_narrows_both() {
    let body = "        if x == 1 and y == 0\n            out[0] = 7\n";
    let warning = idle_warning(&pass("x, y in 0..4, 0..2", body));
    assert!(
        warning.message.contains("pinning 'x' to 1 and 'y' to 0"),
        "{}",
        warning.message
    );
    assert!(
        warning
            .message
            .contains("of the 8 threads launched, 1 does work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("'gpu forall x, y in 1..2, 0..1'"), "{help}");
}

#[test]
fn writes_under_guards_pinning_two_values_are_quiet() {
    assert_quiet(&pass(
        "i in 0..4",
        "        if i == 0\n            out[0] = 7\n        if i == 1\n            out[1] = 7\n",
    ));
}

#[test]
fn an_unless_guard_leaves_every_other_thread_working_and_is_quiet() {
    assert_quiet(&pass(
        "i in 0..4",
        "        unless i == 0\n            out[i] = 7\n",
    ));
}

#[test]
fn a_write_in_the_else_branch_is_quiet() {
    assert_quiet(&pass(
        "i in 0..4",
        "        if i == 0\n            out[0] = 7\n        else\n            out[i] = 1\n",
    ));
}

#[test]
fn a_guarded_atomic_with_no_other_effect_warns() {
    idle_warning(
        "
use system.collections.array
use system.gpu.atomic

fn main()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu forall i in 0..4
        if i == 2
            atomic_add(hits, 0, 1 as u32)
",
    );
}

#[test]
fn a_guarded_write_beside_an_unguarded_one_is_quiet() {
    assert_quiet(&pass(
        "i in 0..4",
        "        if i == 0\n            out[7] = 7\n        out[i] = 1\n",
    ));
}

#[test]
fn an_atomic_outside_the_guard_is_quiet() {
    assert_quiet(
        "
use system.collections.array
use system.gpu.atomic

fn main()
    gpu var out = Array<int, 8>()
    gpu var hits = Array<Atomic<u32>, 1>()
    gpu forall i in 0..4
        atomic_add(hits, 0, 1 as u32)
        if i == 0
            out[0] = 7
",
    );
}

#[test]
fn a_stencil_skipping_its_edges_is_quiet() {
    assert_quiet(
        "
use system.collections.array

fn main()
    let n = 8
    gpu let src = [1, 2, 3, 4, 5, 6, 7, 8]
    gpu var out = Array<int, 8>()
    gpu forall i in 0..n
        if i > 0 and i < n - 1
            out[i] = src[i - 1] + src[i + 1]
",
    );
}

/// A `gpu fn` with `body`, launched over `grid` blocks of `block` threads.
fn launched(body: &str, grid: &str, block: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn fill(src Array<int, 64>, dst out Array<int, 64>)
{body}
fn run(n int)
    gpu let src = Array<int, 64>()
    gpu var out = Array<int, 64>()
    fill(src, out out).launch({grid}, {block})

fn main()
    run(64)
"
    )
}

#[test]
fn a_kernel_guarded_by_its_global_index_warns_at_the_launch() {
    let program = launched(
        "    if kernel.global_idx.x == 0\n        dst[0] = src[0]\n",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    );
    let warning = idle_warning(&program);
    let launch_line = program
        .lines()
        .position(|line| line.contains("fill(src, out out).launch"))
        .map(|index| index + 1);
    assert_eq!(warning.line, launch_line, "{warning:?}");
    assert!(
        warning
            .message
            .contains("of the 64 threads launched, 1 does work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(
        help.contains("grid 'Dim3(1, 1, 1)' and block 'Dim3(1, 1, 1)'"),
        "{help}"
    );
}

#[test]
fn the_narrowed_kernel_launch_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.global_idx.x == 0\n        dst[0] = src[0]\n",
        "Dim3(1, 1, 1)",
        "Dim3(1, 1, 1)",
    ));
}

#[test]
fn a_kernel_bounds_guard_over_a_rounded_up_launch_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.global_idx.x < 40\n        dst[kernel.global_idx.x] = src[kernel.global_idx.x]\n",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_kernel_guarded_by_its_thread_index_narrows_the_block_alone() {
    let warning = idle_warning(&launched(
        "    if kernel.thread_idx.x == 0\n        dst[kernel.block_idx.x] = src[0]\n",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
    assert!(
        warning
            .message
            .contains("of the 64 threads launched, 2 do work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(
        help.contains("grid 'Dim3(2, 1, 1)' and block 'Dim3(1, 1, 1)'"),
        "{help}"
    );
}

/// A `gpu fn` whose only write thread 5 of a block of 32 makes, and the
/// same kernel launched one wide with 5 written in for the thread index.
const PINNED_AT_FIVE: &str = "    if kernel.thread_idx.x == 5\n        dst[kernel.thread_idx.x] = src[kernel.thread_idx.x] + 1\n";
const FIVE_WRITTEN_IN: &str = "    dst[5] = src[5] + 1\n";

#[test]
fn a_kernel_pinned_away_from_zero_warns_with_the_value_written_in() {
    let warning = idle_warning(&launched(PINNED_AT_FIVE, "Dim3(1, 1, 1)", "Dim3(32, 1, 1)"));
    assert!(
        warning
            .message
            .contains("of the 32 threads launched, 1 does work"),
        "{}",
        warning.message
    );
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("block 'Dim3(1, 1, 1)'"), "{help}");
    assert!(help.contains("'5' for 'kernel.thread_idx.x'"), "{help}");
}

#[test]
fn the_repair_of_a_kernel_pinned_away_from_zero_is_quiet_and_computes_the_same() {
    assert_quiet(&launched(FIVE_WRITTEN_IN, "Dim3(1, 1, 1)", "Dim3(1, 1, 1)"));
    let printed = |body: &str, block: &str| {
        format!(
            "
use system.collections.array

gpu fn fill(src Array<int, 64>, dst out Array<int, 64>)
{body}
fn main()
    gpu let src = Array<int, 64>()
    gpu var out = Array<int, 64>()
    fill(src, out out).launch(Dim3(1, 1, 1), {block})
    let host = out
    println(f\"{{host[4]}} {{host[5]}} {{host[6]}}\")
"
        )
    };
    assert_gpu_runs_with_output(&printed(PINNED_AT_FIVE, "Dim3(32, 1, 1)"), "0 1 0");
    assert_gpu_runs_with_output(&printed(FIVE_WRITTEN_IN, "Dim3(1, 1, 1)"), "0 1 0");
}

#[test]
fn a_kernel_pinned_away_from_zero_reading_its_global_index_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.thread_idx.x == 5\n        dst[kernel.global_idx.x] = src[0]\n",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_kernel_pinned_past_its_block_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.thread_idx.x == 40\n        dst[0] = src[0]\n",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_kernel_reading_its_global_index_along_a_narrowed_block_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.thread_idx.x == 0\n        dst[kernel.global_idx.x] = src[0]\n",
        "Dim3(2, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

/// A `gpu fn` whose only write the first block along x and z makes,
/// launched over the grid held in the local `g`, or over `grid` in its place.
fn over_a_grid_local(grid: &str) -> String {
    format!(
        "
use system.collections.array

gpu fn fill(src Array<int, 64>, dst out Array<int, 64>)
    if kernel.block_idx.x == 0 and kernel.block_idx.z == 0
        dst[kernel.block_idx.y * 32 + kernel.thread_idx.x] = src[0]

fn main()
    gpu let src = Array<int, 64>()
    gpu var out = Array<int, 64>()
    let g = Dim3(2, 2, 1)
    fill(src, out out).launch({grid}, Dim3(32, 1, 1))
"
    )
}

#[test]
fn a_grid_held_in_a_local_warns_with_the_narrowed_grid_spelled() {
    let warning = idle_warning(&over_a_grid_local("g"));
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("grid 'Dim3(1, g.y, 1)'"), "{help}");
}

#[test]
fn the_narrowed_grid_of_a_local_is_quiet_and_valid() {
    let narrowed = over_a_grid_local("Dim3(1, g.y, 1)");
    assert_quiet(&narrowed);
    assert_gpu_wgsl_valid(&narrowed);
}

#[test]
fn a_kernel_reading_its_block_size_is_offered_no_narrowed_block() {
    assert_quiet(&launched(
        "    if kernel.thread_idx.x == 0\n        dst[0] = kernel.block_dim.x\n",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

/// A kernel pinning both thread coordinates of a block of 8 by 4 that reads
/// the block's size along y only.
const READS_BLOCK_Y: &str = "    if kernel.thread_idx.x == 0 and kernel.thread_idx.y == 0\n        dst[kernel.block_dim.y] = src[0]\n";

#[test]
fn a_kernel_reading_one_axis_of_its_block_size_narrows_the_other() {
    let warning = idle_warning(&launched(READS_BLOCK_Y, "Dim3(1, 1, 1)", "Dim3(8, 4, 1)"));
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("block 'Dim3(1, 4, 1)'"), "{help}");
    assert!(help.contains("'kernel.thread_idx.y'"), "{help}");
}

#[test]
fn the_launch_narrowed_along_the_axis_it_does_not_read_is_quiet() {
    let narrowed = launched(READS_BLOCK_Y, "Dim3(1, 1, 1)", "Dim3(1, 4, 1)");
    assert_quiet(&narrowed);
    assert_gpu_wgsl_valid(&narrowed);
}

#[test]
fn a_value_written_in_beside_a_coordinate_left_as_launched_names_both() {
    let body = "    if kernel.thread_idx.x == 5 and kernel.thread_idx.y == 0\n        dst[kernel.block_dim.y] = src[0]\n";
    let warning = idle_warning(&launched(body, "Dim3(1, 1, 1)", "Dim3(8, 4, 1)"));
    let help = warning.help.unwrap_or_default();
    assert!(help.contains("block 'Dim3(1, 4, 1)'"), "{help}");
    assert!(
        help.contains("write '5' for 'kernel.thread_idx.x'"),
        "{help}"
    );
    assert!(
        help.contains("'kernel.thread_idx.y' stays as launched"),
        "{help}"
    );
    assert!(!help.contains("holds for every thread"), "{help}");
}

#[test]
fn a_kernel_reading_the_size_along_every_pinned_axis_is_quiet() {
    assert_quiet(&launched(
        "    if kernel.thread_idx.x == 0 and kernel.thread_idx.y == 0\n        dst[kernel.block_dim.x + kernel.block_dim.y] = src[0]\n",
        "Dim3(1, 1, 1)",
        "Dim3(8, 4, 1)",
    ));
}

#[test]
fn a_kernel_with_a_barrier_is_quiet() {
    assert_quiet(&launched(
        "    kernel.barrier()\n    if kernel.thread_idx.x == 0\n        dst[0] = src[0]\n",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn a_warp_reduction_storing_from_one_thread_is_quiet() {
    assert_quiet(&launched(
        "    let v = src[kernel.thread_idx.x]\n    let s = v + kernel.warp.shuffle_down(v, 1)\n    if kernel.global_idx.x == 0\n        dst[0] = s\n",
        "Dim3(1, 1, 1)",
        "Dim3(32, 1, 1)",
    ));
}

#[test]
fn no_web_demo_launches_idle_threads() {
    let demos = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu/web");
    let mut checked = 0;
    for entry in std::fs::read_dir(&demos).unwrap_or_else(|e| panic!("{demos:?}: {e}")) {
        let path = entry.map(|entry| entry.path()).unwrap_or_default();
        if path.extension().is_some_and(|extension| extension == "mi") {
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            assert_quiet(&source);
            checked += 1;
        }
    }
    assert!(checked >= 8, "found {checked} demos in {demos:?}");
}
