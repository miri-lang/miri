// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every program the runtime does not stop with a trap ends through one
//! shutdown routine, whether `main` returns or `exit` is called, and the
//! routine runs its steps in one stated order: flush output, report a
//! pending device fault, write the profile, run the statistics, the
//! allocation count and the leak reports, then end with the status the
//! steps decided. A step never ends the process early and skips the ones
//! after it.

use crate::utils::{miri_run, miri_run_with_env, miri_run_with_env_multiple};

const LEAKING_PROGRAM: &str = "
use system.testing

fn main()
    simulate_closure_leak()
";

/// The reference-count statistics are reported before the leak report, and
/// the leak still fails the run.
#[test]
fn test_statistics_are_reported_before_the_leak_that_fails_the_run() {
    let result = miri_run_with_env(LEAKING_PROGRAM, "MIRI_RC_STATS", "1");
    let stderr = &result.stderr;
    assert!(!result.success, "the leak must fail the run:\n{stderr}");
    let stats = stderr.find("MIRI_RC_STATS:");
    let leak = stderr.find("MIRI_LEAK_CHECK: leaked 1 inline block(s)");
    assert!(stats.is_some(), "no statistics line:\n{stderr}");
    assert!(leak.is_some(), "no leak report:\n{stderr}");
    assert!(
        stats < leak,
        "the statistics come after the leak:\n{stderr}"
    );
}

/// The allocation count is reported before the leak report, and both are
/// printed once.
#[test]
fn test_the_allocation_count_is_reported_once_before_the_leak() {
    let result = miri_run_with_env_multiple(
        LEAKING_PROGRAM,
        &[("MIRI_LEAK_CHECK", "1"), ("MIRI_ALLOC_COUNT", "1")],
    );
    let stderr = &result.stderr;
    assert!(!result.success, "the leak must fail the run:\n{stderr}");
    assert_eq!(stderr.matches("MIRI_ALLOC_COUNT:").count(), 1, "{stderr}");
    let count = stderr.find("MIRI_ALLOC_COUNT:");
    let leak = stderr.find("MIRI_LEAK_CHECK: leaked");
    assert!(leak.is_some(), "no leak report:\n{stderr}");
    assert!(count < leak, "the count comes after the leak:\n{stderr}");
}

/// `exit` flushes output the way a return from `main` does, ending a line
/// the program left open.
#[test]
fn test_exit_ends_an_open_output_line_as_a_return_does() {
    let exited = miri_run(
        "
use system.io
use system.process

fn main()
    print(\"open line\")
    exit(0)
",
    );
    let returned = miri_run(
        "
use system.io

fn main()
    print(\"open line\")
",
    );
    assert!(exited.success, "{}", exited.output());
    assert!(returned.success, "{}", returned.output());
    assert_eq!(returned.stdout, "open line\n");
    assert_eq!(exited.stdout, returned.stdout);
}

/// The status `main` returns is the program's, when no step decides
/// another.
#[test]
fn test_the_status_main_returns_survives_the_shutdown() {
    let result = miri_run(
        "
use system.io

fn main() i8
    println(\"returning\")
    return 0
",
    );
    assert!(result.success, "{}", result.output());
    let failing = miri_run(
        "
use system.io

fn main() i8
    println(\"returning\")
    return 3
",
    );
    assert!(!failing.success, "{}", failing.output());
    assert!(failing.stdout.contains("returning"), "{}", failing.output());
}
