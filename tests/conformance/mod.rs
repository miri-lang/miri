// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

mod matrix;

use crate::hook_check_pending::fixture_hook_checked_output;
use crate::interpreter_comparison::compare_fixture;
use crate::utils::{miri_cmd, program_output};
use miri::diagnostics::codes::DiagnosticCode;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// Fixture parsing: extract directives from comment header.
#[derive(Debug, Clone)]
struct FixtureDirectives {
    expect_code: Option<String>,
    /// Subcommand used to exercise the fixture, when the fixture names one.
    ///
    /// Left `None` the fixture takes the default for the directory it sits in,
    /// which differs because the directories ask different questions: `fail/`
    /// and `warn/` ask what the frontend reports and default to `check`, while
    /// `pass/` asks whether the program compiles and runs clean and defaults to
    /// `run`. A fixture overrides that default when its own question is
    /// narrower: `// command: run` for a diagnostic raised only while the
    /// program executes, `// command: build` for one raised after the frontend
    /// but before execution, so the fixture stops short of needing whatever
    /// hardware the program would run on.
    command: Option<String>,
    expect_stdout_lines: Vec<String>,
    expect_help: Option<String>,
    expect_line: Option<u32>,
    expect_column: Option<u32>,
    summary: String,
}

/// Subcommands a fixture may name, ordered by how far each carries the program.
const SUPPORTED_COMMANDS: &[&str] = &["check", "build", "run"];

/// Every directive a fixture header may carry.
const SUPPORTED_DIRECTIVES: &[&str] = &[
    "expect",
    "expect-help",
    "expect-stdout",
    "expect-line",
    "expect-column",
    "command",
    "summary",
];

/// The directive a header line declares, if it declares one.
///
/// A header also carries prose explaining the fixture, so a line only counts as
/// a directive when it opens with a lower-case word followed by a colon and a
/// space — the shape every directive has and no sentence in the corpus does.
fn directive_name(comment: &str) -> Option<&str> {
    let (name, _) = comment.split_once(": ")?;
    let is_directive_shaped = name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c == '-');
    is_directive_shaped.then_some(name)
}

impl FixtureDirectives {
    /// The subcommand to exercise this fixture with, falling back to the
    /// default for the directory the fixture came from.
    fn command_or<'a>(&'a self, default: &'a str) -> &'a str {
        self.command.as_deref().unwrap_or(default)
    }
}

fn parse_fixture(path: &Path) -> Result<FixtureDirectives, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read fixture {}: {}", path.display(), e))?;

    let mut expect_code = None;
    let mut command = None;
    let mut expect_stdout_lines = Vec::new();
    let mut expect_help = None;
    let mut expect_line = None;
    let mut expect_column = None;
    let mut summary = None;

    for line in content.lines() {
        if line.trim().is_empty() {
            break;
        }
        if !line.starts_with("//") {
            break;
        }

        let comment = &line[2..].trim_start();

        if let Some(code) = comment.strip_prefix("expect: ") {
            expect_code = Some(code.to_string());
        } else if let Some(stdout) = comment.strip_prefix("expect-stdout: ") {
            expect_stdout_lines.push(stdout.to_string());
        } else if let Some(help) = comment.strip_prefix("expect-help: ") {
            expect_help = Some(help.to_string());
        } else if let Some(line_str) = comment.strip_prefix("expect-line: ") {
            expect_line = Some(line_str.parse().map_err(|_| {
                format!(
                    "Fixture {} expects an integer for '// expect-line: <N>'",
                    path.display()
                )
            })?);
        } else if let Some(col_str) = comment.strip_prefix("expect-column: ") {
            expect_column = Some(col_str.parse().map_err(|_| {
                format!(
                    "Fixture {} expects an integer for '// expect-column: <N>'",
                    path.display()
                )
            })?);
        } else if let Some(c) = comment.strip_prefix("command: ") {
            command = Some(c.trim().to_string());
        } else if let Some(s) = comment.strip_prefix("summary: ") {
            summary = Some(s.to_string());
        } else if let Some(name) = directive_name(comment) {
            // A directive the harness does not know is a typo, and a typo in an
            // assertion silently removes it. Rejecting the fixture is what keeps
            // `// expect-hlep:` from reading as a fixture that asserts nothing.
            return Err(format!(
                "Fixture {} declares unknown directive '// {}:'; expected one of {:?}",
                path.display(),
                name,
                SUPPORTED_DIRECTIVES
            ));
        }
    }

    let summary = summary.ok_or_else(|| {
        format!(
            "Fixture {} missing required directive '// summary: <one line>'",
            path.display()
        )
    })?;

    if let Some(named) = &command {
        if !SUPPORTED_COMMANDS.contains(&named.as_str()) {
            return Err(format!(
                "Fixture {} declares unsupported '// command: {}'; expected one of {:?}",
                path.display(),
                named,
                SUPPORTED_COMMANDS
            ));
        }

        // Only `run` produces a stdout stream, so pairing the directive with any
        // other command asks for output the envelope never carries. Rejecting it
        // here turns a silently unsatisfiable expectation into a fixture error.
        if named != "run" && !expect_stdout_lines.is_empty() {
            return Err(format!(
                "Fixture {} declares '// expect-stdout' with '// command: {}'; \
                 stdout is only captured by 'run'",
                path.display(),
                named
            ));
        }
    }

    Ok(FixtureDirectives {
        expect_code,
        command,
        expect_stdout_lines,
        expect_help,
        expect_line,
        expect_column,
        summary,
    })
}

