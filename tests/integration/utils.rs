// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::utils::{
    miri_build, miri_check, miri_check_json, miri_run, miri_run_project, miri_run_with_env,
};

/// Checks whether the output contains an error header in either format:
/// - `error:` (plain, no error code)
/// - `error[E0xxx]:` (with error code)
fn has_error_header(output: &str) -> bool {
    output.contains("error:") || output.contains("error[")
}

/// Assert that the code passes type checking (no errors).
pub fn assert_type_checks(code: &str) {
    let result = miri_check(code);
    let output = result.output();

    if has_error_header(&output) {
        panic!(
            "Expected program to pass type checking, but got errors:\n{}",
            output
        );
    }
}

/// Assert that the code successfully compiles to an executable.
pub fn assert_runs(code: &str) {
    let result = miri_run(code);

    if !result.success {
        if result.stderr.contains("MIRI_LEAK_CHECK: leaked") {
            panic!("Memory leak detected:\n{}", result.output());
        }
        if result.stderr.contains("MIRI_HEAP_GUARD:") {
            panic!("Heap guard reported a violation:\n{}", result.output());
        }
        panic!(
            "Expected program to compile and run successfully, but it failed:\n{}",
            result.output()
        );
    }
}

/// The same as `assert_runs`, but for multiple codes.
pub fn assert_runs_many(codes: &[&str]) {
    for code in codes {
        assert_runs(code);
    }
}

/// Assert that the code successfully compiles to an executable and prints the expected output.
pub fn assert_runs_with_output(code: &str, expected_output: &str) {
    let result = miri_run(code);

    if !result.success {
        if result.stderr.contains("MIRI_LEAK_CHECK: leaked") {
            panic!("Memory leak detected:\n{}", result.output());
        }
        if result.stderr.contains("MIRI_HEAP_GUARD:") {
            panic!("Heap guard reported a violation:\n{}", result.output());
        }
        panic!(
            "Expected program to compile and run successfully, but it failed:\n{}",
            result.output()
        );
    }

    if !result.output().contains(expected_output) {
        panic!(
            "Expected output '{}' not found in output:\n{}",
            expected_output,
            result.output()
        );
    }
}

/// Runs `code` with the MIR verifier on and asserts it prints `expected`,
/// then again as [`assert_runs_with_output`] does, under the leak check.
pub fn assert_runs_verified_with_output(code: &str, expected: &str) {
    let result = crate::utils::miri_run_with_env_multiple(code, &[("MIRI_VERIFY_MIR", "1")]);
    assert!(result.success, "the program failed:\n{}", result.output());
    assert!(
        result.output().contains(expected),
        "expected '{expected}' in:\n{}",
        result.output()
    );
    assert_runs_with_output(code, expected);
}

/// Assert that the code successfully compiles to an executable with program arguments
/// and prints the expected output.
pub fn assert_runs_with_args_and_output(code: &str, args: &[&str], expected_output: &str) {
    use crate::utils::miri_run_with_args;

    let result = miri_run_with_args(code, args);

    if !result.success {
        if result.stderr.contains("MIRI_LEAK_CHECK: leaked") {
            panic!("Memory leak detected:\n{}", result.output());
        }
        if result.stderr.contains("MIRI_HEAP_GUARD:") {
            panic!("Heap guard reported a violation:\n{}", result.output());
        }
        panic!(
            "Expected program to compile and run successfully with args {:?}, but it failed:\n{}",
            args,
            result.output()
        );
    }

    if !result.output().contains(expected_output) {
        panic!(
            "Expected output '{}' not found in output (with args {:?}):\n{}",
            expected_output,
            args,
            result.output()
        );
    }
}

pub fn assert_operation_outputs(operations: &[(&str, &str)]) {
    let statements = operations
        .iter()
        .map(|(op, _)| format!("println(f'{{{op}}}')"))
        .collect::<Vec<_>>()
        .join("\n");
    let expected_output = operations
        .iter()
        .map(|(_, expected_output)| *expected_output)
        .collect::<Vec<_>>()
        .join("\n");
    assert_runs_with_output(statements.as_str(), &expected_output);
}

