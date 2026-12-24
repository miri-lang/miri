// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::utils::miri_cmd;
use miri::diagnostics::json::DiagnosticsEnvelope;
use std::io::Write;
use tempfile::NamedTempFile;

fn create_test_file(content: &str) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    write!(file, "{}", content).unwrap();
    file
}

const VALID_MAIN: &str = r#"fn main() int
    42
"#;

const TYPE_ERROR_CODE: &str = r#"fn main() int
    if 42
        100
    200
"#;

const DEPRECATED_FUNCTION: &str = r#"@deprecated("use new_name instead")
fn old_name() int
    1

fn main() int
    old_name()
"#;

#[test]
fn test_check_format_json_valid() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["command"], "check");
    assert!(parsed["diagnostics"].is_array());
    assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 0);
}

#[test]
fn test_check_format_json_with_error() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["command"], "check");
    let diags = parsed["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty());

    let first_diag = &diags[0];
    assert_eq!(first_diag["severity"], "error");
    assert!(first_diag["message"].is_string());
    // Verify code is a string (diagnostic code like "MER_TYP_002")
    assert!(
        first_diag["code"].is_string(),
        "code should be a string, got: {:?}",
        first_diag["code"]
    );
    // Verify line and column are present and valid
    assert!(first_diag["line"].is_number(), "line should be a number");
    assert!(
        first_diag["column"].is_number(),
        "column should be a number"
    );
    assert!(
        first_diag["length"].is_number(),
        "length should be a number"
    );
}

#[test]
fn test_check_format_json_no_ansi() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains("\x1b"),
        "JSON output should not contain ANSI escape codes"
    );
}

#[test]
fn test_build_format_json_success() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();
    let out_dir = tempfile::tempdir().unwrap();

    let output = miri_cmd()
        .arg("build")
        .arg(path)
        .arg("--out")
        .arg(out_dir.path().join("main"))
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["command"], "build");
    assert!(parsed["artifact"].is_string());
    assert!(!parsed["artifact"].as_str().unwrap().is_empty());
}

#[test]
fn test_check_format_pretty_default() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd().arg("check").arg(path).output().unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Pretty format should not parse as JSON
    let result = serde_json::from_str::<serde_json::Value>(&stdout);
    assert!(result.is_err(), "Default format should not be JSON");
}

#[test]
fn test_check_format_json_warnings_ok_true() {
    let file = create_test_file(DEPRECATED_FUNCTION);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    // Critical: warnings should NOT make ok false
    assert_eq!(
        parsed["ok"], true,
        "ok should be true when check succeeds, even with warnings"
    );
    assert_eq!(
        parsed["exitCode"], 0,
        "exitCode should be 0 when check succeeds"
    );
    assert_eq!(parsed["command"], "check");

    // Verify the warning is present
    let diags = parsed["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty(), "should have at least one warning");
    assert_eq!(
        diags[0]["severity"], "warning",
        "first diagnostic should be a warning"
    );

    // Verify process exit code is 0
    assert_eq!(output.status.code(), Some(0), "process should exit with 0");
}

/// An ignored `@must_use` result is a warning: the envelope stays `ok`.
#[test]
fn test_check_format_json_ignored_must_use_result_stays_ok() {
    let file = create_test_file("@must_use\nfn put(x int) bool: x > 0\n\nfn main()\n    put(3)\n");
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .args(["check", path, "--format", "json"])
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");
    assert_eq!(parsed["ok"], true, "{stdout}");
    let diags = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{stdout}");
    assert_eq!(diags[0]["code"], "MER_TYP_104", "{stdout}");
    assert_eq!(diags[0]["severity"], "warning", "{stdout}");
    assert_eq!(output.status.code(), Some(0), "{stdout}");
}

#[test]
fn test_check_format_json_error_exit_code_one() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["ok"], false, "ok should be false when check fails");
    assert_eq!(
        parsed["exitCode"], 1,
        "exitCode should be 1 when check fails"
    );

    // Verify process exit code is 1
    assert_eq!(output.status.code(), Some(1), "process should exit with 1");
}

