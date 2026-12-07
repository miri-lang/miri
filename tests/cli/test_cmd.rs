// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::utils::miri_cmd;
use predicates::prelude::PredicateBooleanExt;
use std::io::Write;
use std::path::Path;
use tempfile::TempDir;

/// Writes one `.mi` file into a fresh directory and returns the directory.
///
/// The directory is returned rather than the path because it owns the
/// temporary tree: dropping it removes the file.
fn test_dir_with(name: &str, source: &str) -> TempDir {
    let dir = TempDir::new().expect("a temporary directory");
    write_file(dir.path(), name, source);
    dir
}

fn write_file(dir: &Path, name: &str, source: &str) {
    let mut file = std::fs::File::create(dir.join(name)).expect("a test source file");
    write!(file, "{}", source).expect("the source is written");
}

/// Assertions come from `system.testing`, so a test file that asserts must
/// import it. Without the import the file fails to *compile*, which would make
/// a test asserting on failure pass for entirely the wrong reason.
const TESTING_IMPORT: &str = "use system.testing\n\n";

#[test]
fn test_test_command_help() {
    let mut cmd = miri_cmd();
    cmd.arg("test").arg("--help").assert().success();
}

/// A run that found nothing to execute is not a run that passed. An author who
/// guessed the wrong syntax for declaring a test writes a file, runs the suite,
/// and would otherwise be told it passed.
#[test]
fn test_a_directory_whose_files_declare_no_test_is_not_a_pass() {
    let dir = test_dir_with("plain.mi", "fn helper()\n    var x = 1\n");
    write_file(dir.path(), "other.mi", "fn second()\n    var y = 2\n");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .code(2)
        .stdout(predicates::str::contains("error[MER_BLD_025]"))
        // The count is what tells a reader the walk looked and found files,
        // rather than looking in the wrong place.
        .stdout(predicates::str::contains("read 2 .mi files"))
        .stdout(predicates::str::contains(
            "none of which declares a '@test' function",
        ))
        .stdout(predicates::str::contains("test result: FAILED"))
        // A run with nothing to report must not print an empty failures block.
        .stdout(predicates::str::contains("failures:").not());
}

/// Reading no files at all is a different mistake from reading files that
/// declare no test — usually a path that names an empty or wrong directory —
/// so the two do not share a sentence.
#[test]
fn test_an_empty_directory_says_it_read_nothing() {
    let dir = TempDir::new().expect("a temporary directory");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .code(2)
        .stdout(predicates::str::contains("error[MER_BLD_025]"))
        .stdout(predicates::str::contains("found no .mi files to read"))
        .stdout(predicates::str::contains(".mi files,").not())
        .stdout(predicates::str::contains("test result: FAILED"));
}

/// One file reads as one file. The count is the run's own report of what it
/// looked at, so it must not be spelled in a way that reads as a stock phrase.
#[test]
fn test_a_single_file_without_tests_is_counted_in_the_singular() {
    let dir = test_dir_with("plain.mi", "fn helper()\n    var x = 1\n");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg(dir.path().join("plain.mi"))
        .assert()
        .code(2)
        .stdout(predicates::str::contains("read 1 .mi file,"));
}

#[test]
fn test_a_run_that_discovered_nothing_is_not_ok_in_the_envelope() {
    let dir = test_dir_with("plain.mi", "fn helper()\n    var x = 1\n");

    let envelope = envelope_of(dir.path(), &["test", "--dir", ".", "--format", "json"]);

    assert_eq!(envelope["ok"], false, "envelope: {envelope}");
    assert_eq!(envelope["exitCode"], 2, "envelope: {envelope}");
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_BLD_025",
        "envelope: {envelope}"
    );
    assert!(
        envelope["diagnostics"][0]["help"].is_string(),
        "the refusal must say what a test looks like: {envelope}"
    );
    // The count travels as a number, so a consumer does not parse it out of
    // prose to tell "looked and found nothing" from "looked nowhere".
    assert_eq!(envelope["tests"]["filesRead"], 1, "envelope: {envelope}");
    assert_eq!(envelope["tests"]["total"], 0, "envelope: {envelope}");
}

#[test]
fn test_an_empty_directory_reports_no_files_read_in_the_envelope() {
    let dir = TempDir::new().expect("a temporary directory");

    let envelope = envelope_of(dir.path(), &["test", "--dir", ".", "--format", "json"]);

    assert_eq!(envelope["ok"], false, "envelope: {envelope}");
    assert_eq!(envelope["tests"]["filesRead"], 0, "envelope: {envelope}");
}

/// A file that declares a test keeps the run honest: the refusal fires on the
/// absence of tests, not on the presence of files that merely have none.
#[test]
fn test_a_directory_holding_one_test_beside_plain_files_runs_green() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_adds()\n    assert(1 + 1 == 2)\n",
            TESTING_IMPORT
        ),
    );
    write_file(dir.path(), "plain.mi", "fn helper()\n    var x = 1\n");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("test result: ok. 1 passed"))
        .stdout(predicates::str::contains("MER_BLD_025").not());
}