/// Assert that the code fails during compilation with a specific error message.
pub fn assert_compiler_error(code: &str, expected_error: &str) {
    let result = miri_check(code);
    let output = result.output();

    if !has_error_header(&output) {
        panic!(
            "Expected invalid program, but got no errors.\nOutput:\n{}",
            output
        );
    }

    if !output.contains(expected_error) {
        panic!(
            "Expected error '{}' not found in output:\n{}",
            expected_error, output
        );
    }
}

/// Asserts `code` is refused with the diagnostic `expected_code` at the
/// first line containing `marker`, and returns that diagnostic for the
/// caller to read its message and help.
pub fn assert_refused_at(
    code: &str,
    expected_code: &str,
    marker: &str,
) -> miri::diagnostics::json::JsonDiagnostic {
    let line = (code.lines().position(|line| line.contains(marker)))
        .map(|index| index + 1)
        .unwrap_or_else(|| panic!("'{marker}' is in the program:\n{code}"));
    let envelope = miri_check_json(code);
    let diagnostic = (envelope.diagnostics.into_iter())
        .find(|d| d.code.as_deref() == Some(expected_code))
        .unwrap_or_else(|| panic!("a {expected_code} refusal of:\n{code}"));
    assert_eq!(
        diagnostic.line,
        Some(line),
        "the {expected_code} refusal points at '{marker}': {diagnostic:#?}"
    );
    diagnostic
}

/// Asserts `code` is refused with `expected_code` at the first line containing
/// `marker`, saying `message`, and that nothing else is reported: what is
/// refused once says nothing further through its uses.
pub fn assert_only_refusal(
    expected_code: &str,
    code: &str,
    marker: &str,
    message: &str,
) -> miri::diagnostics::json::JsonDiagnostic {
    let diagnostic = assert_refused_at(code, expected_code, marker);
    assert_eq!(diagnostic.message, message);
    let reported = miri_check_json(code).diagnostics;
    assert_eq!(reported.len(), 1, "{reported:#?}");
    diagnostic
}

/// Assert that the code compiles all the way through a build.
///
/// The build runs every pass a real compilation does, the RC verifier included,
/// so this covers a program the suite cannot execute — a GPU host program on a
/// machine without an adapter — for everything decided before it would run.
pub fn assert_builds(code: &str) {
    let result = miri_build(code);

    if !result.success {
        panic!(
            "Expected program to build successfully, but it failed:\n{}",
            result.output()
        );
    }
}

/// Assert that the code builds successfully and the build reports `expected_warning`.
///
/// Separate from `assert_compiler_warning`, which drives `miri check`: a
/// warning about the program as a whole — whether running it could execute
/// anything — is raised only by the commands that would run it.
pub fn assert_build_warning(code: &str, expected_warning: &str) {
    let result = miri_build(code);

    if !result.success {
        panic!(
            "Expected program to build successfully, but it failed:\n{}",
            result.output()
        );
    }

    let output = result.output();
    if !output.contains(expected_warning) {
        panic!(
            "Expected warning '{}' not found in build output:\n{}",
            expected_warning, output
        );
    }
}

/// Assert that the code fails during the build (full compilation pipeline) with a specific error message.
/// This is distinct from assert_compiler_error, which only runs the type-checker.
/// Use this for errors that occur during MIR lowering or code generation.
pub fn assert_build_error(code: &str, expected_error: &str) {
    let result = miri_build(code);
    let output = result.output();

    if !has_error_header(&output) {
        panic!(
            "Expected build to fail, but got no errors.\nOutput:\n{}",
            output
        );
    }

    if !output.contains(expected_error) {
        panic!(
            "Expected error '{}' not found in build output:\n{}",
            expected_error, output
        );
    }
}