#[test]
fn test_check_format_json_multiple_errors() {
    let multi_error = r#"fn main() int
    if 42
        100
    if true
        200
"#;
    let file = create_test_file(multi_error);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    let diags = parsed["diagnostics"].as_array().unwrap();
    assert!(diags.len() > 1, "should have multiple diagnostics");

    // Verify all errors have actual values (not just is_string() check)
    for (i, diag) in diags.iter().enumerate() {
        assert_eq!(
            diag["severity"], "error",
            "diagnostic {} should be an error",
            i
        );
        assert!(
            diag["message"].is_string(),
            "diagnostic {} should have a message",
            i
        );
    }
}

#[test]
fn test_run_format_json_compile_error() {
    let compile_error = r#"fn f() int
    return "hello"

fn main() int
    return f()
"#;
    let file = create_test_file(compile_error);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();

    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(parsed["ok"], false, "ok should be false for compile error");
    assert_eq!(parsed["command"], "run");
    assert_eq!(
        parsed["exitCode"], 1,
        "exitCode should be 1 for compile error"
    );

    let diags = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "should have exactly one diagnostic");

    let first_diag = &diags[0];
    assert_eq!(
        first_diag["severity"], "error",
        "diagnostic should be error severity"
    );
    assert_eq!(
        first_diag["code"], "MER_TYP_002",
        "diagnostic code should be MER_TYP_002"
    );
    assert!(first_diag["message"].is_string());
    assert_eq!(first_diag["line"], 2, "error should be on line 2");
    assert_eq!(first_diag["column"], 12, "error should be at column 12");

    assert!(stderr.is_empty(), "stderr should be empty in JSON mode");
    assert_eq!(output.status.code(), Some(1), "process should exit with 1");
}

#[test]
fn test_run_format_json_program_exit_status() {
    let runtime_fail = r#"fn main() int
    42
"#;
    let file = create_test_file(runtime_fail);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(
        parsed["ok"], true,
        "ok should be true when compile succeeded (program's own exit status is not a compiler failure)"
    );
    assert_eq!(parsed["command"], "run");
    assert_eq!(
        parsed["exitCode"], 42,
        "exitCode should match program exit code"
    );

    let diags = parsed["diagnostics"].as_array().unwrap();
    assert!(
        diags.is_empty(),
        "diagnostics should be empty when compile succeeds"
    );
    assert_eq!(
        output.status.code(),
        Some(42),
        "process should exit with 42"
    );
}

#[test]
fn test_run_format_json_division_by_zero_trap() {
    let div_by_zero = r#"fn main() int
    var x = 0
    10 / x
"#;
    let file = create_test_file(div_by_zero);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(
        parsed["ok"], false,
        "ok should be false when division by zero trap occurs"
    );
    assert_eq!(parsed["command"], "run");
    assert_eq!(
        parsed["exitCode"], 1,
        "exitCode should be 1 for runtime trap"
    );

    let diags = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(
        diags.len(),
        1,
        "should have exactly one diagnostic for division by zero"
    );

    let trap_diag = &diags[0];
    assert_eq!(trap_diag["severity"], "error");
    assert_eq!(
        trap_diag["code"], "MER_RT_001",
        "code should be MER_RT_001 for division by zero"
    );
    // The sentence comes from the registry entry the code names; the program's
    // own account of what it hit is `stderrTail`.
    assert_eq!(trap_diag["message"], "Division by Zero");

    assert_eq!(output.status.code(), Some(1), "process should exit with 1");
}