#[test]
fn test_passing_test_is_reported_ok() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_adds()\n    assert(1 + 1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("test math.mi::test_adds ... ok"))
        .stdout(predicates::str::contains(
            "test result: ok. 1 passed; 0 failed; 0 ignored",
        ));
}

/// The failure must carry the assertion's own `path:line` message, which is
/// what proves the test really ran and really failed its assertion rather than
/// failing to compile.
#[test]
fn test_failing_assertion_reports_its_source_location() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_fails()\n    assert(1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains(
            "test math.mi::test_fails ... FAILED",
        ))
        .stdout(predicates::str::contains("---- math.mi::test_fails ----"))
        .stdout(predicates::str::contains("assertion failed at"))
        .stdout(predicates::str::contains("math.mi:5"))
        .stdout(predicates::str::contains(
            "test result: FAILED. 0 passed; 1 failed; 0 ignored",
        ));
}

/// A failing assertion terminates its own process, so the isolation boundary is
/// what lets a later test still run.
#[test]
fn test_a_failure_does_not_abort_the_remaining_tests() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_first_fails()\n    assert(1 == 2)\n\n@test\nfn test_second_runs()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains(
            "test math.mi::test_first_fails ... FAILED",
        ))
        .stdout(predicates::str::contains(
            "test math.mi::test_second_runs ... ok",
        ))
        .stdout(predicates::str::contains(
            "test result: FAILED. 1 passed; 1 failed; 0 ignored",
        ));
}

/// The body asserts something false, so reporting it as ignored rather than
/// failed is only possible if it was never executed.
#[test]
fn test_ignored_test_is_skipped_and_shows_its_reason() {
    let dir = test_dir_with(
        "skipped.mi",
        &format!(
            "{}@test\n@ignore(\"flaky on CI\")\nfn test_skipped()\n    assert(1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "test skipped.mi::test_skipped ... ignored, flaky on CI",
        ))
        .stdout(predicates::str::contains(
            "test result: ok. 0 passed; 0 failed; 1 ignored",
        ));
}

#[test]
fn test_xfail_test_that_fails_keeps_the_run_green() {
    let dir = test_dir_with(
        "bug.mi",
        &format!(
            "{}@test\n@xfail(\"known bug\")\nfn test_known_bug()\n    assert(1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "test bug.mi::test_known_bug ... ok (expected failure)",
        ))
        .stdout(predicates::str::contains("test result: ok. 1 passed"));
}