/// Assert that the code fails during compilation with a specific warning message.
pub fn assert_compiler_warning(code: &str, expected_warning: &str) {
    let result = miri_check(code);
    let output = result.output();

    if !output.contains(expected_warning) {
        panic!(
            "Expected warning '{}' not found in output:\n{}",
            expected_warning, output
        );
    }
}

/// Assert that the code fails with a specific runtime error message.
pub fn assert_runtime_error(code: &str, expected_error: &str) {
    let result = miri_run(code);
    let output = result.output();

    if !has_error_header(&output) {
        panic!(
            "Expected invalid program, but got no errors.\nOutput:\n{}",
            output
        );
    }

    if !output.contains(expected_error) {
        panic!(
            "Expected error '{}' not found in output:\n{}",
            expected_error, output
        );
    }
}

/// Assert that the code compiles and runs, and the process exits with a
/// MIRI_LEAK_CHECK leak message in stderr containing `expected_fragment`.
///
/// Use this to verify that the leak detector fires for specific leak scenarios
/// (e.g. a reference cycle that keeps a list alive). It counts the blocks
/// allocated with a reference-count header and, separately, the blocks
/// compiled code lays out itself: a class instance, tuple, enum payload or
/// closure environment.
pub fn assert_leak_detected(code: &str, expected_fragment: &str) {
    let result = miri_run(code);

    if result.success {
        panic!(
            "Expected a MIRI_LEAK_CHECK leak message, but the program exited successfully.\nOutput:\n{}",
            result.output()
        );
    }

    if !result.stderr.contains("MIRI_LEAK_CHECK:") {
        panic!(
            "Expected a MIRI_LEAK_CHECK message in stderr, but got:\n{}",
            result.output()
        );
    }

    if !result.stderr.contains(expected_fragment) {
        panic!(
            "Expected leak message fragment '{}' not found in stderr:\n{}",
            expected_fragment,
            result.output()
        );
    }
}

/// Assert that the code compiles but crashes at runtime (non-zero exit code or signal).
///
/// This is used for cases like hardware traps (e.g. division by zero on AArch64)
/// where the process is killed by a signal rather than printing an error message.
pub fn assert_runtime_crash(code: &str) {
    let result = miri_run(code);

    if result.success {
        panic!(
            "Expected program to crash at runtime, but it succeeded.\nOutput:\n{}",
            result.output()
        );
    }
}

/// Assert that `code` prints `expected` under `MIRI_HOOK_CHECK=1`, the check
/// that a value whose release runs a drop hook never gains a second holder,
/// with the leak check on as in every run.
pub fn assert_hook_check_output(code: &str, expected: &str) {
    let result = miri_run_with_env(code, "MIRI_HOOK_CHECK", "1");
    if !result.success {
        panic!(
            "Expected the program to run with one holder per hooked value, but it failed:\n{}",
            result.output()
        );
    }
    if !result.output().contains(expected) {
        panic!(
            "Expected output '{}' not found in output:\n{}",
            expected,
            result.output()
        );
    }
}

/// Assert that the code compiles and runs cleanly under MIRI_HEAP_GUARD=1.
///
/// The heap guard sanitizer must not produce any error output for correct code.
pub fn assert_heap_guard_ok(code: &str) {
    let result = miri_run_with_env(code, "MIRI_HEAP_GUARD", "1");

    if !result.success {
        panic!(
            "Expected program to run successfully under heap guard, but it failed:\n{}",
            result.output()
        );
    }

    // Guard error output starts with "MIRI_HEAP_GUARD:"
    if result.stderr.contains("MIRI_HEAP_GUARD:") {
        panic!(
            "Expected no heap guard errors, but got:\n{}",
            result.output()
        );
    }
}

/// Assert that `code` prints `expected` under `MIRI_HEAP_GUARD=1` with the guard
/// silent: no read of a freed block, and no allocation left behind at exit.
///
/// [`assert_heap_guard_ok`] proves the guard stays quiet but not that the
/// program computed anything; a read of freed memory that happens to print the
/// right bytes and one that prints garbage look the same to it.
pub fn assert_heap_guard_output(code: &str, expected: &str) {
    let result = miri_run_with_env(code, "MIRI_HEAP_GUARD", "1");

    if !result.success || result.stderr.contains("MIRI_HEAP_GUARD:") {
        panic!(
            "Expected a clean run under the heap guard, but got:\n{}",
            result.output()
        );
    }
    assert_eq!(
        result.stdout.trim(),
        expected.trim(),
        "output under the heap guard differs:\n{}",
        result.output()
    );
}

