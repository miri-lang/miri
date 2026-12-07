// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! JSON schema types for structured diagnostic output.
//!
//! This module defines the serializable DTO types for emitting diagnostics as JSON.
//! It lives in the inner diagnostics layer and references only Severity and DiagnosticCode,
//! never types from `src/error/`.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

/// Top-level JSON envelope wrapping a compilation or test command's diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiagnosticsEnvelope {
    /// Schema version (always 1 in this version).
    pub schema_version: u32,
    /// True when compilation/check succeeded; false otherwise.
    pub ok: bool,
    /// The command that generated this envelope.
    pub command: JsonCommand,
    /// Diagnostics (errors, warnings, notes).
    pub diagnostics: Vec<JsonDiagnostic>,
    /// Path to the build artifact (build/run commands only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// Process exit code (build/run/test commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Signal number if process was killed by a signal (run/test commands, Unix only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Last N bytes of stdout (build/run/test commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail: Option<String>,
    /// Last N bytes of stderr (build/run/test commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
    /// True if stdout was truncated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_truncated: Option<bool>,
    /// True if stderr was truncated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_truncated: Option<bool>,
    /// Elapsed time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Test summary (test command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<JsonTestSummary>,
    /// Explanation of a diagnostic code (explain command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<JsonExplanation>,
    /// Canonical source read back by the view command (view command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<JsonView>,
    /// Patch results: applied edits and revalidation count (patch command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<JsonPatch>,
    /// Skills from the embedded catalogue (skill command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<JsonSkill>>,
    /// Diagnostic code registry (explain list command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codes: Option<Vec<JsonCode>>,
    /// What the run's GPU work cost (run command, programs that used the GPU).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<JsonGpuTelemetry>,
    /// Where a profiled run spent its time (profile command only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<JsonProfile>,
}

impl DiagnosticsEnvelope {
    /// Create a new envelope with the current schema version and minimal required fields.
    /// All optional fields default to None.
    pub fn new(command: JsonCommand, ok: bool, diagnostics: Vec<JsonDiagnostic>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ok,
            command,
            diagnostics,
            artifact: None,
            exit_code: None,
            signal: None,
            stdout_tail: None,
            stderr_tail: None,
            stdout_truncated: None,
            stderr_truncated: None,
            duration_ms: None,
            tests: None,
            explanation: None,
            view: None,
            patch: None,
            skills: None,
            codes: None,
            gpu: None,
            profile: None,
        }
    }

    /// Set the exit code.
    pub fn with_exit_code(mut self, code: i32) -> Self {
        self.exit_code = Some(code);
        self
    }

    /// Set the signal number.
    pub fn with_signal(mut self, sig: i32) -> Self {
        self.signal = Some(sig);
        self
    }

    /// Set the artifact path.
    pub fn with_artifact(mut self, path: String) -> Self {
        self.artifact = Some(path);
        self
    }

    /// Set the elapsed time in milliseconds.
    pub fn with_duration_ms(mut self, ms: u64) -> Self {
        self.duration_ms = Some(ms);
        self
    }

    /// Set the stdout tail and truncation flag.
    pub fn with_stdout(mut self, tail: String, truncated: bool) -> Self {
        self.stdout_tail = Some(tail);
        self.stdout_truncated = Some(truncated);
        self
    }

    /// Set the stderr tail and truncation flag.
    pub fn with_stderr(mut self, tail: String, truncated: bool) -> Self {
        self.stderr_tail = Some(tail);
        self.stderr_truncated = Some(truncated);
        self
    }

    /// Set the test summary.
    pub fn with_tests(mut self, summary: JsonTestSummary) -> Self {
        self.tests = Some(summary);
        self
    }

    /// Set the diagnostic code explanation.
    pub fn with_explanation(mut self, explanation: JsonExplanation) -> Self {
        self.explanation = Some(explanation);
        self
    }

    /// Set the canonical source a view read back.
    pub fn with_view(mut self, view: JsonView) -> Self {
        self.view = Some(view);
        self
    }

    /// Set the patch results.
    pub fn with_patch(mut self, patch: JsonPatch) -> Self {
        self.patch = Some(patch);
        self
    }

    /// Set the skills list.
    pub fn with_skills(mut self, skills: Vec<JsonSkill>) -> Self {
        self.skills = Some(skills);
        self
    }

    /// Set the diagnostic code registry.
    pub fn with_codes(mut self, codes: Vec<JsonCode>) -> Self {
        self.codes = Some(codes);
        self
    }

    /// Set what the run's GPU work cost.
    pub fn with_gpu(mut self, gpu: JsonGpuTelemetry) -> Self {
        self.gpu = Some(gpu);
        self
    }

    /// Set where a profiled run spent its time.
    pub fn with_profile(mut self, profile: JsonProfile) -> Self {
        self.profile = Some(profile);
        self
    }
}