/// Verify that fail/<CODE>.mi contains expected error code.
fn test_fail_fixture(path: &Path) -> Result<usize, String> {
    let directives = parse_fixture(path)?;

    let expect_code = directives.expect_code.clone().ok_or_else(|| {
        format!(
            "Fixture {} in fail/ must have '// expect: <CODE>'",
            path.display()
        )
    })?;

    let mut file =
        NamedTempFile::new().map_err(|e| format!("Failed to create temp file: {}", e))?;
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    write!(file, "{}", content).map_err(|e| format!("Failed to write temp file: {}", e))?;

    let test_path = file.path().to_str().unwrap().to_string();

    let command = directives.command_or("check");
    let parsed = refusal_envelope(&test_path, command, &expect_code)?;
    // A refusal `build` reaches before any code is generated is the frontend's,
    // and `check` judges a program by the same stages, so the two agree.
    if command == "build" {
        refusal_envelope(&test_path, "check", &expect_code).map_err(|error| {
            format!(
                "`check` disagrees with `build` on {}: {error}",
                path.display()
            )
        })?;
    }

    let diags = parsed["diagnostics"]
        .as_array()
        .ok_or_else(|| "diagnostics is not an array".to_string())?;

    let matching_diag = diags.iter().find(|d| {
        d["code"]
            .as_str()
            .map(|c| c == expect_code)
            .unwrap_or(false)
    });

    let matching_diag = matching_diag.ok_or_else(|| {
        let codes: Vec<_> = diags.iter().filter_map(|d| d["code"].as_str()).collect();
        format!("Expected error code {} but got: {:?}", expect_code, codes)
    })?;

    if let Some(expected_help) = &directives.expect_help {
        let actual_help = matching_diag["help"].as_str().ok_or_else(|| {
            format!(
                "Fixture {} expects help, but {} carries none",
                path.display(),
                expect_code
            )
        })?;
        if actual_help != expected_help {
            return Err(format!(
                "Expected help text:\n  {:?}\nbut got:\n  {:?}",
                expected_help, actual_help
            ));
        }
    }

    if let Some(expected_line) = directives.expect_line {
        let actual_line = matching_diag["line"].as_u64().ok_or_else(|| {
            format!(
                "Fixture {} expects line={}, but {} carries no line field",
                path.display(),
                expected_line,
                expect_code
            )
        })?;
        if actual_line as u32 != expected_line {
            return Err(format!(
                "Expected line {}, but {} reports line {}",
                expected_line, expect_code, actual_line
            ));
        }
    }

    if let Some(expected_column) = directives.expect_column {
        let actual_column = matching_diag["column"].as_u64().ok_or_else(|| {
            format!(
                "Fixture {} expects column={}, but {} carries no column field",
                path.display(),
                expected_column,
                expect_code
            )
        })?;
        if actual_column as u32 != expected_column {
            return Err(format!(
                "Expected column {}, but {} reports column {}",
                expected_column, expect_code, actual_column
            ));
        }
    }

    verify_repairs_are_published(path, diags)?;
    count_locatable_diagnostics(path, diags)
}

/// The JSON envelope `command` prints for the program at `test_path`, once it
/// is known to refuse the program with `expect_code` among its diagnostics.
/// Point a `build` at an output inside a directory the caller holds, so the
/// executable is removed with it; without one the compiler keeps a temporary
/// directory per build that nothing removes. Other commands write nothing.
fn name_owned_output(
    cmd: &mut assert_cmd::Command,
    command: &str,
) -> Result<Option<tempfile::TempDir>, String> {
    if command != "build" {
        return Ok(None);
    }
    let dir = tempfile::tempdir().map_err(|e| format!("Failed to create output dir: {}", e))?;
    cmd.arg("--out").arg(dir.path().join("main"));
    Ok(Some(dir))
}

fn refusal_envelope(
    test_path: &str,
    command: &str,
    expect_code: &str,
) -> Result<serde_json::Value, String> {
    let mut cmd = miri_cmd();
    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    cmd.env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        .env("RUST_BACKTRACE", "0")
        // A sibling test sets these process-wide to prove the linker is chosen
        // from them, and the setting outlives it. A fixture that builds would
        // inherit that bogus linker and fail for a reason that has nothing to
        // do with the fixture.
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg(command)
        .arg(test_path)
        .arg("--format")
        .arg("json");
    let _output_dir = name_owned_output(&mut cmd, command)?;

    let output = program_output(&mut cmd, command);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).map_err(|e| format!("Failed to parse JSON output: {}", e))?;

    if parsed["ok"] != false {
        return Err(format!(
            "Expected `{command}` to fail, but ok=true. Code: {}",
            expect_code
        ));
    }
    let reports_the_code = parsed["diagnostics"].as_array().is_some_and(|diags| {
        diags
            .iter()
            .any(|d| d["code"].as_str() == Some(expect_code))
    });
    if !reports_the_code {
        return Err(format!(
            "`{command}` did not report {expect_code}: {}",
            parsed["diagnostics"]
        ));
    }
    Ok(parsed)
}