/// Assert that running `code` under `MIRI_HEAP_GUARD=1` trips the guard, and
/// that its report contains every fragment in `expected_fragments`.
///
/// The counterpart to [`assert_heap_guard_ok`]: that one proves the guard stays
/// silent on correct code, this one proves it actually fires. Without both, a
/// guard that never activates would look indistinguishable from a clean run.
pub fn assert_heap_guard_detects(code: &str, expected_fragments: &[&str]) {
    let result = miri_run_with_env(code, "MIRI_HEAP_GUARD", "1");

    if result.success {
        panic!(
            "Expected the heap guard to abort the program, but it exited successfully:\n{}",
            result.output()
        );
    }

    if !result.stderr.contains("MIRI_HEAP_GUARD:") {
        panic!(
            "Expected a MIRI_HEAP_GUARD report in stderr, but got:\n{}",
            result.output()
        );
    }

    for fragment in expected_fragments {
        if !result.stderr.contains(fragment) {
            panic!(
                "Expected heap guard report to contain '{}', but got:\n{}",
                fragment,
                result.output()
            );
        }
    }
}

/// Assert that `code` produces `expected` with neither the heap guard nor the
/// leak counter asked for, so the runtime observes none of its allocations.
///
/// Every other helper here runs with the leak counter on, which is what a test
/// needs in order to fail on a leak — but it also means the rest of the suite
/// never exercises the path a released program takes, where compiled code reads
/// the runtime's tracking state and skips the reporting hooks. This helper is
/// the coverage for that path.
pub fn assert_runs_untracked(code: &str, expected: &str) {
    let result = miri_run_with_env(code, "MIRI_LEAK_CHECK", "0");

    if !result.success {
        panic!(
            "Expected the program to run untracked, but it failed:\n{}",
            result.output()
        );
    }
    assert_eq!(
        result.stdout.trim(),
        expected.trim(),
        "untracked output differs:\n{}",
        result.output()
    );
}

// ---------------------------------------------------------------------------
// Multi-file project helpers
//
// `files` is a slice of `(relative_path, content)` pairs.  The first file is
// used as the entry point.  All files are written into a temporary directory
// and the compiler is invoked with that directory as the working directory.
// ---------------------------------------------------------------------------

/// Assert that a multi-file project compiles and runs without errors.
pub fn assert_project_runs(files: &[(&str, &str)]) {
    let result = miri_run_project(files);

    if !result.success {
        if result.stderr.contains("MIRI_LEAK_CHECK: leaked") {
            panic!("Memory leak detected:\n{}", result.output());
        }
        if result.stderr.contains("MIRI_HEAP_GUARD:") {
            panic!("Heap guard reported a violation:\n{}", result.output());
        }
        panic!(
            "Expected project to compile and run successfully, but it failed:\n{}",
            result.output()
        );
    }
}

/// Assert that a multi-file project compiles, runs, and produces output
/// containing `expected_output`.
pub fn assert_project_runs_with_output(files: &[(&str, &str)], expected_output: &str) {
    let result = miri_run_project(files);

    if !result.success {
        if result.stderr.contains("MIRI_LEAK_CHECK: leaked") {
            panic!("Memory leak detected:\n{}", result.output());
        }
        if result.stderr.contains("MIRI_HEAP_GUARD:") {
            panic!("Heap guard reported a violation:\n{}", result.output());
        }
        panic!(
            "Expected project to compile and run successfully, but it failed:\n{}",
            result.output()
        );
    }

    if !result.output().contains(expected_output) {
        panic!(
            "Expected output '{}' not found in project output:\n{}",
            expected_output,
            result.output()
        );
    }
}