/// Where a profiled run spent its time, as samples of CPU time.
///
/// A sample is charged to the line its interrupted instruction was compiled
/// from as self time, and to every distinct line of its stack as inclusive
/// time, so a line calling a hot function holds that function's time
/// inclusively. A sample interrupted outside any source line — in the
/// runtime, the C library, or code the compiler synthesized — is charged to
/// the function it was in, under `runtime`. Shares are fractions of
/// `samples`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonProfile {
    /// The samples asked for per second of CPU time.
    pub hz: u32,
    /// The samples kept, which every share is a fraction of.
    pub samples: u64,
    /// The samples taken but not kept, for want of room in the buffer.
    pub dropped: u64,
    /// The samples kept but left out of the shares: their stacks were first
    /// seen after the most distinct stacks the runtime's record lists.
    pub truncated: u64,
    /// The lines with the most self time, most first.
    pub lines: Vec<JsonProfileLine>,
    /// The functions outside any source line with the most self time, most
    /// first.
    pub runtime: Vec<JsonProfileFunction>,
}

/// One source line's share of a profiled run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonProfileLine {
    /// The file, as the build's line map names it: the program by its file
    /// name, a library module by its file under the library root, a module
    /// of the program's own marked `local:`. Never an absolute path.
    pub path: String,
    /// The line, 1-based.
    pub line: usize,
    /// The samples interrupted on this line.
    pub self_samples: u64,
    /// The samples with this line anywhere in their stack.
    pub inclusive_samples: u64,
    /// `selfSamples` as a fraction of the run's samples.
    pub self_share: f64,
    /// `inclusiveSamples` as a fraction of the run's samples.
    pub inclusive_share: f64,
    /// The line's source text, when the file could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One function's self time in a profiled run, outside any source line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonProfileFunction {
    /// The function's symbol, or `(unknown)` when the loader names none.
    pub symbol: String,
    /// The samples interrupted in this function.
    pub self_samples: u64,
    /// `selfSamples` as a fraction of the run's samples.
    pub self_share: f64,
}

/// What a run's GPU work cost, in the residency operations the cost model is
/// written in.
///
/// Present exactly when the run reached the GPU runtime, which is what makes
/// the three numbers readable together: a launch count beside a readback count
/// of zero says the results a program printed were never transferred back,
/// which is otherwise indistinguishable from a kernel that computed those
/// values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonGpuTelemetry {
    /// Host buffers copied to the device.
    pub uploads: u64,
    /// Kernel dispatches.
    pub launches: u64,
    /// Device buffers copied back to the host.
    pub readbacks: u64,
}

/// What a `miri view` call read back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonView {
    /// Which shape was asked for: `fn`, `around`, `outline`, `type`, or one of
    /// the literal reads — `raw` for a whole file, `fn-raw` and `around-raw`
    /// for one declaration. The literal shapes carry the file's own bytes and
    /// the rest carry the canonical rendering, which is the only thing telling
    /// a consumer which of the two it holds.
    pub shape: String,
    /// The text that was read. Every span below indexes these bytes.
    pub text: String,
    /// Where each declaration sits within `text`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<JsonViewSpan>,
}

/// One declaration's position within a view's text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
///
/// Two coordinate systems meet here and must not be confused. `start` and `end`
/// are byte offsets into the rendered text this view returned; `line` and
/// `endLine` are line numbers in the original source file. A reader cites what
/// it read with the first pair and goes back to the file to edit with the
/// second.
pub struct JsonViewSpan {
    /// Byte offset into the rendered text where the declaration starts.
    pub start: usize,
    /// Byte offset into the rendered text one past the declaration's last byte.
    pub end: usize,
    /// What kind of declaration this is, such as `function` or `class`, or
    /// `block` for the region a narrowed read returns.
    pub kind: String,
    /// The declared name, when the declaration has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// First line of the declaration in the source file, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Last line of the declaration in the source file, 1-based and inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
}