#[test]
fn test_run_format_json_remainder_by_zero_trap() {
    let rem_by_zero = r#"fn main() int
    var x = 0
    10 % x
"#;
    let file = create_test_file(rem_by_zero);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(
        parsed["ok"], false,
        "ok should be false when remainder by zero trap occurs"
    );
    assert_eq!(parsed["command"], "run");
    assert_eq!(
        parsed["exitCode"], 1,
        "exitCode should be 1 for runtime trap"
    );

    let diags = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(
        diags.len(),
        1,
        "should have exactly one diagnostic for remainder by zero"
    );

    let trap_diag = &diags[0];
    assert_eq!(trap_diag["severity"], "error");
    assert_eq!(
        trap_diag["code"], "MER_RT_002",
        "code should be MER_RT_002 for remainder by zero"
    );
    assert_eq!(trap_diag["message"], "Remainder by Zero");

    assert_eq!(output.status.code(), Some(1), "process should exit with 1");
}

// Round-trip end-to-end tests that verify the real binary emits valid JSON
// without any unknown fields (enforced by deny_unknown_fields on the DTOs)

#[test]
fn test_check_json_round_trip_success() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert!(envelope.ok);
    assert_eq!(
        envelope.command,
        miri::diagnostics::json::JsonCommand::Check
    );
}

#[test]
fn test_check_json_round_trip_error() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert!(!envelope.ok);
    assert_eq!(
        envelope.command,
        miri::diagnostics::json::JsonCommand::Check
    );
    assert!(!envelope.diagnostics.is_empty());
}

#[test]
fn test_build_json_round_trip_success() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();
    let out_dir = tempfile::tempdir().unwrap();

    let output = miri_cmd()
        .arg("build")
        .arg(path)
        .arg("--out")
        .arg(out_dir.path().join("main"))
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert!(envelope.ok);
    assert_eq!(
        envelope.command,
        miri::diagnostics::json::JsonCommand::Build
    );
    assert!(envelope.artifact.is_some());
}

#[test]
fn test_build_json_round_trip_error() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("build")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert!(!envelope.ok);
    assert_eq!(
        envelope.command,
        miri::diagnostics::json::JsonCommand::Build
    );
    assert!(!envelope.diagnostics.is_empty());
}

#[test]
fn test_run_json_round_trip_success() {
    let file = create_test_file(VALID_MAIN);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert_eq!(envelope.command, miri::diagnostics::json::JsonCommand::Run);
    assert!(envelope.exit_code.is_some());
}

#[test]
fn test_run_json_round_trip_error() {
    let file = create_test_file(TYPE_ERROR_CODE);
    let path = file.path().to_str().unwrap();

    let output = miri_cmd()
        .arg("run")
        .arg(path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert!(!envelope.ok);
    assert_eq!(envelope.command, miri::diagnostics::json::JsonCommand::Run);
    assert!(!envelope.diagnostics.is_empty());
}

/// The envelope's shape is what is under test, not the corpus a run walks, so
/// the run gets a directory of its own holding one passing test.
#[test]
fn test_test_json_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("math.mi"),
        "use system.testing\n\n@test\nfn test_adds()\n    assert(1 + 1 == 2)\n",
    )
    .unwrap();

    let output = miri_cmd()
        .arg("test")
        .arg("--format")
        .arg("json")
        .arg("--dir")
        .arg(dir.path())
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_str(&stdout)
        .expect("JSON output should deserialize to DiagnosticsEnvelope without unknown fields");

    assert_eq!(envelope.schema_version, 1);
    assert_eq!(envelope.command, miri::diagnostics::json::JsonCommand::Test);
    assert!(envelope.ok, "envelope: {stdout}");
    let tests = envelope.tests.expect("a test run carries its summary");
    assert_eq!((tests.total, tests.passed, tests.files_read), (1, 1, 1));
    assert_eq!(tests.results.len(), 1);
    assert_eq!(tests.results[0].outcome, "passed");
}