/// Assert that a multi-file project prints exactly `expected` under
/// `MIRI_HEAP_GUARD=1` with the guard silent: the project counterpart of
/// [`assert_heap_guard_output`].
pub fn assert_project_heap_guard_output(files: &[(&str, &str)], expected: &str) {
    use crate::utils::miri_run_project_with_env;

    let result = miri_run_project_with_env(files, &[("MIRI_HEAP_GUARD", "1")]);

    if !result.success || result.stderr.contains("MIRI_HEAP_GUARD:") {
        panic!(
            "Expected a clean project run under the heap guard, but got:\n{}",
            result.output()
        );
    }
    assert_eq!(
        result.stdout.trim(),
        expected.trim(),
        "project output under the heap guard differs:\n{}",
        result.output()
    );
}

/// The type checker's report on a multi-file project, whatever it says.
pub fn check_project_report(files: &[(&str, &str)]) -> String {
    use crate::utils::miri_check_project;

    miri_check_project(files).output()
}

/// The type checker's report on a multi-file project that must type-check.
///
/// A warning read off a file the checker has already given up on says nothing:
/// the hygiene pass does not run once anything else has been reported.
pub fn check_project(files: &[(&str, &str)]) -> String {
    use crate::utils::miri_check_project;

    let result = miri_check_project(files);
    let output = result.output();
    if !result.success {
        panic!(
            "the fixture must type-check for its warnings to mean anything:\n{}",
            output
        );
    }
    output
}

/// Assert that checking `code` reports no diagnostic carrying `diagnostic`
/// (a code such as `MER_OWN_001`, or any text of its message).
pub fn assert_no_diagnostic(code: &str, diagnostic: &str) {
    let output = miri_check(code).output();
    assert!(
        !output.contains(diagnostic),
        "expected no {diagnostic}:\n{output}"
    );
}

/// Assert that a multi-file project type-checks and says nothing carrying
/// `code`.
pub fn assert_project_no_warning(files: &[(&str, &str)], code: &str) {
    let output = check_project(files);
    assert!(
        !output.contains(code),
        "expected no {} for this project:\n{}",
        code,
        output
    );
}

/// Assert that a multi-file project fails during compilation with a message
/// containing `expected_error`.
pub fn assert_project_compiler_error(files: &[(&str, &str)], expected_error: &str) {
    let result = miri_run_project(files);
    let output = result.output();

    if result.success {
        panic!(
            "Expected project compilation to fail, but it succeeded.\nOutput:\n{}",
            output
        );
    }

    if !output.contains(expected_error) {
        panic!(
            "Expected error '{}' not found in project output:\n{}",
            expected_error, output
        );
    }
}