/// One diagnostic code in the registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonCode {
    /// The code identifier (e.g., MER_TYP_010).
    pub code: String,
    /// The short title of the code.
    pub title: String,
    /// The severity level (error, warning, note).
    pub severity: String,
    /// The area this code belongs to.
    pub area: String,
    /// Whether this code is retired.
    pub retired: bool,
    /// The fix safety level.
    ///
    /// The floor a repair of this condition would have to clear, recorded
    /// whether or not a repair exists. `repairs` answers whether one does.
    pub fix_safety: String,
    /// The repairs reachable from this code, by their wire identifiers.
    ///
    /// Empty when the code carries no repair, which is what a tool reads to
    /// tell an automatic fix from a diagnosis it has to act on itself.
    ///
    /// A code covers every condition it is raised for, and a repair covers one
    /// of them, so a listed repair is reachable from *some* of a code's
    /// diagnostics rather than all of them. The answer for a particular
    /// diagnostic is the `repair` it carries, and only that: a code listed here
    /// with a repair may still raise a diagnostic that has none.
    pub repairs: Vec<String>,
}

/// Results of a patch command: applied edits and metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonPatch {
    /// Individual edits applied in the patch (each with raw byte range and replacement).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<JsonPatchEdit>,
    /// Number of revalidations performed.
    pub revalidations: u32,
    /// Whether the file was written to disk.
    pub file_written: bool,
}

/// A single edit applied by the patch command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonPatchEdit {
    /// Byte offset where the replacement starts in the raw source.
    pub start: usize,
    /// Byte offset one past the last replaced byte.
    pub end: usize,
    /// The replacement text.
    pub replacement: String,
}

/// Command type for the JSON envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonCommand {
    Check,
    Build,
    Run,
    Test,
    Explain,
    Fix,
    View,
    Patch,
    Fmt,
    Determinism,
    Skill,
    Profile,
}

/// A single diagnostic (error, warning, or note).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonDiagnostic {
    /// Severity level: "error", "warning", or "note".
    pub severity: String,
    /// Diagnostic code (e.g., "MER_TYP_010").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Human-readable message.
    pub message: String,
    /// Source file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 1-indexed line number in source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// 1-indexed column number in source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// Bytes to highlight from `line`/`column`, clamped to that line's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<usize>,
    /// Expected type/value for type mismatch errors.
    /// Note: Populated for explicitly-typed error variants (TypeMismatch, ArityMismatch, etc)
    /// and selectively for family-coded errors (e.g., MER_TYP_002 match branch mismatch).
    /// Absence does not imply types are unknown; some families do not yet carry structured
    /// type information. A consumer must consult the error-family documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// Actual type/value for type mismatch errors.
    /// Note: Populated for explicitly-typed error variants (TypeMismatch, ArityMismatch, etc)
    /// and selectively for family-coded errors (e.g., MER_TYP_002 match branch mismatch).
    /// Absence does not imply types are unknown; some families do not yet carry structured
    /// type information. A consumer must consult the error-family documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    /// Actionable help text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The fix-safety level of this diagnostic's repair (if any), indicating the
    /// risk level of applying the repair. One of: format-only, behavior-preserving,
    /// local-edit, api-changing, target-changing, or requires-human-review.
    /// Absent or null if the diagnostic carries no repair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_safety: Option<String>,
    /// The repair available for this diagnostic, if the compiler determined one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<JsonRepair>,
    /// Related diagnostics (notes from the original).
    #[serde(default)]
    pub related: Vec<JsonRelated>,
    /// True if this diagnostic existed in the pre-edited version (patch command only).
    /// Absent when the diagnostic is a command's own refusal notice (e.g., MER_BLD_011),
    /// when it is a warning, which is never partitioned against the pre-edited
    /// version, or for commands other than patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preexisting: Option<bool>,
}

impl JsonDiagnostic {
    /// Construct a minimal error diagnostic with severity "error", default None/empty fields,
    /// and optional diagnostic code.
    pub fn error(message: impl Into<String>, code: Option<String>) -> Self {
        Self {
            severity: "error".to_string(),
            code,
            message: message.into(),
            path: None,
            line: None,
            column: None,
            length: None,
            expected: None,
            actual: None,
            help: None,
            fix_safety: None,
            repair: None,
            related: vec![],
            preexisting: None,
        }
    }
}