/// Verify that warn/<CODE>.mi contains expected warning code and ok=true.
fn test_warn_fixture(path: &Path) -> Result<usize, String> {
    let directives = parse_fixture(path)?;

    let expect_code = directives.expect_code.clone().ok_or_else(|| {
        format!(
            "Fixture {} in warn/ must have '// expect: <CODE>'",
            path.display()
        )
    })?;

    let mut file =
        NamedTempFile::new().map_err(|e| format!("Failed to create temp file: {}", e))?;
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    write!(file, "{}", content).map_err(|e| format!("Failed to write temp file: {}", e))?;

    let test_path = file.path().to_str().unwrap().to_string();

    let mut cmd = miri_cmd();
    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    cmd.env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        .env("RUST_BACKTRACE", "0")
        // A sibling test sets these process-wide to prove the linker is chosen
        // from them, and the setting outlives it. A fixture that builds would
        // inherit that bogus linker and fail for a reason that has nothing to
        // do with the fixture.
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg(directives.command_or("check"))
        .arg(&test_path)
        .arg("--format")
        .arg("json");
    let _output_dir = name_owned_output(&mut cmd, directives.command_or("check"))?;

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to run miri: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).map_err(|e| format!("Failed to parse JSON output: {}", e))?;

    if parsed["ok"] != true {
        return Err(format!(
            "Expected ok=true for warning, but got false. Code: {}",
            expect_code
        ));
    }

    let diags = parsed["diagnostics"]
        .as_array()
        .ok_or_else(|| "diagnostics is not an array".to_string())?;

    let found = diags.iter().any(|d| {
        d["code"].as_str() == Some(&expect_code) && d["severity"].as_str() == Some("warning")
    });

    if !found {
        let codes: Vec<_> = diags
            .iter()
            .filter_map(|d| {
                let code = d["code"].as_str()?;
                let severity = d["severity"].as_str()?;
                Some((code, severity))
            })
            .collect();
        return Err(format!(
            "Expected warning code {} but got: {:?}",
            expect_code, codes
        ));
    }

    verify_repairs_are_published(path, diags)?;
    count_locatable_diagnostics(path, diags)
}

/// Verify that pass/<CODE>.mi or pass/e2e_<name>.mi compiles + runs cleanly.
fn test_pass_fixture(path: &Path) -> Result<(), String> {
    let directives = parse_fixture(path)?;

    let mut file =
        NamedTempFile::new().map_err(|e| format!("Failed to create temp file: {}", e))?;
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    write!(file, "{}", content).map_err(|e| format!("Failed to write temp file: {}", e))?;

    let test_path = file.path().to_str().unwrap().to_string();

    let mut cmd = miri_cmd();
    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    cmd.env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        .env("RUST_BACKTRACE", "0")
        // A sibling test sets these process-wide to prove the linker is chosen
        // from them, and the setting outlives it. A fixture that builds would
        // inherit that bogus linker and fail for a reason that has nothing to
        // do with the fixture.
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg(directives.command_or("run"))
        .arg(&test_path)
        .arg("--format")
        .arg("json");
    let _output_dir = name_owned_output(&mut cmd, directives.command_or("run"))?;

    let output = if directives.command_or("run") == "run" {
        fixture_hook_checked_output(&mut cmd, path)
    } else {
        program_output(&mut cmd, directives.command_or("run"))
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).map_err(|e| format!("Failed to parse JSON output: {}", e))?;

    if parsed["ok"] != true {
        return Err(format!(
            "Expected ok=true for pass fixture, but got false: {}",
            parsed
                .get("diagnostics")
                .map(|d| d.to_string())
                .unwrap_or_default()
        ));
    }

    if parsed["exitCode"] != 0 {
        return Err(format!(
            "Expected exitCode=0 but got {}",
            parsed["exitCode"]
        ));
    }

    // If expect-stdout directives are present, verify them.
    if !directives.expect_stdout_lines.is_empty() {
        let expected = directives.expect_stdout_lines.join("\n");
        // `println` terminates its output with a newline, so compare against the
        // captured stdout with a single trailing newline removed. Comparing raw
        // would make every directive unsatisfiable for a program that prints.
        let raw = parsed["stdoutTail"].as_str().unwrap_or("");
        let actual = raw.strip_suffix('\n').unwrap_or(raw).to_string();

        if actual != expected {
            return Err(format!(
                "Expected stdout:\n{}\nbut got:\n{}",
                expected, actual
            ));
        }
    }

    if directives.command_or("run") == "run" {
        compare_fixture(&cmd, path, parsed["stdoutTail"].as_str().unwrap_or(""))?;
    }

    Ok(())
}

/// Codes whose report genuinely belongs on the file's first token, and so are
/// exempt from the locatability check below. Each entry must name why.
const FIRST_TOKEN_DIAGNOSTICS: &[(&str, &str)] = &[];