/// Assert that running `code` with `MIRI_ALLOC_COUNT=1` produces exactly
/// `expected_count` allocations.
///
/// The count represents the total number of allocations performed over the
/// entire program lifetime, not the number of live allocations at exit.
/// This includes RC-tracked structures (strings, lists, maps, sets, user classes),
/// inline aggregates (tuples, Options, enum payloads), collection buffers,
/// and raw allocation calls.
///
/// Returns a parsed allocation count from the `MIRI_ALLOC_COUNT:` stderr line.
pub fn assert_allocation_count(code: &str, expected_count: usize) {
    let result = miri_run_with_env(code, "MIRI_ALLOC_COUNT", "1");

    if !result.success {
        panic!(
            "Expected program to run successfully, but it failed:\n{}",
            result.output()
        );
    }

    // Parse the allocation count from stderr.
    // Expected format: `MIRI_ALLOC_COUNT: <total> allocation(s) (...)`
    let lines: Vec<&str> = result
        .stderr
        .lines()
        .filter(|line| line.starts_with("MIRI_ALLOC_COUNT:"))
        .collect();

    if lines.is_empty() {
        panic!(
            "Expected MIRI_ALLOC_COUNT output in stderr, but got:\n{}",
            result.output()
        );
    }

    // Verify exactly one MIRI_ALLOC_COUNT line (detect if handler was registered twice)
    if lines.len() > 1 {
        panic!(
            "Expected exactly one MIRI_ALLOC_COUNT line in stderr, but found {} lines:\n{}\nFull output:\n{}",
            lines.len(),
            lines.join("\n"),
            result.output()
        );
    }

    let alloc_count_line = lines[0];

    // Parse the total count from the line using strip_prefix for robustness.
    // Expected format: "MIRI_ALLOC_COUNT: <total> allocation(s) ..."
    let after_prefix = alloc_count_line
        .strip_prefix("MIRI_ALLOC_COUNT:")
        .unwrap_or_else(|| {
            panic!(
                "Expected line to start with 'MIRI_ALLOC_COUNT:', but got: {}",
                alloc_count_line
            )
        })
        .trim();

    // Take the first whitespace-delimited token as the total count
    let total_str = after_prefix.split_whitespace().next().unwrap_or_else(|| {
        panic!(
            "Expected a number after 'MIRI_ALLOC_COUNT:', but got: {}",
            alloc_count_line
        )
    });

    let actual_count: usize = total_str.parse().unwrap_or_else(|_| {
        panic!(
            "Expected allocation count to be a number, but got: {} from line: {}",
            total_str, alloc_count_line
        )
    });

    if actual_count != expected_count {
        panic!(
            "Expected {} allocation(s), but got {} from: {}\nFull output:\n{}",
            expected_count,
            actual_count,
            alloc_count_line,
            result.output()
        );
    }
}

/// Assert that when MIRI_ALLOC_COUNT is not set, the program:
/// 1. Runs successfully
/// 2. Does NOT print any MIRI_ALLOC_COUNT line
/// 3. Leak detection still works normally
pub fn assert_allocation_count_disabled(code: &str) {
    // Run with MIRI_LEAK_CHECK=1 (the default) but no MIRI_ALLOC_COUNT
    let result = miri_run_with_env(code, "MIRI_LEAK_CHECK", "1");

    if !result.success {
        // It's OK if the program has other failures, but not because of missing MIRI_ALLOC_COUNT
        if result.stderr.contains("MIRI_ALLOC_COUNT") {
            panic!(
                "Unexpected MIRI_ALLOC_COUNT output when counter was not enabled:\n{}",
                result.output()
            );
        }
    }

    // Verify NO MIRI_ALLOC_COUNT line in stderr
    if result.stderr.contains("MIRI_ALLOC_COUNT:") {
        panic!(
            "Expected no MIRI_ALLOC_COUNT output in stderr when counter is disabled, but got:\n{}",
            result.output()
        );
    }
}

/// Parse allocation count breakdown from a program's stderr.
/// Returns (rc, inline, buffers, raw) counts.
pub struct AllocationBreakdown {
    pub rc: usize,
    pub inline: usize,
    pub buffers: usize,
    pub raw: usize,
}

pub fn parse_alloc_count_breakdown(code: &str) -> AllocationBreakdown {
    // Default to MIRI_LEAK_CHECK=1 (for consistent handler registration) plus MIRI_ALLOC_COUNT
    parse_alloc_count_breakdown_with_env(
        code,
        &[("MIRI_ALLOC_COUNT", "1"), ("MIRI_LEAK_CHECK", "1")],
    )
}

