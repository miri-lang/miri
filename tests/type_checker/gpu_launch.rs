// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

#[test]
fn test_gpu_launch_returns_future() {
    let input = "
gpu fn my_kernel()
    let x = 1

fn main()
    let k = my_kernel()
    let f = k.launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
";
    type_checker_test(input);
}

#[test]
fn test_gpu_launch_invalid_args() {
    let input = "
gpu fn my_kernel()
    let x = 1

fn main()
    let k = my_kernel()
    k.launch(1, 2)
";
    type_checker_error_test(
        input,
        "Type mismatch for argument 'grid': expected Dim3, got int",
    );
}

#[test]
fn test_gpu_launch_method_missing_on_non_kernel() {
    let input = "
fn not_kernel()
    return

fn main()
    let k = not_kernel()
    k.launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
";
    // Check for correct error message for non-kernel type.
    // If not_kernel returns Void, it has no members.
    type_checker_error_test(input, "Type 'void' does not have members");
}

/// A launch is finished before the host reads what it wrote, so there is
/// nothing to await: an awaited launch is refused with the `await` dropped.
#[test]
fn test_await_gpu_launch_is_refused() {
    let input = "
gpu fn my_kernel()
    let x = 1

async fn main()
    await my_kernel().launch(Dim3(1, 1, 1), Dim3(1, 1, 1))
";
    type_checker_error_with_help_test(
        input,
        "'await' has nothing to wait for",
        "remove `await`: the copy that brings a launch's buffer to the host already waits for the launch",
    );
}

#[test]
fn test_gpu_fn_called_without_launch_is_refused() {
    let input = "
gpu fn my_kernel()
    let x = 1

fn main()
    my_kernel()
";
    type_checker_error_test(
        input,
        "`my_kernel()` is not launched: the gpu fn `my_kernel` runs on the device",
    );
}