/// Rejects any diagnostic that arrives without a location, returning how many
/// were inspected.
///
/// A span every AST node starts with is the empty one, and a check that never
/// carries its subject's span down to the report emits it unchanged. The
/// renderer then underlines the file's first token — usually a `use` line with
/// nothing to do with the error — and a machine consumer has nowhere to go.
/// Enforcing this over the whole corpus, rather than per fixture, is what keeps
/// a newly added check from reintroducing the pattern.
fn count_locatable_diagnostics(
    path: &Path,
    diagnostics: &[serde_json::Value],
) -> Result<usize, String> {
    for diagnostic in diagnostics {
        let code = diagnostic["code"].as_str().unwrap_or("<uncoded>");
        if FIRST_TOKEN_DIAGNOSTICS
            .iter()
            .any(|(exempt, _)| *exempt == code)
        {
            continue;
        }
        let line = diagnostic["line"].as_u64();
        let column = diagnostic["column"].as_u64();
        let length = diagnostic["length"].as_u64().unwrap_or(0);
        if line == Some(1) && column == Some(1) && length == 0 {
            return Err(format!(
                "{} reports {} at line 1, column 1, length 0: the check dropped its subject's \
                 span, so the report lands on the file's first token",
                path.display(),
                code
            ));
        }
    }
    Ok(diagnostics.len())
}

/// Rejects a diagnostic carrying a repair the registry does not publish against
/// its code.
///
/// `explain --list` reports, per code, which repairs are reachable from it, and
/// a tool decides from that whether a condition is fixable at all. A check that
/// starts attaching a repair to a code the table does not name would make that
/// listing quietly wrong; this fails the corpus instead, wherever in it the new
/// pairing shows up.
fn verify_repairs_are_published(
    path: &Path,
    diagnostics: &[serde_json::Value],
) -> Result<(), String> {
    for diagnostic in diagnostics {
        let (Some(code), Some(repair)) = (
            diagnostic["code"].as_str(),
            diagnostic["repair"]["id"].as_str(),
        ) else {
            continue;
        };
        let Ok(parsed) = code.parse::<miri::diagnostics::DiagnosticCode>() else {
            continue;
        };
        let published = miri::diagnostics::repair::repairs_for(parsed);
        if !published.iter().any(|known| known.as_str() == repair) {
            return Err(format!(
                "{} reports {} carrying the repair {}, which the registry does not publish \
                 against that code",
                path.display(),
                code,
                repair
            ));
        }
    }
    Ok(())
}