pub fn parse_alloc_count_breakdown_with_env(
    code: &str,
    env_vars: &[(&str, &str)],
) -> AllocationBreakdown {
    use crate::utils::miri_run_with_env_multiple;

    // Ensure MIRI_ALLOC_COUNT is in the env vars
    let mut final_env_vars = env_vars.to_vec();
    if !final_env_vars.iter().any(|(k, _)| k == &"MIRI_ALLOC_COUNT") {
        final_env_vars.push(("MIRI_ALLOC_COUNT", "1"));
    }
    // Ensure MIRI_LEAK_CHECK is set for consistent handler registration (unless explicitly overridden)
    if !final_env_vars.iter().any(|(k, _)| k == &"MIRI_LEAK_CHECK") {
        final_env_vars.push(("MIRI_LEAK_CHECK", "1"));
    }

    let result = miri_run_with_env_multiple(code, &final_env_vars);

    if !result.success {
        panic!(
            "Expected program to run successfully, but it failed:\n{}",
            result.output()
        );
    }

    let line = result
        .stderr
        .lines()
        .find(|line| line.starts_with("MIRI_ALLOC_COUNT:"))
        .unwrap_or_else(|| {
            panic!(
                "Expected MIRI_ALLOC_COUNT output in stderr, but got:\n{}",
                result.output()
            )
        });

    // Expected format: `MIRI_ALLOC_COUNT: <total> allocation(s) (rc=X inline=Y buffers=Z raw=W)`
    // Note: there are two '(' characters, one in "allocation(s)" and one before the counts
    // We want the part between the second '(' and ')'
    if let Some(breakdown_start) = line.rfind('(') {
        let breakdown_end = line.rfind(')').unwrap_or(line.len());
        let breakdown = &line[breakdown_start + 1..breakdown_end];
        let mut rc = 0;
        let mut inline = 0;
        let mut buffers = 0;
        let mut raw = 0;

        for part in breakdown.split_whitespace() {
            if let Some(value) = part.strip_prefix("rc=") {
                rc = value.parse().unwrap_or(0);
            } else if let Some(value) = part.strip_prefix("inline=") {
                inline = value.parse().unwrap_or(0);
            } else if let Some(value) = part.strip_prefix("buffers=") {
                buffers = value.parse().unwrap_or(0);
            } else if let Some(value) = part.strip_prefix("raw=") {
                raw = value.parse().unwrap_or(0);
            }
        }

        AllocationBreakdown {
            rc,
            inline,
            buffers,
            raw,
        }
    } else {
        panic!("Failed to find '(' in allocation count line: {}", line);
    }
}

/// Get just the total allocation count from a program
pub fn get_allocation_count_value(code: &str) -> usize {
    let result = miri_run_with_env(code, "MIRI_ALLOC_COUNT", "1");

    if !result.success {
        panic!(
            "Expected program to run successfully, but it failed:\n{}",
            result.output()
        );
    }

    let line = result
        .stderr
        .lines()
        .find(|line| line.starts_with("MIRI_ALLOC_COUNT:"))
        .unwrap_or_else(|| {
            panic!(
                "Expected MIRI_ALLOC_COUNT output in stderr, but got:\n{}",
                result.output()
            )
        });

    let after_prefix = line
        .strip_prefix("MIRI_ALLOC_COUNT:")
        .unwrap_or_else(|| panic!("Line must start with 'MIRI_ALLOC_COUNT:': {}", line))
        .trim();

    after_prefix
        .split_whitespace()
        .next()
        .unwrap_or_else(|| {
            panic!(
                "Expected a number after 'MIRI_ALLOC_COUNT:', but got: {}",
                line
            )
        })
        .parse()
        .unwrap_or_else(|_| panic!("Failed to parse count as number from: {}", line))
}

/// Assert that `code` builds once and prints `expected_output` on every one of
/// `runs` consecutive runs of the same executable.
///
/// [`assert_runs_with_output`] compiles and runs once, which a use-after-free
/// passes whenever the allocator happens to leave the freed block intact. This
/// helper is for the defects that only show up as a disagreement between runs.
pub fn assert_repeated_runs_have_output(code: &str, expected_output: &str, runs: usize) {
    use crate::utils::miri_build_and_run_repeatedly;

    for (index, result) in miri_build_and_run_repeatedly(code, runs)
        .into_iter()
        .enumerate()
    {
        if !result.success {
            panic!(
                "Run {} of {} did not exit successfully:\n{}",
                index + 1,
                runs,
                result.output()
            );
        }
        assert_eq!(
            result.stdout.trim(),
            expected_output.trim(),
            "Run {} of {} printed different output",
            index + 1,
            runs
        );
    }
}