/// A directory named where a file belongs is reported under one registry code
/// by every command that reads an input file, so a tool learns the same thing
/// however it entered the compiler.
#[test]
fn test_check_directory_is_reported_under_one_code() {
    let directory = tempfile::tempdir().unwrap();

    let output = miri_cmd()
        .arg("check")
        .arg(directory.path())
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");

    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["command"], "check");
    assert_eq!(parsed["exitCode"], 1);
    assert_eq!(parsed["diagnostics"][0]["code"], "MER_BLD_008");
    assert_eq!(output.status.code(), Some(1));
}

/// A trap is what makes a run's `ok` false. The program's own exit status does
/// not, which is what lets a caller tell a compiler rejection from a program
/// that chose to fail.
#[test]
fn test_run_trap_is_not_ok_while_a_chosen_status_is() {
    let trapped = create_test_file(
        r#"fn main() int
    var x = 0
    10 / x
"#,
    );
    let chosen = create_test_file(
        r#"fn main() int
    7
"#,
    );

    let envelope = |path: &str| -> (serde_json::Value, Option<i32>) {
        let output = miri_cmd()
            .arg("run")
            .arg(path)
            .arg("--format")
            .arg("json")
            .output()
            .unwrap();
        let status = output.status.code();
        let parsed = serde_json::from_str(&String::from_utf8(output.stdout).unwrap())
            .expect("stdout should be valid JSON");
        (parsed, status)
    };

    let (trapped, trapped_status) = envelope(trapped.path().to_str().unwrap());
    assert_eq!(trapped["ok"], false, "a runtime trap makes ok false");
    assert_eq!(trapped["diagnostics"][0]["code"], "MER_RT_001");
    assert_eq!(trapped_status, Some(1));

    let (chosen, chosen_status) = envelope(chosen.path().to_str().unwrap());
    assert_eq!(
        chosen["ok"], true,
        "a program's own status is not a compiler failure"
    );
    assert_eq!(chosen["exitCode"], 7);
    assert_eq!(
        chosen_status,
        Some(7),
        "the process carries the program's status"
    );
}

/// Every command that reads an input file reports a directory the same way, so
/// a tool learns the same thing whichever one it drove. The shared seam is what
/// makes that true; this pins it for the commands that use it.
#[test]
fn test_every_reading_command_reports_a_directory_alike() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().to_str().expect("a printable path");

    for command in ["run", "build", "check", "fmt", "fix"] {
        let output = miri_cmd()
            .arg(command)
            .arg(path)
            .arg("--format")
            .arg("json")
            .output()
            .unwrap();

        let stdout = String::from_utf8(output.stdout).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|_| panic!("`{}` should answer with an envelope: {}", command, stdout));

        assert_eq!(parsed["ok"], false, "`{}` reports the refusal", command);
        assert_eq!(
            parsed["diagnostics"][0]["code"], "MER_BLD_008",
            "`{}` names the code",
            command
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "`{}` exits non-zero",
            command
        );
    }
}

const NOTHING_TO_RUN: &str = "fn helper() int\n    1\n";

const ONLY_TESTS: &str = r#"use system.testing

@test
fn test_adds()
    assert(1 + 1 == 2)
"#;