/// Explicit exclusion table for codes that cannot be triggered via .mi source.
/// Each entry must have a PRECISE, TRUE reason.
const CONFORMANCE_EXCLUSIONS: &[(&str, &str)] = &[
    ("MER_PAR_006", "Defensive parse guard: the lexer only emits a Float token for text that parses as f64 (1e999 yields inf), so the error branch is unreachable from source"),
    ("MER_PAR_007", "Defensive parse guard: the slice fails only for a string token shorter than its two delimiters, which the lexer cannot produce"),
    ("MER_PAR_008", "Defensive parse guard: the fallback arm needs a True/False token whose text is neither of the two boolean spellings, which the lexer cannot produce"),
    ("MER_LEX_010", "Defensive lex guard: locate_body returns None only for an f-string token without a body, which the lexer cannot produce"),
    ("MER_NAM_003", "The use-path grammar rejects '/', '\\' and '..' before this check runs; `use foo()` reports MER_NAM_002 and `use 5` reports MER_PAR_001"),
    ("MER_TYP_019", "Emitted while lowering a GPU kernel launch; no host-side construct reaches it"),
    ("MER_TYP_021", "Emitted while lowering a GPU kernel launch; no host-side construct reaches it"),
    ("MER_TYP_022", "Emitted while lowering a GPU kernel launch; no host-side construct reaches it"),
    ("MER_MIR_001", "ICE guard: the documented trigger is rejected by the parser first (MER_PAR_001)"),
    ("MER_MIR_002", "ICE guard: the documented trigger is rejected by the parser first (MER_PAR_001)"),
    ("MER_MIR_005", "ICE guard: the documented trigger is rejected earlier as MER_TAR_005"),
    ("MER_MIR_007", "ICE guard: the documented trigger is rejected by the parser first (MER_PAR_004)"),
    ("MER_MIR_008", "ICE guard: the documented trigger is rejected by the parser first (MER_PAR_001)"),
    ("MER_MIR_010", "ICE guard: the type checker rejects the documented trigger first (MER_TYP_030)"),
    ("MER_MIR_012", "ICE guard: the type checker rejects the documented trigger first (MER_TYP_030)"),
    ("MER_TYP_035", "Requires a second module to hold the non-visible symbol; the harness runs single-file fixtures only"),
    ("MER_OWN_013", "Requires a second module whose top level binds the resource; a single file's top-level code runs as `main`, and beside a declared `main` it is MER_TYP_069; the harness runs single-file fixtures only"),
    ("MER_BLD_021", "Command-invocation diagnostic (miri run/build on a program with no entry point); the corpus runs `miri check`, which accepts a module and does not raise it"),
    ("MER_BLD_022", "Command-invocation diagnostic (miri view --type asked about a name not in scope); reports what the view command was asked for rather than a property of the source"),
    ("MER_BLD_023", "Command-invocation diagnostic (miri view --around narrowed nothing); reports how much of a declaration a read returned rather than a property of the source"),
    ("MER_BLD_024", "Command-invocation diagnostic (miri agent read a message that was not a Content-Length frame); reports what arrived on stdin rather than a property of the source"),
    ("MER_BLD_025", "Command-invocation diagnostic (miri test discovered no @test at all); reports what the walk read rather than a property of the source"),
    ("MER_BLD_026", "Command-invocation diagnostic (miri run/build on a file whose only callable code is tests); the corpus runs `miri check`, which accepts a module and does not raise it"),
    ("MER_BLD_027", "Command-invocation diagnostic (miri profile on a host with no sampling profiler); reports the machine the command runs on rather than a property of the source"),
    ("MER_BLD_028", "Command-invocation diagnostic (miri profile on a run that left no samples); the corpus runs `miri check`, which runs nothing and does not raise it"),
    ("MER_BLD_029", "Command-invocation diagnostic (miri profile on a run that died); the corpus runs `miri check`, which runs nothing and does not raise it"),
    ("MER_BLD_001", "Command-invocation diagnostic (miri check/build/explain/fix); not reachable from .mi source"),
    ("MER_BLD_002", "Command-invocation diagnostic (miri check/build/explain/fix); not reachable from .mi source"),
    ("MER_BLD_003", "Command-invocation diagnostic (miri check/build/explain/fix); not reachable from .mi source"),
    ("MER_BLD_004", "Command-invocation diagnostic (miri view); not reachable from .mi source"),
    ("MER_BLD_005", "Command-invocation diagnostic (miri view); not reachable from .mi source"),
    ("MER_BLD_006", "Command-invocation diagnostic (miri view/patch); not reachable from .mi source"),
    ("MER_BLD_007", "Command-invocation diagnostic (miri view/patch); not reachable from .mi source"),
    ("MER_BLD_008", "Command-invocation diagnostic (every command that reads an input file); reports the path it was given rather than anything a .mi source can state"),
    ("MER_RT_018", "Raised only under MIRI_HEAP_GUARD=1, the mode that tracks released blocks; the corpus runs without it, and tests/diagnostics/runtime_traps.rs runs the guarded trigger"),
    ("MER_TAR_010", "Raised only by `build --target web-gpu`; fixtures build for the native target, and tests/cli/web_gpu_buffers.rs covers every refusal"),
    ("MER_BLD_009", "Command-invocation diagnostic (miri patch --expect-sha); not reachable from .mi source"),
    ("MER_BLD_010", "Command-invocation diagnostic (miri patch token alignment); not reachable from .mi source"),
    ("MER_BLD_011", "Command-invocation diagnostic (miri patch validation failure); not reachable from .mi source"),
    ("MER_BLD_012", "Command-invocation diagnostic (miri patch edit flags); not reachable from .mi source"),
    ("MER_BLD_013", "Command-invocation diagnostic (miri skill names an absent skill); not reachable from .mi source"),
    ("MER_BLD_014", "Command-invocation diagnostic (miri skill install refuses an edited file); not reachable from .mi source"),
    ("MER_BLD_015", "Command-invocation diagnostic (miri skill install cannot write its target); not reachable from .mi source"),
    ("MER_BLD_016", "Command-invocation diagnostic (a skill embedded in this build has no readable header); not reachable from .mi source"),
    ("MER_BLD_017", "Command-invocation diagnostic (miri patch --insert-fn was given a name the file already declares); not reachable from .mi source"),
    ("MER_BLD_018", "Command-invocation diagnostic (miri fmt rendered text that renders differently again); reports a formatter defect rather than anything a .mi source can state"),
    ("MER_BLD_019", "Command-invocation diagnostic (miri fmt would have dropped a comment); refuses a rewrite rather than reporting a property of the source"),
    ("MER_BLD_020", "Command-invocation diagnostic (miri fix --apply wrote nothing because no error carried a repair); reports what the command did rather than a property of the source"),
    ("MER_CG_001", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_002", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_003", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_004", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_005", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_006", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_CG_008", "Cranelift-internal ISA/module/function/object emission; not reachable from .mi source"),
    ("MER_IMP_001", "Shadowed by MER_NAM_002 (duplicate name error fires first)"),
    ("MER_IMP_003", "Shadowed by MER_NAM_002 (duplicate name error fires first)"),
    ("MER_LEX_004", "No Before snippet in doc"),
    ("MER_LEX_009", "Shadowed by MER_LEX_001 (invalid token fires first)"),
    ("MER_LEX_013", "No Before snippet in doc"),
    ("MER_MIR_003", "Shadowed by MER_TYP_034 (type error fires first)"),
    ("MER_MIR_004", "No Before snippet in doc"),
    ("MER_MIR_006", "Shadowed by MER_TYP_050 (type error fires first)"),
    ("MER_MIR_009", "Before snippet compiles clean (ok=true); not a user-facing error"),
    ("MER_MIR_011", "Shadowed by MER_TYP_043 (type error fires first)"),
    ("MER_MIR_013", "No Before snippet in doc"),
    ("MER_MIR_014", "No Before snippet in doc"),
    ("MER_MIR_015", "No Before snippet in doc"),
    ("MER_OWN_002", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_PAR_009", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_PAR_022", "No Before snippet in doc"),
    ("MER_PAR_023", "No Before snippet in doc"),
    ("MER_RT_007", "A bus error needs a misaligned or unmapped access the compiler never emits"),
    ("MER_RT_008", "An illegal instruction needs a corrupt code page, which no .mi source produces"),
    ("MER_RT_009", "The runtime exits rather than calling abort(), so no source reaches SIGABRT"),
    ("MER_RT_013", "Raised only when a GPU device refuses a launch; fixtures run without an adapter, and tests/integration/gpu/launch_failure.rs covers it on hardware"),
    ("MER_RT_022", "Raised only by a warp shuffle running on a GPU, in a subgroup the device fills; fixtures run without an adapter, and tests/integration/gpu/warp.rs covers it on hardware"),
    ("MER_RT_014", "Raised only where the type checker failed to refuse a call at an instance it did not check; no source reaches it while the checker is complete"),
    ("MER_RT_010", "The catch-all for a signal the host sends; no program kills itself with one"),
    ("MER_TAR_001", "Shadowed by MER_TYP_034 (type error fires first)"),
    ("MER_TAR_003", "GPU-specific error; not reachable without GPU hardware"),
    ("MER_TAR_004", "Shadowed by MER_TYP_034 (type error fires first)"),
    ("MER_TYP_001", "No Before snippet in doc"),
    ("MER_TYP_003", "No Before snippet in doc"),
    ("MER_TYP_004", "No Before snippet in doc"),
    ("MER_TYP_005", "No Before snippet in doc"),
    ("MER_TYP_006", "No Before snippet in doc"),
    ("MER_TYP_007", "No Before snippet in doc"),
    ("MER_TYP_008", "No Before snippet in doc"),
    ("MER_TYP_009", "No Before snippet in doc"),
    ("MER_TYP_010", "No Before snippet in doc"),
    ("MER_TYP_020", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_028", "No Before snippet in doc"),
    ("MER_TYP_029", "Shadowed by MER_TYP_033 (type error fires first)"),
    ("MER_TYP_036", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_037", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_045", "No Before snippet in doc"),
    ("MER_TYP_046", "No Before snippet in doc"),
    ("MER_TYP_047", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_052", "Shadowed by MER_TYP_034 (type error fires first)"),
    ("MER_TYP_055", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_056", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_057", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_058", "Shadowed by MER_PAR_013 (parser error fires first)"),
    ("MER_TYP_059", "Shadowed by MER_PAR_014 (parser error fires first)"),
    ("MER_TYP_061", "No Before snippet in doc"),
    ("MER_TYP_062", "Shadowed by MER_PAR_001 (parser error fires first)"),
    ("MER_TYP_066", "Shadowed by MER_PAR_001 (parser error fires first)"),
];

/// Completeness gate: every live (non-reserved) code must have a fixture or an explicit exclusion.
#[test]
fn test_conformance_completeness() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("conformance")
        .join("agent");

    let fail_dir = corpus_root.join("fail");
    let warn_dir = corpus_root.join("warn");
    let pass_dir = corpus_root.join("pass");

    // Build exclusion map from explicit table
    let mut exclusion_map = HashMap::new();
    for &(code_str, reason) in CONFORMANCE_EXCLUSIONS {
        exclusion_map.insert(code_str, reason);
    }

    let mut missing_fixtures = Vec::new();
    let mut redundant_exclusions = Vec::new();
    let mut found_codes = std::collections::HashSet::new();

    // Scan fail/ directory
    if fail_dir.exists() {
        match fs::read_dir(&fail_dir) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(e) => {
                            if let Some(name) = e.file_name().to_str() {
                                if name.ends_with(".mi") {
                                    if let Some(code) = name.strip_suffix(".mi") {
                                        found_codes.insert(code.to_string());
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            panic!("Failed to read entry in fail/: {}", err);
                        }
                    }
                }
            }
            Err(err) => {
                panic!("Failed to read fail/ directory: {}", err);
            }
        }
    } else {
        panic!("conformance/agent/fail/ directory does not exist");
    }

    // Scan warn/ directory
    if warn_dir.exists() {
        match fs::read_dir(&warn_dir) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(e) => {
                            if let Some(name) = e.file_name().to_str() {
                                if name.ends_with(".mi") {
                                    if let Some(code) = name.strip_suffix(".mi") {
                                        found_codes.insert(code.to_string());
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            panic!("Failed to read entry in warn/: {}", err);
                        }
                    }
                }
            }
            Err(err) => {
                panic!("Failed to read warn/ directory: {}", err);
            }
        }
    } else {
        panic!("conformance/agent/warn/ directory does not exist");
    }

    // Ensure pass/ directory exists (used by test_conformance_agent)
    if !pass_dir.exists() {
        panic!("conformance/agent/pass/ directory does not exist");
    }

    // Check all live codes: each must have exactly one of fixture or exclusion, not both, not neither
    for code in DiagnosticCode::all() {
        if code.is_reserved() {
            continue;
        }

        let code_str = code.as_str();
        let has_fixture = found_codes.contains(code_str);
        let is_excluded = exclusion_map.contains_key(code_str);

        if !has_fixture && !is_excluded {
            missing_fixtures.push(code_str.to_string());
        } else if has_fixture && is_excluded {
            redundant_exclusions.push(code_str.to_string());
        }
    }

    if !missing_fixtures.is_empty() {
        panic!(
            "Incomplete conformance corpus. Missing fixtures for codes without exclusions:\n  {}",
            missing_fixtures.join("\n  ")
        );
    }

    if !redundant_exclusions.is_empty() {
        panic!(
            "Redundant exclusion entries (code has both fixture and exclusion):\n  {}",
            redundant_exclusions.join("\n  ")
        );
    }
}

