// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every spelling of a guard that leaves the threads where a coordinate
//! equals a shared value pins it, not only the `then` of `if i == 0`: a
//! `match` arm whose pattern is a literal on a thread-dependent scrutinee,
//! an arm guard comparing by equality, the `else` of `if i != 0` (and of
//! `if a != 0 or b != 0`, by De Morgan), and the code after an `if` one of
//! whose paths always leaves the block (`if i != 0: return`). A pinned write
//! is still compared with the kernel's other accesses.

use super::device::require_gpu_int64;
use super::guarded_writes::{pass, refusal, RACE_CODE};
use super::helpers::assert_gpu_wgsl_valid;
use crate::integration::utils::{assert_refused_at, assert_runs_with_output, assert_type_checks};

#[test]
fn a_match_arm_on_a_literal_leaves_the_write_to_one_thread() {
    let body = "        match i\n            0: out[0] = 7\n            _: out[i] = 1\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn a_match_arm_on_a_literal_writing_another_threads_element_is_refused() {
    let body = "        match i\n            0: out[5] = 7\n            _: out[i] = 1\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[i] = 1");
    assert!(
        message.contains(
            "thread (i = 0) writes element 5 through 'out[5]', and thread (i = 5) writes it \
             through 'out[i]'"
        ),
        "{message}"
    );
}

#[test]
fn a_match_arm_on_a_literal_pins_a_scrutinee_computed_from_the_coordinate() {
    let body = "        match i + 1\n            1: out[0] = 7\n            _: out[i] = 1\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn a_default_arm_and_a_binding_arm_pin_nothing() {
    for arm in ["_", "k"] {
        let body =
            format!("        match i\n            0: out[i] = 1\n            {arm}: out[0] = 7\n");
        refusal(&pass("i in 0..8", &body), "out[0] = 7");
    }
}

#[test]
fn an_arm_of_two_literals_pins_nothing() {
    let body = "        match i\n            0 | 1: out[0] = 7\n            _: out[i] = 1\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn an_arm_guard_comparing_the_coordinate_by_equality_pins_it() {
    let body = "        match i\n            _ if i == 0: out[0] = 7\n            _: out[i] = 1\n";
    // TODO: the WGSL backend cannot lower a `match` whose first arm is a
    // guarded `_` (a switch with no literal targets), so this checks only
    // the type checker; assert the WGSL too once the backend lowers it.
    assert_type_checks(&pass("i in 0..4", body));
}

#[test]
fn an_arm_guard_writing_another_threads_element_is_refused() {
    let body = "        match i\n            _ if i == 0: out[5] = 7\n            _: out[i] = 1\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[i] = 1");
    assert!(
        message.contains("thread (i = 0) writes element 5 through 'out[5]'"),
        "{message}"
    );
}

/// The `_` arm's block is reached both from the literal test and from the
/// false path of the literal arm's guard; the kernel runs it on both paths.
const GUARD_AND_LITERAL: &str =
    "        match x\n            0 if y == 0: out[0] = 7\n            _: out[x + 4 * y + 8] = 1\n";

#[test]
fn an_arm_guard_and_a_literal_pattern_pin_together() {
    assert_gpu_wgsl_valid(&pass("x, y in 0..4, 0..2", GUARD_AND_LITERAL));
}

/// Every thread the literal or its guard turns away runs the `_` arm, on the
/// device as on the CPU.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn an_arm_guard_and_a_literal_pattern_leave_the_rest_to_the_default_arm() {
    require_gpu_int64();
    let mut program = pass("x, y in 0..4, 0..2", GUARD_AND_LITERAL);
    program.push_str("    let host = out\n    println(f\"");
    let elements: Vec<String> = (0..16).map(|k| format!("{{host[{k}]}}")).collect();
    program.push_str(&elements.join(" "));
    program.push_str("\")\n");
    assert_runs_with_output(&program, "7 0 0 0 0 0 0 0 0 1 1 1 1 1 1 1");
}

#[test]
fn a_literal_arm_of_a_two_dimensional_pass_leaves_a_column() {
    let body = "        match x\n            0: out[0] = 7\n            _: out[x + 4 * y] = 1\n";
    let (_, help) = refusal(&pass("x, y in 0..4, 0..2", body), "out[0] = 7");
    assert!(
        help.contains("the guard 'x == 0' leaves every value of 'y' to make the write"),
        "{help}"
    );
}

#[test]
fn the_else_of_a_not_equal_guard_is_pinned() {
    let body = "        if i != 0\n            out[i] = 1\n        else\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn the_else_of_a_not_equal_guard_writing_another_threads_element_is_refused() {
    let body = "        if i != 0\n            out[i] = 1\n        else\n            out[5] = 7\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[5] = 7");
    assert!(
        message.contains(
            "thread (i = 5) writes element 5 through 'out[i]', and thread (i = 0) writes it \
             through 'out[5]'"
        ),
        "{message}"
    );
}

#[test]
fn the_else_of_an_or_of_not_equal_guards_pins_each_coordinate() {
    let body = "        if x != 0 or y != 0\n            out[x + 4 * y + 1] = 1\n        else\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("x, y in 0..4, 0..2", body));
}