#[test]
fn test_xfail_test_that_passes_fails_the_run() {
    let dir = test_dir_with(
        "fixed.mi",
        &format!(
            "{}@test\n@xfail(\"should still be broken\")\nfn test_now_works()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("FAILED (unexpected pass)"))
        .stdout(predicates::str::contains("remove the marker"))
        .stdout(predicates::str::contains("test result: FAILED."));
}

/// The appended dispatcher declares `main`, so a file bringing its own would
/// produce a duplicate-symbol dump out of codegen. The runner refuses first.
#[test]
fn test_file_declaring_main_is_refused_not_silently_skipped() {
    let dir = test_dir_with(
        "has_main.mi",
        &format!(
            "{}@test\nfn test_a()\n    assert(1 == 1)\n\nfn main() int\n    return 0\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("not run:"))
        .stdout(predicates::str::contains("---- has_main.mi ----"))
        .stdout(predicates::str::contains("declares its own `main`"))
        .stdout(predicates::str::contains("1 file(s) not run"))
        // The raw codegen error must never reach the user.
        .stdout(predicates::str::contains("Duplicate definition").not());
}

/// Script-mode wrapping is skipped once a `main` exists, so these statements
/// would be dropped without a word. Refusing the file is what makes that
/// visible.
#[test]
fn test_file_with_top_level_statements_is_refused() {
    let dir = test_dir_with(
        "toplevel.mi",
        &format!(
            "{}println(\"top level\")\n\n@test\nfn test_a()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("---- toplevel.mi ----"))
        .stdout(predicates::str::contains(
            "has executable statements outside a function",
        ));
}

/// A test file whose syntax broke must not disappear into "0 tests, ok".
#[test]
fn test_unparseable_file_declaring_tests_is_refused() {
    let dir = test_dir_with(
        "broken.mi",
        &format!(
            "{}@test\nfn test_broken(\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("---- broken.mi ----"))
        .stdout(predicates::str::contains("does not parse"));
}

/// A file that neither parses nor mentions `@test` is simply not a test file.
/// The repository ships deliberately invalid `.mi` fixtures, and they must not
/// turn every run red.
#[test]
fn test_unparseable_file_without_tests_is_ignored_quietly() {
    // A file that declares a test sits beside it, so the run has something to
    // execute and the broken file's silence is what the verdict proves.
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_adds()\n    assert(1 + 1 == 2)\n",
            TESTING_IMPORT
        ),
    );
    write_file(dir.path(), "notatest.mi", "fn broken(\n");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("test result: ok. 1 passed"))
        .stdout(predicates::str::contains("not run:").not())
        .stdout(predicates::str::contains("notatest.mi").not());
}

#[test]
fn test_compile_error_is_rendered_as_a_diagnostic() {
    // No `use system.testing`, so `assert` is undefined.
    let dir = test_dir_with("noimport.mi", "@test\nfn test_a()\n    assert(1 == 1)\n");

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("error[MER_TYP_034]"))
        .stdout(predicates::str::contains("Undefined variable: assert"))
        // The span must point at the user's own line, not into the appended
        // dispatcher, and never at a debug dump of the error value.
        .stdout(predicates::str::contains("noimport.mi:3:5"))
        .stdout(predicates::str::contains("TypeError {").not());
}

#[test]
fn test_filter_selects_by_test_name() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_adds()\n    assert(1 == 1)\n\n@test\nfn test_divides()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--filter")
        .arg("divides")
        .assert()
        .success()
        .stdout(predicates::str::contains("test_divides"))
        .stdout(predicates::str::contains("test_adds").not())
        .stdout(predicates::str::contains("test result: ok. 1 passed"));
}

#[test]
fn test_json_format_reports_outcomes_and_counts() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_ok()\n    assert(1 == 1)\n\n@test\n@xfail(\"known\")\nfn test_bug()\n    assert(1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let output = miri_cmd()
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("the test command runs");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("the output parses as JSON");

    // Verify envelope structure
    assert_eq!(parsed["command"], "test");
    assert!(parsed["ok"].is_boolean());
    assert!(parsed["schemaVersion"].is_number());
    assert!(parsed["exitCode"].is_number());
    assert!(parsed["durationMs"].is_number());

    // Test summary is nested under "tests"
    let tests = &parsed["tests"];
    assert!(tests.is_object());

    assert_eq!(tests["total"], 2);
    assert_eq!(tests["passed"], 2);
    assert_eq!(tests["failed"], 0);
    assert_eq!(tests["ignored"], 0);
    assert_eq!(tests["rejectedFiles"].as_array().map(Vec::len), Some(0));

    let results = tests["results"].as_array().expect("results is an array");
    assert_eq!(results.len(), 2);
    for entry in results {
        assert!(entry["path"].is_string());
        assert!(entry["name"].is_string());
        assert!(entry["outcome"].is_string());
        // `detail` is present when there is something to say (e.g., ignore reason, error output),
        // or absent when the test simply passed or failed.
    }
    assert_eq!(results[0]["outcome"], "passed");
    assert_eq!(results[1]["outcome"], "expected_failure");
}

/// Two files in one directory each get their own compile and their own report
/// lines, so discovery is not limited to a single file.
#[test]
fn test_tests_are_discovered_across_multiple_files() {
    let dir = TempDir::new().expect("a temporary directory");
    write_file(
        dir.path(),
        "first.mi",
        &format!(
            "{}@test\nfn test_one()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );
    write_file(
        dir.path(),
        "second.mi",
        &format!(
            "{}@test\nfn test_two()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("test_one"))
        .stdout(predicates::str::contains("test_two"))
        .stdout(predicates::str::contains("test result: ok. 2 passed"));
}

#[test]
fn test_filter_matching_nothing_runs_no_tests() {
    let dir = test_dir_with(
        "math.mi",
        &format!(
            "{}@test\nfn test_adds()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--filter")
        .arg("no_such_test")
        .assert()
        .success()
        .stdout(predicates::str::contains("running 0 tests"))
        .stdout(predicates::str::contains("test_adds").not())
        .stdout(predicates::str::contains("test result: ok"));
}

/// `@ignore` wins over `@xfail`: an ignored test is never spawned, so there is
/// no outcome for the expected-failure rule to invert. The body asserts
/// something false, which is what proves it did not run.
#[test]
fn test_ignore_takes_precedence_over_xfail() {
    let dir = test_dir_with(
        "both.mi",
        &format!(
            "{}@test\n@ignore(\"flaky on CI\")\n@xfail(\"also broken\")\nfn test_both()\n    assert(1 == 2)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "test both.mi::test_both ... ignored, flaky on CI",
        ))
        .stdout(predicates::str::contains("expected failure").not())
        .stdout(predicates::str::contains(
            "test result: ok. 0 passed; 0 failed; 1 ignored",
        ));
}

#[test]
fn test_tests_are_discovered_in_nested_directories() {
    let dir = TempDir::new().expect("a temporary directory");
    let nested = dir.path().join("suite");
    std::fs::create_dir(&nested).expect("a nested directory");

    write_file(
        dir.path(),
        "top.mi",
        &format!(
            "{}@test\nfn test_top()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );
    write_file(
        &nested,
        "inner.mi",
        &format!(
            "{}@test\nfn test_inner()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("top.mi::test_top"))
        // The nested path is shown relative to the searched directory.
        .stdout(predicates::str::contains("suite/inner.mi::test_inner"))
        .stdout(predicates::str::contains("test result: ok. 2 passed"));
}

/// A file that will not compile runs none of the tests it declares, and the run
/// says so — otherwise a broken file would report a partial pass.
#[test]
fn test_a_file_that_will_not_compile_runs_none_of_its_tests() {
    // No `use system.testing`, so `assert` is undefined for both tests.
    let dir = test_dir_with(
        "broken.mi",
        "@test\nfn test_a()\n    assert(1 == 1)\n\n@test\nfn test_b()\n    assert(1 == 1)\n",
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("error[MER_TYP_034]"))
        .stdout(predicates::str::contains(
            "test result: FAILED. 0 passed; 0 failed; 0 ignored; 1 file(s) not run",
        ));
}

/// Nothing needs compiling when every test in a file is ignored. The file
/// would not compile if it were built, so a clean ignored run proves the
/// compile was skipped.
#[test]
fn test_file_with_only_ignored_tests_is_never_compiled() {
    let dir = test_dir_with(
        "allignored.mi",
        "@test\n@ignore(\"not ready\")\nfn test_a()\n    assert(1 == 1)\n",
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("ignored, not ready"))
        .stdout(predicates::str::contains("error[MER_TYP_034]").not())
        .stdout(predicates::str::contains(
            "test result: ok. 0 passed; 0 failed; 1 ignored",
        ));
}

// Tests for structured assertion failure reporting in JSON format

#[test]
fn test_json_assert_eq_failure_has_structured_fields() {
    let dir = test_dir_with(
        "assert_eq_test.mi",
        &format!(
            "{}@test\nfn test_eq_fails()\n    assert_eq(42, 41, \"off by one\")\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    // Verify structure exists and has fields
    let results = json["tests"]["results"]
        .as_array()
        .expect("results should be an array");
    let result = results.first().expect("should have at least one result");

    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert_eq!(result["code"].as_str(), Some("MER_RT_005"));
    assert!(result["line"].is_number(), "line should be a number");
    assert!(result["column"].is_number(), "column should be a number");
    assert_eq!(result["expected"].as_str(), Some("41"));
    assert_eq!(result["actual"].as_str(), Some("42"));
    assert_eq!(result["message"].as_str(), Some("off by one"));

    // Verify exit code
    assert_eq!(
        output.status.code(),
        Some(1),
        "exit code should be 1 for test failure"
    );
    assert_eq!(
        json["exitCode"].as_i64(),
        Some(1),
        "JSON exitCode should also be 1"
    );
}

#[test]
fn test_json_assert_eq_list_failure_names_the_first_difference() {
    let dir = test_dir_with(
        "assert_eq_list_test.mi",
        &format!(
            "use system.collections.list\n{}@test\nfn test_lists_differ()\n    assert_eq(List([1, 2, 3]), List([1, 5, 3]))\n",
            TESTING_IMPORT
        ),
    );

    let output = miri_cmd()
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");
    let result = &json["tests"]["results"][0];

    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert_eq!(result["expected"].as_str(), Some("List([1, 5, 3])"));
    assert_eq!(result["actual"].as_str(), Some("List([1, 2, 3])"));
    assert_eq!(
        result["difference"].as_str(),
        Some("first difference at index 1: expected 5, got 2")
    );
    assert!(
        result["message"].is_null(),
        "the difference does not travel in the user's message field"
    );
}

#[test]
fn test_json_assert_eq_scalar_failure_has_no_difference() {
    let dir = test_dir_with(
        "assert_eq_scalar_test.mi",
        &format!(
            "{}@test\nfn test_scalars_differ()\n    assert_eq(1, 2)\n",
            TESTING_IMPORT
        ),
    );

    let output = miri_cmd()
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&output.stdout))
        .expect("output should be valid JSON");
    let result = &json["tests"]["results"][0];

    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert!(
        result["difference"].is_null(),
        "a scalar comparison carries no difference: {result}"
    );
}

#[test]
fn test_json_assert_ne_failure_has_structured_fields() {
    let dir = test_dir_with(
        "assert_ne_test.mi",
        &format!(
            "{}@test\nfn test_ne_fails()\n    assert_ne(5, 5, \"values must differ\")\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let results = json["tests"]["results"]
        .as_array()
        .expect("results should be an array");
    let result = results.first().expect("should have at least one result");

    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert_eq!(result["code"].as_str(), Some("MER_RT_005"));
    assert!(result["line"].is_number(), "line should be a number");
    assert!(result["column"].is_number(), "column should be a number");
    // assert_ne does not report expected value, only actual
    assert!(
        result["expected"].is_null(),
        "expected should not be present for assert_ne"
    );
    assert_eq!(result["actual"].as_str(), Some("5"));
    assert_eq!(result["message"].as_str(), Some("values must differ"));
}

#[test]
fn test_json_bare_assert_has_expression_text() {
    let dir = test_dir_with(
        "bare_assert_test.mi",
        &format!(
            "{}@test\nfn test_bare_assert()\n    assert(1 == 2, \"should be equal\")\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    assert_eq!(result["outcome"].as_str(), Some("failed"));
    // The expression text should be exactly the condition from the assert
    assert_eq!(
        result["expression"].as_str(),
        Some("1 == 2"),
        "expression should be the exact condition"
    );
    assert_eq!(
        result["message"].as_str(),
        Some("should be equal"),
        "message should be preserved"
    );
}

#[test]
fn test_json_passing_test_has_no_structured_fields() {
    let dir = test_dir_with(
        "passing_test.mi",
        &format!(
            "{}@test\nfn test_passes()\n    assert(1 == 1)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    assert_eq!(result["outcome"].as_str(), Some("passed"));
    // Passing tests should not have these fields
    assert!(
        result.get("code").is_none() || result["code"].is_null(),
        "passing test should not have code"
    );
    assert!(
        result.get("line").is_none() || result["line"].is_null(),
        "passing test should not have line"
    );
    assert!(
        result.get("expression").is_none() || result["expression"].is_null(),
        "passing test should not have expression"
    );

    // Process exit code should be 0
    assert_eq!(
        output.status.code(),
        Some(0),
        "exit code should be 0 for passing"
    );
    assert_eq!(
        json["exitCode"].as_i64(),
        Some(0),
        "JSON exitCode should be 0"
    );
}

#[test]
fn test_json_assert_panics_closure_did_not_panic() {
    let dir = test_dir_with(
        "assert_panics_test.mi",
        &format!(
            "{}@test\nfn test_panics_fails()\n    assert_panics(fn(): println(\"hi\"))\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert_eq!(result["code"].as_str(), Some("MER_RT_005"));
    assert!(result["line"].is_number(), "line should be a number");
    assert!(result["column"].is_number(), "column should be a number");
    // assert_panics has a message when closure doesn't panic
    assert!(result["message"].is_string(), "message should be present");
}

#[test]
fn test_json_assert_panics_message_mismatch() {
    let dir = test_dir_with(
        "assert_panics_msg_test.mi",
        &format!(
            "{}@test\nfn test_panics_msg_fails()\n    assert_panics(fn(): panic(\"wrong\"), \"expected\")\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    assert_eq!(result["outcome"].as_str(), Some("failed"));
    assert_eq!(result["code"].as_str(), Some("MER_RT_005"));
    assert!(result["line"].is_number(), "line should be a number");
    assert!(result["column"].is_number(), "column should be a number");
    // assert_panics with message mismatch has expected and actual
    assert_eq!(
        result["expected"].as_str(),
        Some("expected"),
        "expected message should be in JSON"
    );
    assert_eq!(
        result["actual"].as_str(),
        Some("wrong"),
        "actual panic message should be in JSON"
    );
}

#[test]
fn test_exit_code_2_when_file_rejected() {
    let dir = test_dir_with(
        "unparseable.mi",
        "this is not valid miri code }{][\n@test\nfn test()\n",
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    // Exit code should be 2 (rejected file takes priority)
    assert_eq!(
        output.status.code(),
        Some(2),
        "exit code should be 2 when file is rejected"
    );

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    assert_eq!(
        json["exitCode"].as_i64(),
        Some(2),
        "JSON exitCode should also be 2"
    );

    // Should have rejected files
    assert!(
        json["tests"]["rejectedFiles"].as_array().unwrap().len() > 0,
        "should have rejected files"
    );
}

#[test]
fn test_column_is_1_indexed_and_accurate() {
    let dir = test_dir_with(
        "column_test.mi",
        &format!(
            "{}@test\nfn test_column()\n    var x = 5\n    assert_eq(x, 6)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    let column = result["column"]
        .as_u64()
        .expect("column should be a positive number");
    // Column should be 5: 4 spaces (1-4) + 'a' (5) in "assert_eq"
    assert_eq!(
        column, 5,
        "column should point to the start of assert_eq (1-indexed)"
    );
}

#[test]
fn test_column_scales_with_indent() {
    let dir = test_dir_with(
        "column_deep_test.mi",
        &format!(
            "{}@test\nfn test_column_deep()\n    if true:\n        if true:\n            assert_eq(7, 8)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("test command should run");

    let json_text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&json_text).expect("output should be valid JSON");

    let result = json["tests"]["results"][0].clone();
    let column = result["column"]
        .as_u64()
        .expect("column should be a positive number");
    // Column should be 13: 12 spaces (1-12) + 'a' (13) in "assert_eq" at deepest indent
    assert_eq!(
        column, 13,
        "column should point to start of assert_eq at 12-space indent (1-indexed)"
    );
}

/// A run that names one file runs that file and nothing else. A sibling whose
/// name contains the named one is not swept in, which is what a caller asked
/// for by naming a file rather than the directory holding it.
#[test]
fn test_a_named_file_runs_alone() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("a.mi"),
        "use system.testing\n\n@test\nfn test_alpha()\n    assert_eq(1, 1)\n",
    )
    .unwrap();
    // `xa.mi` contains `a.mi`, so selecting by substring would run it too.
    std::fs::write(
        directory.path().join("xa.mi"),
        "use system.testing\n\n@test\nfn test_gamma()\n    assert_eq(3, 3)\n",
    )
    .unwrap();

    let output = miri_cmd()
        .arg("test")
        .arg(directory.path().join("a.mi"))
        .arg("--format")
        .arg("json")
        .output()
        .expect("the test command runs");

    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("the output parses as JSON");

    assert_eq!(parsed["tests"]["total"], 1);
    assert_eq!(parsed["tests"]["passed"], 1);
    assert_eq!(parsed["tests"]["results"][0]["name"], "test_alpha");
    assert_eq!(output.status.code(), Some(0));
}

/// The directory form still walks, whether it is named positionally or with
/// the older `--dir` spelling.
#[test]
fn test_a_named_directory_walks_the_way_dir_does() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("a.mi"),
        "use system.testing\n\n@test\nfn test_alpha()\n    assert_eq(1, 1)\n",
    )
    .unwrap();
    std::fs::write(
        directory.path().join("b.mi"),
        "use system.testing\n\n@test\nfn test_beta()\n    assert_eq(2, 2)\n",
    )
    .unwrap();

    let total = |args: &[&str]| -> i64 {
        let output = miri_cmd()
            .args(args)
            .arg("--format")
            .arg("json")
            .output()
            .expect("the test command runs");
        let parsed: serde_json::Value =
            serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
                .expect("the output parses as JSON");
        parsed["tests"]["total"].as_i64().expect("a count")
    };

    let path = directory.path().to_str().expect("a printable path");
    assert_eq!(total(&["test", path]), 2);
    assert_eq!(total(&["test", "--dir", path]), 2);
}

/// A named file that cannot host a dispatcher is still a rejection, and a
/// rejection still outranks everything: the tests in it never ran, so the run
/// is incomplete rather than merely red.
#[test]
fn test_a_named_file_that_is_rejected_exits_two() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("broken.mi");
    std::fs::write(
        &path,
        "use system.testing\n\n@test\nfn test_broken(\n    assert(1 == 1)\n",
    )
    .unwrap();

    let output = miri_cmd()
        .arg("test")
        .arg(&path)
        .arg("--format")
        .arg("json")
        .output()
        .expect("the test command runs");

    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("the output parses as JSON");

    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["exitCode"], 2);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(parsed["tests"]["rejectedFiles"][0]["reason"], "unparseable");
}

/// A path that names nothing discovers no tests, and a run of no tests is
/// green. Reporting a mistyped path as a passing suite is the one answer this
/// command must not give.
#[test]
fn test_a_path_that_does_not_exist_is_reported_not_green() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("absent.mi");

    let output = miri_cmd()
        .arg("test")
        .arg(&missing)
        .arg("--format")
        .arg("json")
        .output()
        .expect("the test command runs");

    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("the output parses as JSON");

    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["diagnostics"][0]["code"], "MER_BLD_008");
    assert_eq!(output.status.code(), Some(1));
}

/// Naming one file still resolves its imports from the directory holding it,
/// so a test that uses a sibling module runs the same way it does under a walk.
#[test]
fn test_a_named_file_resolves_its_sibling_imports() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("util.mi"),
        "public fn helper() int:\n    return 42\n",
    )
    .unwrap();
    let path = directory.path().join("main.mi");
    std::fs::write(
        &path,
        "use system.testing\nuse util\n\n@test\nfn test_helper()\n    assert_eq(helper(), 42)\n",
    )
    .unwrap();

    let output = miri_cmd()
        .arg("test")
        .arg(&path)
        .arg("--format")
        .arg("json")
        .output()
        .expect("the test command runs");

    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("the output parses as JSON");

    assert_eq!(parsed["tests"]["passed"], 1, "{}", parsed);
    assert_eq!(output.status.code(), Some(0));
}

/// A test the operating system kills carries the same diagnostic code the
/// `run` command reports for that signal. Before this, the runner had a
/// crashed outcome but no code, leaving a tool with nothing to explain.
#[test]
fn test_signal_killed_test_carries_the_signal_diagnostic_code() {
    let dir = test_dir_with(
        "crash.mi",
        "runtime \"core\" fn miri_rt_test_simulate_wild_read()\n\n@test\nfn test_faults()\n    miri_rt_test_simulate_wild_read()\n",
    );

    let output = miri_cmd()
        .arg("test")
        .arg("--dir")
        .arg(dir.path())
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    let result = &parsed["tests"]["results"][0];
    assert_eq!(result["outcome"], "crashed");
    assert_eq!(result["code"], "MER_RT_006");
    assert_eq!(result["detail"], "terminated by signal 11 (SIGSEGV)");
}

/// A file with one fault and two tests: the fault belongs to the file, not to
/// either test.
const ONE_FAULT_TWO_TESTS: &str =
    "@test\nfn test_a()\n    assert_eq(1, 1)\n\n@test\nfn test_b()\n    let x = 1\n";

/// Run a command in `dir` and return its parsed JSON envelope.
fn envelope_of(dir: &Path, arguments: &[&str]) -> serde_json::Value {
    let mut cmd = miri_cmd();
    let output = cmd
        .args(arguments)
        .current_dir(dir)
        .output()
        .expect("the compiler binary should start");
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&text).unwrap_or_else(|error| {
        panic!(
            "`miri {}` should print an envelope: {error}\n{text}",
            arguments.join(" ")
        )
    })
}

#[test]
fn test_a_compile_failure_carries_the_diagnostics_check_would_have_given() {
    // An agent driving the runner learns from the same envelope it reads after
    // a `check`: one `fix --apply` clears this file, and the repair is what
    // says so.
    let dir = test_dir_with("noimport.mi", ONE_FAULT_TWO_TESTS);

    let checked = envelope_of(dir.path(), &["check", "noimport.mi", "--format", "json"]);
    let tested = envelope_of(dir.path(), &["test", "noimport.mi", "--format", "json"]);

    assert_eq!(
        tested["diagnostics"], checked["diagnostics"],
        "the runner should surface the diagnostics a check of the same file reports\ncheck: {}\ntest:  {}",
        checked["diagnostics"], tested["diagnostics"]
    );

    let first = &tested["diagnostics"][0];
    assert_eq!(first["code"], "MER_TYP_034");
    assert_eq!(
        first["repair"]["id"], "add-import",
        "the repair must survive the runner: {first}"
    );
}

#[test]
fn test_a_compile_failure_is_reported_once_not_once_per_test() {
    // Two tests over a file with one error produced two copies of it; twenty
    // tests would have produced twenty. The file failed to compile once.
    let dir = test_dir_with("noimport.mi", ONE_FAULT_TWO_TESTS);

    let mut cmd = miri_cmd();
    let output = cmd
        .arg("test")
        .arg("noimport.mi")
        .current_dir(dir.path())
        .output()
        .expect("the compiler binary should start");
    let rendered = String::from_utf8_lossy(&output.stdout);

    assert_eq!(
        rendered.matches("Undefined variable: assert_eq").count(),
        1,
        "the file's one error belongs in the report once, got:\n{rendered}"
    );
}

#[test]
fn test_the_tests_in_a_file_that_does_not_compile_are_not_run() {
    // Reporting them as failures says two tests ran and disagreed with their
    // assertions. Neither was ever built.
    let dir = test_dir_with("noimport.mi", ONE_FAULT_TWO_TESTS);
    let tested = envelope_of(dir.path(), &["test", "noimport.mi", "--format", "json"]);

    assert_eq!(
        tested["tests"]["results"].as_array().map(Vec::len),
        Some(0),
        "no test ran: {}",
        tested["tests"]
    );
    assert_eq!(tested["tests"]["failed"], 0);

    let rejected = tested["tests"]["rejectedFiles"]
        .as_array()
        .expect("the envelope lists the files that were not run");
    assert_eq!(rejected.len(), 1, "one file was not run: {rejected:?}");
    assert_eq!(rejected[0]["path"], "noimport.mi");
    assert_eq!(rejected[0]["reason"], "does_not_compile");
    assert_eq!(
        tested["exitCode"], 2,
        "a file that never ran is an incomplete run, not a failing one"
    );
}

#[test]
fn test_a_file_that_does_not_compile_is_listed_under_not_run() {
    let dir = test_dir_with("noimport.mi", ONE_FAULT_TWO_TESTS);

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("noimport.mi")
        .current_dir(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("not run:"))
        .stdout(predicates::str::contains("---- noimport.mi ----"))
        .stdout(predicates::str::contains("error[MER_TYP_034]"))
        // No test line claims a verdict about a test that was never built.
        .stdout(predicates::str::contains("test noimport.mi::test_a").not())
        .stdout(predicates::str::contains("failures:").not());
}

#[test]
fn test_the_rendered_compile_error_reads_the_way_check_renders_it() {
    // The two commands run the same frontend over the same file, so a person
    // reading one and then the other should not have to translate.
    let dir = test_dir_with("noimport.mi", ONE_FAULT_TWO_TESTS);

    let mut check = miri_cmd();
    let checked = check
        .arg("check")
        .arg("noimport.mi")
        .current_dir(dir.path())
        .output()
        .expect("the compiler binary should start");

    let mut test = miri_cmd();
    let tested = test
        .arg("test")
        .arg("noimport.mi")
        .current_dir(dir.path())
        .output()
        .expect("the compiler binary should start");

    // The location line is the one difference on purpose: the runner names the
    // file the way the rest of its report names it, relative to what was
    // searched, while `check` answers about the path it was handed.
    let body = |text: &str| -> String {
        text.lines()
            .filter(|line| !line.trim_start().starts_with("-->"))
            .map(|line| format!("{line}\n"))
            .collect()
    };

    let expected = body(&String::from_utf8_lossy(&checked.stderr));
    let rendered = String::from_utf8_lossy(&tested.stdout);
    assert!(
        !expected.trim().is_empty(),
        "the check should have reported something"
    );
    for line in expected.lines().filter(|line| !line.trim().is_empty()) {
        assert!(
            rendered.contains(line),
            "the runner should render the line `{line}` the way check does, got:\n{rendered}"
        );
    }
}

#[test]
fn test_a_file_that_does_not_compile_does_not_stop_the_files_that_do() {
    // One file's compile failure is one file's. The rest of the run still has
    // to happen, or a single broken file hides every result beside it.
    let dir = TempDir::new().expect("a temporary directory");
    write_file(dir.path(), "broken.mi", ONE_FAULT_TWO_TESTS);
    write_file(
        dir.path(),
        "good.mi",
        &format!(
            "{}@test\nfn test_ok()\n    assert_eq(1, 1)\n",
            TESTING_IMPORT
        ),
    );

    let tested = envelope_of(dir.path(), &["test", "--dir", ".", "--format", "json"]);

    assert_eq!(
        tested["tests"]["passed"], 1,
        "the file that compiles still runs: {}",
        tested["tests"]
    );
    assert_eq!(tested["tests"]["failed"], 0);
    assert_eq!(
        tested["tests"]["rejectedFiles"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        tested["exitCode"], 2,
        "a run missing a file's tests is incomplete, whatever the rest reported"
    );
    assert_eq!(tested["ok"], false);
}

/// A test that loops forever, beside one that passes.
const HANGS_AND_PASSES: &str = "use system.testing\n\n@test\nfn test_spins()\n    var n = 0\n    while true\n        n += 1\n\n@test\nfn test_adds()\n    assert(1 + 1 == 2)\n";

#[test]
fn test_a_test_past_its_time_limit_fails_and_the_run_goes_on() {
    let dir = test_dir_with("hangs.mi", HANGS_AND_PASSES);
    let started = std::time::Instant::now();
    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--timeout")
        .arg("2")
        .arg(dir.path())
        .assert()
        .code(1)
        .stdout(predicates::str::contains("test_spins"))
        .stdout(predicates::str::contains("did not finish within 2 s"))
        .stdout(predicates::str::contains("1 passed"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "the run ends soon after the limit, took {:?}",
        started.elapsed()
    );
}

/// A test whose `assert_panics` closure never ends. The closure runs in a
/// process of its own, which the time limit must stop with the test.
const SPINS_IN_ISOLATED_CLOSURE: &str = "use system.testing\n\nfn spin()\n    var n = 0\n    while true\n        n += 1\n\n@test\nfn test_spins_in_an_isolated_closure_probe()\n    assert_panics(fn(): spin())\n";

/// The ids of the processes whose command line mentions `marker`.
fn processes_mentioning(marker: &str) -> Vec<String> {
    let listed = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(marker)
        .output()
        .expect("pgrep runs");
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn test_a_timed_out_test_leaves_no_process_behind() {
    let marker = "test_spins_in_an_isolated_closure_probe";
    let dir = test_dir_with("spins.mi", SPINS_IN_ISOLATED_CLOSURE);
    miri_cmd()
        .arg("test")
        .arg("--timeout")
        .arg("1")
        .arg(dir.path())
        .assert()
        .code(1)
        .stdout(predicates::str::contains("did not finish within 1 s"));
    let mut left = processes_mentioning(marker);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !left.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
        left = processes_mentioning(marker);
    }
    for pid in &left {
        let _ = std::process::Command::new("kill")
            .arg("-9")
            .arg(pid)
            .status();
    }
    assert!(left.is_empty(), "processes left running: {left:?}");
}

#[test]
fn test_a_timed_out_test_is_a_failure_in_the_envelope() {
    let dir = test_dir_with("hangs.mi", HANGS_AND_PASSES);
    let output = miri_cmd()
        .arg("test")
        .arg("--timeout")
        .arg("1")
        .arg("--format")
        .arg("json")
        .arg(dir.path())
        .output()
        .expect("the test command runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "got: {stdout}");
    assert!(
        stdout.contains("did not finish within 1 s"),
        "got: {stdout}"
    );
    assert!(stdout.contains("\"failed\""), "got: {stdout}");
}

#[test]
fn test_the_help_names_the_default_time_limit() {
    miri_cmd()
        .arg("test")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicates::str::contains("--timeout"))
        .stdout(predicates::str::contains("60"));
}

/// A test file importing the solution it tests reports a literal error in the
/// solution against the solution's own file and line, not the test file's.
#[test]
fn test_a_literal_error_in_an_imported_solution_names_the_solution_file() {
    let dir = test_dir_with(
        "solution.mi",
        "const TOO_BIG = 9223372036854775808 as i128\n\nfn answer() int\n    42\n",
    );
    write_file(
        dir.path(),
        "solution_test.mi",
        &format!(
            "{}use local.solution\n\n@test\nfn test_answer()\n    assert(answer() == 42)\n",
            TESTING_IMPORT
        ),
    );

    let mut cmd = miri_cmd();
    cmd.arg("test")
        .arg("--dir")
        .arg(dir.path())
        .assert()
        .failure()
        .stdout(predicates::str::contains("error[MER_TYP_068]"))
        .stdout(predicates::str::contains("solution.mi:1:17"))
        .stdout(predicates::str::contains("const TOO_BIG"))
        .stdout(predicates::str::contains("solution_test.mi:1:17").not());
}