/// Documentation gate: verify that docs/conformance-agent.md lists all fixtures with summaries.
fn verify_doc_against_fixtures(corpus_root: &Path) -> Result<(), String> {
    let doc_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("conformance-agent.md");

    // Collect all fixture codes from fail/ and warn/ directories
    let mut fixture_codes = std::collections::BTreeSet::new();

    let fail_dir = corpus_root.join("fail");
    let warn_dir = corpus_root.join("warn");
    let pass_dir = corpus_root.join("pass");

    if fail_dir.exists() {
        if let Ok(entries) = fs::read_dir(&fail_dir) {
            for entry in entries {
                if let Ok(e) = entry {
                    if let Some(name) = e.file_name().to_str() {
                        if name.ends_with(".mi") {
                            if let Some(code) = name.strip_suffix(".mi") {
                                fixture_codes.insert(code.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    if warn_dir.exists() {
        if let Ok(entries) = fs::read_dir(&warn_dir) {
            for entry in entries {
                if let Ok(e) = entry {
                    if let Some(name) = e.file_name().to_str() {
                        if name.ends_with(".mi") {
                            if let Some(code) = name.strip_suffix(".mi") {
                                fixture_codes.insert(code.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    // Read the doc file
    let doc_content = fs::read_to_string(&doc_path)
        .map_err(|e| format!("Failed to read docs/conformance-agent.md: {}", e))?;

    // Verify each fixture code appears with its summary line in the doc
    let mut missing_from_doc = Vec::new();

    for code in &fixture_codes {
        // We expect a line like: `| <CODE> | <summary> |`
        let expected_pattern = format!("| {} |", code);
        if !doc_content.contains(&expected_pattern) {
            missing_from_doc.push(code.clone());
        }
    }

    if !missing_from_doc.is_empty() {
        return Err(format!(
            "docs/conformance-agent.md missing entries for fixtures:\n  {}",
            missing_from_doc.join("\n  ")
        ));
    }

    // The published listing must not advertise a fixture the corpus does not
    // hold, so the two are checked in both directions: a row naming a deleted or
    // renamed fixture is drift just as much as a fixture missing from the doc.
    let mut documented: Vec<String> = Vec::new();
    for dir in [&fail_dir, &warn_dir, &pass_dir] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if let Some(stem) = name.strip_suffix(".mi") {
                        documented.push(stem.to_string());
                    }
                }
            }
        }
    }

    let mut undelivered = Vec::new();
    for line in doc_content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("| ") {
            continue;
        }
        let Some(name) = trimmed.split('|').nth(1).map(str::trim) else {
            continue;
        };
        if name.is_empty() || name == "Code" || name == "Fixture" || name.starts_with("---") {
            continue;
        }
        if !documented.iter().any(|f| f == name) {
            undelivered.push(name.to_string());
        }
    }

    if !undelivered.is_empty() {
        return Err(format!(
            "docs/conformance-agent.md lists fixtures that do not exist:\n  {}",
            undelivered.join("\n  ")
        ));
    }

    Ok(())
}

/// The `.mi` fixtures directly inside `dir`, none when it does not exist.
fn fixtures_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut fixtures = Vec::new();
    for entry in entries {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.extension().is_some_and(|s| s == "mi") {
            fixtures.push(path);
        }
    }
    Ok(fixtures)
}

/// A fixture's verdict: how many of its diagnostics were checked for a
/// location, or why it failed.
type FixtureCheck = fn(&Path) -> Result<usize, String>;

/// Judges every fixture, spread over a few threads. Each fixture is a compiler
/// process of its own, so they are independent, and the verdicts come back in
/// the order the fixtures were listed.
fn judge_fixtures(fixtures: &[(PathBuf, FixtureCheck)]) -> Vec<Result<usize, String>> {
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(4));
    let chunk = fixtures.len().div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = fixtures
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|(path, check)| check(path))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a fixture worker panicked"))
            .collect()
    })
}

/// Run all conformance fixtures in a given root directory.
fn run_conformance_tests(corpus_root: &Path) -> Result<(), String> {
    let pass_check: FixtureCheck = |path| test_pass_fixture(path).map(|()| 0);
    let mut fixtures: Vec<(PathBuf, FixtureCheck)> = Vec::new();
    for (dir, check) in [
        ("fail", test_fail_fixture as FixtureCheck),
        ("warn", test_warn_fixture),
        ("pass", pass_check),
    ] {
        let found = fixtures_in(&corpus_root.join(dir))?;
        fixtures.extend(found.into_iter().map(|path| (path, check)));
    }

    let mut pass_count = 0;
    let mut fail_count = 0;
    let mut located_count = 0;
    for ((path, _), verdict) in fixtures.iter().zip(judge_fixtures(&fixtures)) {
        match verdict {
            Ok(inspected) => {
                pass_count += 1;
                located_count += inspected;
            }
            Err(err) => {
                eprintln!("FAIL: {}: {}", path.display(), err);
                fail_count += 1;
            }
        }
    }

    if fail_count > 0 {
        return Err(format!("{} fixture(s) failed", fail_count));
    }

    // A locatability gate that inspected nothing would report green over a
    // corpus it never read, so the count it covered is part of the verdict.
    if located_count == 0 {
        return Err(
            "no diagnostic was checked for a location: the corpus produced none".to_string(),
        );
    }

    println!(
        "Conformance: {} fixtures passed, {} diagnostics carry a location",
        pass_count, located_count
    );
    Ok(())
}

#[test]
fn test_conformance_agent() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("conformance")
        .join("agent");

    if !corpus_root.exists() {
        panic!("Corpus root {} does not exist", corpus_root.display());
    }

    // Verify documentation is in sync
    if let Err(err) = verify_doc_against_fixtures(&corpus_root) {
        panic!("Documentation gate failed: {}", err);
    }

    // Run all fixtures
    match run_conformance_tests(&corpus_root) {
        Ok(()) => {}
        Err(err) => panic!("Conformance tests failed: {}", err),
    }
}

mod locatability_tests {
    use super::*;

    fn diagnostic(code: &str, line: u64, column: u64, length: u64) -> serde_json::Value {
        serde_json::json!({
            "code": code,
            "line": line,
            "column": column,
            "length": length,
        })
    }

    #[test]
    fn test_a_diagnostic_without_a_span_is_rejected() {
        let diagnostics = vec![diagnostic("MER_TYP_054", 1, 1, 0)];
        let verdict = count_locatable_diagnostics(Path::new("fixture.mi"), &diagnostics);
        let message = verdict.expect_err("a report at 1:1:0 carries no location");
        assert!(
            message.contains("MER_TYP_054"),
            "the rejection should name the code that lost its span: {message}"
        );
    }

    #[test]
    fn test_a_located_diagnostic_is_accepted_and_counted() {
        let diagnostics = vec![
            diagnostic("MER_TYP_038", 7, 11, 1),
            diagnostic("MER_TYP_054", 3, 1, 22),
        ];
        let inspected = count_locatable_diagnostics(Path::new("fixture.mi"), &diagnostics)
            .expect("both reports carry a location");
        assert_eq!(inspected, 2);
    }

    /// A report on the file's genuine first token is locatable, not lost, so it
    /// is only the zero-length one that fails.
    #[test]
    fn test_the_first_token_is_a_location_when_the_span_has_width() {
        let diagnostics = vec![diagnostic("MER_PAR_001", 1, 1, 3)];
        let inspected = count_locatable_diagnostics(Path::new("fixture.mi"), &diagnostics)
            .expect("a span with width points at the first token on purpose");
        assert_eq!(inspected, 1);
    }
}

mod directive_tests {
    use super::*;

    /// Writes `header` into a fixture file and returns what `parse_fixture` made of it.
    fn parse_header(header: &str) -> Result<FixtureDirectives, String> {
        let mut file = NamedTempFile::new().expect("could not create the fixture");
        write!(file, "{}", header).expect("could not write the fixture");
        parse_fixture(file.path())
    }

    #[test]
    fn test_a_mistyped_directive_is_rejected_rather_than_ignored() {
        let error = parse_header("// summary: a fixture\n// expect-hlep: some text\nfn main()\n")
            .expect_err("a misspelled directive must fail the fixture");

        assert!(
            error.contains("expect-hlep"),
            "the error should name the directive it did not recognise, got: {}",
            error
        );
    }

    #[test]
    fn test_prose_in_a_header_is_not_read_as_a_directive() {
        let directives = parse_header(
            "// summary: a fixture\n// The program needs a device this machine may not have.\nfn main()\n",
        )
        .expect("prose beside the directives must be allowed");

        assert_eq!(directives.summary, "a fixture");
    }

    #[test]
    fn test_the_help_a_fixture_expects_is_read_from_its_header() {
        let directives =
            parse_header("// summary: a fixture\n// expect-help: Miri writes it so.\nfn main()\n")
                .expect("the header is well formed");

        assert_eq!(
            directives.expect_help.as_deref(),
            Some("Miri writes it so.")
        );
    }
}