/// A repair suggestion attached to a diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonRepair {
    pub id: String,
    pub summary: String,
    /// The edits that carry out this repair, in source order.
    ///
    /// Never empty: a repair exists only when the compiler determined the edit,
    /// so a repair that describes no change is not representable.
    pub edits: Vec<JsonEdit>,
}

/// A single edit to apply as part of a repair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonEdit {
    /// File path (absolute or relative).
    pub path: String,
    /// Start byte offset (inclusive).
    pub start: usize,
    /// End byte offset (exclusive).
    pub end: usize,
    /// Replacement text.
    pub replacement: String,
}

/// A related diagnostic (typically a note).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonRelated {
    /// Severity: "error", "warning", or "note".
    pub severity: String,
    /// Message text.
    pub message: String,
    /// Diagnostic code (if applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Source file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Column number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
}

/// A diagnostic code's documentation, rendered for machine consumption.
///
/// `code`, `title`, `severity` and `reserved` are read from the code registry,
/// which is their single source of truth. The remaining fields are parsed from
/// the documentation file embedded for that code. A retired code carries
/// `reserved: true` and no example pair: the check no longer runs, so there is
/// nothing to reproduce or repair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonExplanation {
    /// Wire string of the code being explained (e.g. "MER_TYP_010").
    pub code: String,
    /// Short title from the registry.
    pub title: String,
    /// Severity: "error", "warning", or "note".
    pub severity: String,
    /// True when the code is retired and no longer emitted.
    pub reserved: bool,
    /// The rule the check enforces.
    pub rule: String,
    /// Source showing the problem. Absent for a reserved code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_before: Option<String>,
    /// The same source, repaired. Absent for a reserved code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_after: Option<String>,
    /// Relative path to the reference page covering this area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Title of the referenced page (from its `# Heading`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_title: Option<String>,
    /// Lead paragraph of the referenced page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_summary: Option<String>,
}

/// Test summary (mirrors TestSummary in camelCase).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonTestSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
    pub results: Vec<JsonTestResult>,
    pub rejected_files: Vec<JsonRejectedFile>,
    /// `.mi` files discovery opened and read, whether or not they held tests.
    ///
    /// A run that executed nothing is refused, and this is what separates the
    /// two ways it can come up empty without a consumer reading the prose:
    /// files were read and declared no test, or no file was read at all.
    pub files_read: usize,
}

/// Individual test result in summary.
/// Mirrors TestResult from test_runner/mod.rs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonTestResult {
    pub path: String,
    pub name: String,
    /// Test outcome: passed, failed, ignored, expected_failure, unexpected_pass, crashed, runner_fault.
    /// These values come from the Outcome enum's snake_case serialization.
    pub outcome: String,
    /// The ignore/xfail reason, the captured stderr, or the fault description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Diagnostic code for assertion failures (e.g., "MER_RT_005").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// 1-indexed line number where the assertion failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// 1-indexed column number where the assertion failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// For assert_eq, the expected value; for assert_panics, the expected message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// For assert_eq, the actual value; for assert_panics, the caught message; for assert_ne, the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    /// For assert_eq on two lists or two arrays, where they first differ: the
    /// first differing index and the two elements there, or the two lengths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difference: Option<String>,
    /// The expression text for bare assert; the user-provided message for other assertions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    /// Optional user-provided message for the assertion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A file rejected during test discovery, and why.
/// Mirrors RejectedFile from test_runner/discovery.rs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonRejectedFile {
    pub path: String,
    /// Rejection reason: unparseable, declares_main, or top_level_statements.
    /// These values come from the RejectionReason enum's snake_case serialization.
    pub reason: String,
}

/// A skill from the embedded catalogue.
///
/// Which members are present says which caller asked: `installedPath` and
/// `unchanged` come from writing a skill out, `body` from a request that
/// carries the text itself, and the rest are always there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsonSkill {
    /// Skill name
    pub name: String,
    /// One-line description
    pub description: String,
    /// Compiler version
    pub compiler_version: String,
    /// Path where the skill was installed (install command only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<String>,
    /// True if the file was identical and not rewritten (install command only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
    /// The skill's markdown body, without its header (`skillsGet` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}