#[test]
fn the_body_of_an_unless_of_not_equal_guards_is_pinned() {
    let body = "        unless x != 0 or y != 0\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("x, y in 0..4, 0..2", body));
}

#[test]
fn the_else_of_an_or_with_an_ordering_guard_pins_only_the_equality() {
    let body = "        if x != 0 or y < 1\n            out[x + 4 * y + 1] = 1\n        else\n            out[0] = 7\n";
    let (_, help) = refusal(&pass("x, y in 0..4, 0..3", body), "out[0] = 7");
    assert!(
        help.contains("the guard 'x == 0' leaves every value of 'y' to make the write"),
        "{help}"
    );
}

#[test]
fn a_negated_not_equal_guard_is_pinned() {
    let body = "        if not (i != 0)\n            out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn the_else_of_an_and_of_not_equal_guards_pins_nothing() {
    let body = "        if x != 0 and y != 0\n            out[x + 4 * y] = 1\n        else\n            out[0] = 7\n";
    refusal(&pass("x, y in 0..4, 0..2", body), "out[0] = 7");
}

#[test]
fn the_code_after_an_early_return_of_the_other_threads_is_pinned() {
    let body = "        if i != 0\n            return\n        out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn the_code_after_an_early_return_writing_another_threads_element_is_refused() {
    let body = "        out[i] = 1\n        if i != 0\n            return\n        out[5] = 7\n";
    let (message, _) = refusal(&pass("i in 0..8", body), "out[5] = 7");
    assert!(
        message.contains("thread (i = 0) writes it through 'out[5]'"),
        "{message}"
    );
}

#[test]
fn the_code_after_a_return_from_the_else_is_pinned_by_the_condition() {
    let body =
        "        if i == 0\n            out[i + 4] = 1\n        else\n            return\n        out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn the_code_after_an_unless_whose_else_returns_is_pinned_by_its_body() {
    let body =
        "        unless i != 0\n            out[i + 4] = 1\n        else\n            return\n        out[0] = 7\n";
    assert_gpu_wgsl_valid(&pass("i in 0..4", body));
}

#[test]
fn the_code_after_an_equality_guard_that_returns_is_not_pinned() {
    let body = "        if i == 0\n            return\n        out[0] = 7\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn the_code_after_a_not_equal_guard_that_falls_through_is_not_pinned() {
    let body = "        if i != 0\n            out[i] = 1\n        out[0] = 7\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn the_code_after_a_guard_that_returns_on_some_paths_only_is_not_pinned() {
    assert_refused_at(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..8
        if i != 0
            if n > 0
                return
        out[0] = 7

fn main()
    run(1)
",
        RACE_CODE,
        "out[0] = 7",
    );
}

#[test]
fn an_early_return_pins_only_the_rest_of_its_own_block() {
    assert_refused_at(
        "
use system.gpu

fn run(n int)
    gpu var out = Array<int, 16>()
    gpu forall i in 0..8
        if n > 0
            if i != 0
                return
        out[0] = 7

fn main()
    run(1)
",
        RACE_CODE,
        "out[0] = 7",
    );
}

#[test]
fn the_rest_of_a_loop_body_after_a_break_of_the_other_threads_is_pinned() {
    let body = "        for k in 0..4\n            if i != 0\n                break\n            out[k] = 0\n";
    assert_gpu_wgsl_valid(&pass("i in 0..8", body));
}

#[test]
fn the_code_after_a_loop_another_threads_break_leaves_is_not_pinned() {
    let body =
        "        for k in 0..4\n            if i != 0\n                break\n        out[0] = 7\n";
    refusal(&pass("i in 0..8", body), "out[0] = 7");
}

#[test]
fn an_early_return_leaving_a_column_names_the_free_coordinate() {
    let body = "        if x != 0\n            return\n        out[0] = 7\n";
    let (_, help) = refusal(&pass("x, y in 0..4, 0..2", body), "out[0] = 7");
    assert!(
        help.contains("the guard 'x == 0' leaves every value of 'y' to make the write"),
        "{help}"
    );
}

/// A `gpu fn` that returns from every thread but its first along x before
/// writing `dst[0]`, launched over `grid` blocks of 32 threads.
fn kernel_returning_early(grid: &str) -> String {
    format!(
        "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 256>)
    if kernel.global_idx.x != 0
        return
    dst[0] = 1

fn run(n int)
    gpu var out = Array<int, 256>()
    fill(out).launch({grid}, Dim3(32, 1, 1))

fn main()
    run(2)
"
    )
}

#[test]
fn a_kernel_returning_early_from_all_but_its_first_thread_is_accepted() {
    assert_gpu_wgsl_valid(&kernel_returning_early("Dim3(n, 1, 1)"));
}

#[test]
fn a_kernel_returning_early_along_x_only_is_refused_over_two_rows() {
    let (_, help) = refusal(&kernel_returning_early("Dim3(1, 2, 1)"), "fill(out).launch");
    assert!(
        help.contains("guard by 'kernel.global_idx.y == 0' too"),
        "{help}"
    );
}