/// Run `command` over `content` asking for JSON, returning the envelope and
/// what was written to stderr.
fn envelope_of(command: &str, content: &str) -> (serde_json::Value, String) {
    let file = create_test_file(content);
    let out_dir = tempfile::tempdir().unwrap();
    let mut cmd = miri_cmd();
    cmd.arg(command).arg(file.path());
    if command == "build" {
        cmd.arg("--out").arg(out_dir.path().join("main"));
    }
    let output = cmd.arg("--format").arg("json").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout should be one JSON envelope ({e}):\n{stdout}"));
    (
        envelope,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The codes and severities an envelope carries, in order.
fn reported(envelope: &serde_json::Value) -> Vec<(String, String)> {
    envelope["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            let field = |name: &str| d[name].as_str().unwrap_or_default().to_string();
            (field("code"), field("severity"))
        })
        .collect()
}

/// A warning `run` and `build` raise reaches the envelope an agent reads, not
/// only the stderr text it does not, and does not make the command fail.
#[test]
fn test_run_and_build_json_carry_a_warning_in_the_envelope() {
    for command in ["run", "build"] {
        let (envelope, stderr) = envelope_of(command, NOTHING_TO_RUN);
        assert_eq!(
            envelope["ok"], true,
            "{command}: a warning must not flip ok"
        );
        assert_eq!(
            reported(&envelope),
            vec![("MER_BLD_021".to_string(), "warning".to_string())],
            "{command}: the envelope must carry the warning"
        );
        assert!(
            !stderr.contains("MER_BLD_021"),
            "{command}: in JSON mode the warning belongs in the envelope, not stderr:\n{stderr}"
        );
    }
}

/// The note on building a test file reaches the envelope too.
#[test]
fn test_run_and_build_json_carry_a_note_in_the_envelope() {
    for command in ["run", "build"] {
        let (envelope, stderr) = envelope_of(command, ONLY_TESTS);
        assert_eq!(envelope["ok"], true, "{command}: a note must not flip ok");
        assert_eq!(
            reported(&envelope),
            vec![("MER_BLD_026".to_string(), "note".to_string())],
            "{command}: the envelope must carry the note"
        );
        assert!(
            !stderr.contains("MER_BLD_026"),
            "{command}: in JSON mode the note belongs in the envelope, not stderr:\n{stderr}"
        );
    }
}

/// A type checker warning on a program that runs is carried beside the run.
#[test]
fn test_run_json_carries_a_checker_warning_beside_the_output() {
    let (envelope, _) = envelope_of(
        "run",
        "fn main()\n    let unused = 3\n    println(\"hi\")\n",
    );
    assert_eq!(envelope["ok"], true);
    assert!(
        envelope["stdoutTail"]
            .as_str()
            .unwrap_or_default()
            .contains("hi"),
        "the program must still run: {envelope}"
    );
    assert_eq!(
        reported(&envelope),
        vec![("MER_TYP_071".to_string(), "warning".to_string())]
    );
}

/// Without `--format json` the warning is still shown, as text on stderr.
#[test]
fn test_run_without_json_still_prints_the_warning() {
    let file = create_test_file(NOTHING_TO_RUN);
    let output = miri_cmd().arg("run").arg(file.path()).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("MER_BLD_021"), "{stderr}");
}

/// A warning compiling a test file reaches the `test` envelope too, against
/// the file's own line, and the run stays green.
#[test]
fn test_test_json_carries_a_compile_warning_in_the_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w_test.mi");
    std::fs::write(
        &path,
        "use system.testing\n\n@test\nfn test_adds()\n    let unused = 3\n    assert(1 + 1 == 2)\n",
    )
    .unwrap();
    let output = miri_cmd()
        .arg("test")
        .arg(&path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    let envelope: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope}");
    let diagnostics = envelope["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{envelope}");
    assert_eq!(diagnostics[0]["code"], "MER_TYP_071");
    assert_eq!(diagnostics[0]["line"], 5);
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("MER_TYP_071"),
        "in JSON mode the warning belongs in the envelope"
    );
}

/// A two-symbol operator is located as both symbols, matching the edit its
/// repair replaces: `&&` starts at its first `&` and is two characters long.
#[test]
fn test_a_symbol_operator_is_located_at_both_of_its_symbols() {
    let file = create_test_file("fn main()\n    let both = true && false\n");
    let output = miri_cmd()
        .arg("check")
        .arg(file.path())
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    let envelope: DiagnosticsEnvelope = serde_json::from_slice(&output.stdout).unwrap();
    let diagnostic = &envelope.diagnostics[0];
    assert_eq!(diagnostic.code.as_deref(), Some("MER_PAR_020"));
    assert_eq!(
        (diagnostic.line, diagnostic.column, diagnostic.length),
        (Some(2), Some(21), Some(2))
    );
}
