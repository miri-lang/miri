// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `gpu fn` runs on the device, so host code calls it only to launch it:
//! `fill(out out).launch(grid, block)`. A call host code makes as a statement, as
//! an argument or inside another value, in a function, a method or a lambda,
//! is refused where it is written, under `MER_TAR_006`, with the launch form
//! as the help. Device code calling a `gpu fn` is not this rule's.

use super::utils::{assert_builds, assert_compiler_error, assert_no_diagnostic, assert_refused_at};

const KERNEL: &str = "
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<i32, 4>)
    dst[kernel.thread_idx.x] = 1
";

const CODE: &str = "MER_TAR_006";

/// What every refusal of `fill(out out)` says.
const MESSAGE: &str = "`fill(out out)` is not launched: the gpu fn `fill` runs on the device, \
     and host code runs it only through `.launch(grid, block)`";
const HELP: &str = "launch it where it is called, with the grid's blocks and then each \
     block's threads: `fill(out out).launch(Dim3(1, 1, 1), Dim3(1, 1, 1))`";

/// `KERNEL` followed by `rest`.
fn program(rest: &str) -> String {
    format!("{KERNEL}{rest}")
}

/// Asserts `source` is refused at the line holding `marker` with the
/// message and help of an unlaunched `fill(out out)`.
fn assert_unlaunched_at(source: &str, marker: &str) {
    let refusal = assert_refused_at(source, CODE, marker);
    assert_eq!(refusal.message, MESSAGE, "{refusal:#?}");
    assert_eq!(refusal.help.as_deref(), Some(HELP), "{refusal:#?}");
}

#[test]
fn a_kernel_called_as_a_host_statement_is_refused_with_the_launch_form() {
    let source = program(
        "
fn main()
    var out = Array<i32, 4>()
    fill(out out)
",
    );
    assert_unlaunched_at(&source, "    fill(out out)");
}

#[test]
fn a_kernel_called_in_a_branch_is_refused() {
    let source = program(
        "
fn main()
    gpu var out = Array<i32, 4>()
    if out.length() == 4
        fill(out out)
",
    );
    assert_unlaunched_at(&source, "        fill(out out)");
}

#[test]
fn a_kernel_passed_as_an_argument_is_refused() {
    let source = program(
        "
fn hand(k Kernel)
    println(\"handed\")

fn main()
    gpu var out = Array<i32, 4>()
    hand(fill(out out))
",
    );
    assert_unlaunched_at(&source, "hand(fill(out out))");
}

#[test]
fn a_kernel_stored_in_a_list_is_refused() {
    let source = program(
        "
fn main()
    gpu var out = Array<i32, 4>()
    let kernels = [fill(out out)]
    println(f\"{kernels.length()}\")
",
    );
    assert_unlaunched_at(&source, "[fill(out out)]");
}

#[test]
fn a_kernel_assigned_over_a_binding_is_refused() {
    let source = program(
        "
fn main()
    gpu var out = Array<i32, 4>()
    var k = fill(out out)
    k = fill(out out)
    k.launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
    );
    assert_unlaunched_at(&source, "    k = fill(out out)");
}

#[test]
fn a_kernel_called_in_a_method_is_refused() {
    let source = program(
        "
class Runner
    var n int

    fn go(self)
        gpu var out = Array<i32, 4>()
        fill(out out)

fn main()
    let r = Runner(n: 1)
    r.go()
",
    );
    assert_unlaunched_at(&source, "        fill(out out)");
}

#[test]
fn a_kernel_called_in_a_lambda_is_refused() {
    let source = program(
        "
fn main()
    let f = fn()
        gpu var out = Array<i32, 4>()
        fill(out out)
    f()
",
    );
    assert_unlaunched_at(&source, "        fill(out out)");
}

#[test]
fn a_kernel_launched_where_it_is_called_builds() {
    assert_builds(&program(
        "
fn main()
    gpu var out = Array<i32, 4>()
    fill(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
    ));
}

#[test]
fn a_kernel_launched_and_awaited_is_not_refused_as_unlaunched() {
    let source = program(
        "
async fn main()
    gpu var out = Array<i32, 4>()
    await fill(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
",
    );
    assert_no_diagnostic(&source, "is not launched");
}

#[test]
fn a_gpu_fn_called_from_another_gpu_fn_is_not_refused_as_unlaunched() {
    let source = "
use system.collections.array

gpu fn bump(x int)
    let y = x + 1

gpu fn outer(dst out Array<i32, 4>)
    bump(3)
    dst[kernel.thread_idx.x] = 1

fn main()
    gpu var out = Array<i32, 4>()
    outer(out out).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
";
    assert_compiler_error(source, "[MER_TAR_008]");
    assert_no_diagnostic(source, "is not launched");
}

#[test]
fn a_gpu_fn_called_from_a_forall_body_is_not_refused_as_unlaunched() {
    let source = "
use system.collections.array

gpu fn bump(x int)
    let y = x + 1

fn main()
    gpu var out = Array<i32, 4>()
    gpu forall i in 0..4
        bump(i)
        out[i] = 2
";
    assert_compiler_error(source, "[MER_TAR_008]");
    assert_no_diagnostic(source, "is not launched");
}
