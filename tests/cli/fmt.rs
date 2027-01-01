// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri fmt` — canonical formatter command.

use std::io::Write;
use std::path::Path;

use miri::diagnostics::json::{DiagnosticsEnvelope, JsonCommand};

use crate::utils::miri_cmd;

/// Write `source` to a temporary file and hand it to `body`.
fn with_source<T>(source: &str, body: impl FnOnce(&Path) -> T) -> T {
    let mut file = tempfile::Builder::new()
        .suffix(".mi")
        .tempfile()
        .expect("a temporary source file can be created");
    file.write_all(source.as_bytes())
        .expect("the fixture can be written");
    file.flush().expect("the fixture reaches disk");
    body(file.path())
}

/// Run `miri fmt` and return (stdout, stderr, success).
fn fmt(args: &[&str]) -> (String, String, bool) {
    let output = miri_cmd()
        .arg("fmt")
        .args(args)
        .output()
        .expect("the fmt command runs");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

/// A file whose text is not its canonical form: the parentheses are redundant.
const UNFORMATTED: &str = "fn helper(a int, b int) int\n    let t = (a + b)\n    return t\n";

/// Parse the envelope out of a JSON run.
fn envelope(stdout: &str) -> DiagnosticsEnvelope {
    serde_json::from_str(stdout).expect("fmt emits a parseable envelope")
}

#[test]
fn test_fmt_normalizes_redundant_parentheses() {
    let source = "fn main()\n    let t = (a + b)\n";
    with_source(source, |path| {
        let (stdout, _, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "fmt should succeed on valid code: {stdout}");
        let content = std::fs::read_to_string(path).expect("file can be read");
        assert!(
            content.contains("let t = a + b"),
            "parentheses should be removed"
        );
        assert!(!content.contains("let t = (a + b)"), "got: {content}");
    });
}

#[test]
fn test_fmt_is_idempotent() {
    // The fixture must NOT already be canonical, or both runs are no-ops and
    // the test would pass without formatting anything.
    with_source(UNFORMATTED, |path| {
        let (_, _, ok1) = fmt(&[&path.display().to_string()]);
        assert!(ok1, "first fmt should succeed");
        let content_after_first = std::fs::read_to_string(path).expect("file can be read");
        assert_ne!(
            content_after_first, UNFORMATTED,
            "the first run has something to do, or this proves nothing"
        );
        let (_, _, ok2) = fmt(&[&path.display().to_string()]);
        assert!(ok2, "second fmt should succeed");
        let content_after_second = std::fs::read_to_string(path).expect("file can be read");
        assert_eq!(
            content_after_first, content_after_second,
            "fmt should be idempotent"
        );
    });
}

#[test]
fn test_fmt_with_check_flag_does_not_write() {
    let source = "fn main()\n    let t = (a + b)\n";
    with_source(source, |path| {
        let (_, _, ok) = fmt(&[&path.display().to_string(), "--check"]);
        assert!(!ok, "fmt --check should fail on unformatted code");
        let content = std::fs::read_to_string(path).expect("file can be read");
        assert_eq!(content, source, "file should not be modified with --check");
    });
}

#[test]
fn test_fmt_with_check_flag_succeeds_on_canonical_code() {
    let source = "fn main()\n    let t = a + b\n";
    with_source(source, |path| {
        let (_, _, ok) = fmt(&[&path.display().to_string(), "--check"]);
        assert!(ok, "fmt --check should succeed on canonical code");
    });
}

#[test]
fn test_fmt_rejects_unparseable_file() {
    let source = "fn main((\n";
    with_source(source, |path| {
        let (_, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(!ok, "fmt should fail on unparseable code");
        assert!(
            stderr.contains("Unexpected"),
            "should report parse error: {stderr}"
        );
        let content = std::fs::read_to_string(path).expect("file can be read");
        assert_eq!(
            content, source,
            "file should not be modified on parse error"
        );
    });
}

/// Runs `miri fmt` on `source`, expecting a refusal that leaves the file as
/// written, and returns what it printed.
fn refused(source: &str) -> String {
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(!ok, "fmt must refuse:\n{source}");
        let content = std::fs::read_to_string(path).expect("file can be read");
        assert_eq!(content, source, "a refused file is left as written");
        format!("{stdout}{stderr}")
    })
}

#[test]
fn test_fmt_refuses_a_line_indented_under_an_expression_statement() {
    let report = refused("fn solve() int\n    var n = 0\n    n + 1\n        n += 1\n    n\n");
    assert!(report.contains(":4:9"), "{report}");
}

#[test]
fn test_fmt_refuses_a_line_indented_under_a_word_that_opens_no_block() {
    let report = refused("fn solve() int\n    var n = 0\n    loop\n        n += 1\n    n\n");
    assert!(report.contains(":4:9"), "{report}");
}

#[test]
fn test_fmt_refuses_a_while_whose_body_is_written_at_its_own_level() {
    let report = refused("fn solve() int\n    var n = 0\n    while n < 3\n    n += 1\n    n\n");
    assert!(report.contains(":3:16"), "{report}");
}

#[test]
fn test_fmt_refuses_every_header_with_no_body() {
    let sources = [
        "fn f(n int) int\n    if n < 3\n    return 1\n    0\n",
        "fn f()\n    for x in [1, 2]\n    println(\"x\")\n",
        "fn f(n int) int\n    if n < 3\n        return 1\n    else\n    return 0\n",
        "fn main()\n    let f = fn(x int)\n",
    ];
    for source in sources {
        refused(source);
    }
}

#[test]
fn test_fmt_writes_a_function_without_a_body_as_its_signature_alone() {
    let source = "fn noop()\n\nfn main()\n    noop()\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_never_ends_a_line_with_whitespace() {
    let sources = [
        "fn noop()\n\nfn main()\n    noop()\n",
        "trait T\n    fn a()\n\nfn main()\n    let f = fn(x int): x\n",
        "fn f(n int)\n    while n < 3: ()\n    if n > 0: println(\"a\") else: println(\"b\")\n",
        "fn f(n int)   \n    var m = n   \n    while m < 3\n        m += 1  \n",
    ];
    for source in sources {
        let written = formatted(source);
        for line in written.lines() {
            assert_eq!(line, line.trim_end(), "trailing whitespace in:\n{written}");
        }
    }
}

/// The nesting depth of each line of code in `source`, read the way the
/// lexer reads it: a deeper line opens a level, a shallower one closes every
/// level deeper than itself.
fn nesting_depths(source: &str) -> Vec<(String, usize)> {
    let mut open: Vec<usize> = Vec::new();
    let mut depths = Vec::new();
    for line in source.lines().filter(|line| !line.trim().is_empty()) {
        let width = line.len() - line.trim_start().len();
        while open.last().is_some_and(|&top| width < top) {
            open.pop();
        }
        if open.last().is_none_or(|&top| width > top) {
            open.push(width);
        }
        depths.push((line.trim().to_string(), open.len() - 1));
    }
    depths
}

#[test]
fn test_fmt_never_changes_the_nesting_depth_of_a_statement() {
    let sources = [
        "fn f(flag bool) int\n    var n = 0\n    if flag\n        n += 1\n        while n < 3\n            n += 1\n    n\n",
        "\n    fn f() int\n        let a = 1\n        a\n    let b = f()\n",
        "fn f() int\n  let a = 1\n  if a > 0\n      return a\n  0\n",
        "fn f()\n    let a = 1\n        ",
        "fn solve() int\n    var n = 0\n    n + 1\n        n += 1\n    n\n",
        "fn solve() int\n    var n = 0\n    loop\n        n += 1\n    n\n",
        "let x = 1\n    let y = 2\nlet z = 3\n",
    ];
    for source in sources {
        let written = with_source(source, |path| {
            fmt(&[&path.display().to_string()]);
            std::fs::read_to_string(path).expect("file can be read")
        });
        assert_eq!(
            nesting_depths(&written),
            nesting_depths(source),
            "fmt moved a statement to another level:\n{source}"
        );
    }
}

#[test]
fn test_fmt_json_output() {
    let source = "fn main()\n    let t = (a + b)\n";
    with_source(source, |path| {
        let (stdout, _, _) = fmt(&[&path.display().to_string(), "--format", "json"]);
        let envelope = envelope(&stdout);
        assert_eq!(envelope.command, JsonCommand::Fmt);
    });
}

#[test]
fn test_check_does_not_claim_it_rewrote_the_file() {
    with_source(UNFORMATTED, |path| {
        let (stdout, _, ok) = fmt(&[&path.display().to_string(), "--check"]);

        assert!(!ok, "a file that is not canonical fails --check");
        assert!(
            !stdout.contains("rewritten"),
            "--check writes nothing, so it must not report a rewrite: {stdout}"
        );
    });
}

#[test]
fn test_the_check_envelope_agrees_with_the_exit_status() {
    with_source(UNFORMATTED, |path| {
        let (stdout, _, ok) = fmt(&[&path.display().to_string(), "--check", "--format", "json"]);

        assert!(!ok, "a file that is not canonical fails --check");
        let envelope: serde_json::Value =
            serde_json::from_str(&stdout).expect("fmt emits a parseable envelope");
        assert_eq!(
            envelope["ok"], false,
            "the envelope may not report success while the command fails: {stdout}"
        );
        assert_eq!(
            envelope["exitCode"], 1,
            "the envelope's exit code is the one the process returns: {stdout}"
        );
    });
}

#[test]
fn test_fmt_does_not_delete_a_block_comment() {
    let source =
        "fn helper(a int, b int) int\n    /* why it adds */\n    let t = (a + b)\n    return t\n";
    with_source(source, |path| {
        let (_, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "the file formats: {stderr}");

        let after = std::fs::read_to_string(path).expect("the formatted file is readable");
        assert!(
            after.contains("/* why it adds */"),
            "formatting rewrites the file, so it must not cost the author a comment: {after}"
        );
        assert!(
            !after.contains("(a + b)"),
            "the redundant parentheses are still normalized away: {after}"
        );
    });
}

#[test]
fn test_fmt_keeps_a_comment_that_no_statement_follows() {
    let source = "fn add(a int, b int) int\n    return a + b\n    // why it adds\n";
    with_source(source, |path| {
        let (_, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "the file formats: {stderr}");

        let after = std::fs::read_to_string(path).expect("the formatted file is readable");
        assert!(
            after.contains("// why it adds"),
            "a comment with no statement below it is still the author's: {after}"
        );
    });
}

#[test]
fn test_fmt_refuses_a_file_whose_comments_it_cannot_carry() {
    // A file of only comments parses to an empty program, so rendering it
    // would produce an empty file. Refusing beats emptying the file.
    let source = "// a file that is only notes\n// second line\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&[&path.display().to_string()]);

        assert!(!ok, "formatting must not silently drop the file's content");
        assert!(
            format!("{stdout}{stderr}").contains("MER_BLD_019"),
            "the refusal names the content it would have lost: {stdout}{stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(path).expect("the file is readable"),
            source,
            "a refused format leaves the file exactly as it was"
        );
    });
}

#[test]
fn test_fmt_accepts_an_empty_file() {
    with_source("", |path| {
        let (_, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "an empty file is already canonical: {stderr}");
        assert_eq!(
            std::fs::read_to_string(path).expect("the file is readable"),
            "",
            "an empty file is left empty"
        );
    });
}

/// Collect `.mi` files under `directory`, depth first.
fn collect_sources(directory: &Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "mi") {
            found.push(path);
        }
    }
}

/// Every Miri source the repository holds.
fn repository_sources() -> Vec<std::path::PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for directory in ["src", "examples", "tests", "conformance", "evals", "docs"] {
        collect_sources(&root.join(directory), &mut found);
    }
    found.sort();
    found
}

/// `miri fmt` must be able to rewrite every file in the repository without
/// losing anything the author wrote.
///
/// The command refuses rather than writing a file that lost a comment or a
/// word, so a formatter that starts dropping a modifier turns this from a
/// silent rewrite into a refusal — and this is where the refusal is seen. It
/// runs against the whole corpus because that is where the shapes are: the
/// stdlib is the only body of Miri large enough to write every declaration
/// form, and the conformance fixtures are the only ones written to be strange.
#[test]
fn test_fmt_writes_back_every_file_in_the_repository() {
    fn scan() {
        let mut checked = 0;
        let mut refused = Vec::new();

        for path in repository_sources() {
            let source = std::fs::read_to_string(&path).expect("a listed source file is readable");
            let report = miri::cli::fmt::fmt(&path, &source, miri::cli::fmt::Mode::Check);
            let content_loss: Vec<String> = report
                .envelope
                .diagnostics
                .iter()
                .filter(|diagnostic| {
                    diagnostic.code.as_deref()
                        == Some(
                            miri::diagnostics::DiagnosticCode::BldFormatWouldLoseContent.as_str(),
                        )
                })
                .map(|diagnostic| diagnostic.message.clone())
                .collect();
            checked += 1;
            if !content_loss.is_empty() {
                refused.push(format!("{}: {}", path.display(), content_loss.join("; ")));
            }
        }

        assert!(checked > 0, "the corpus scan found no sources");
        assert!(
            refused.is_empty(),
            "{} of {checked} files could not be rewritten without losing something:\n{}",
            refused.len(),
            refused.join("\n")
        );
    }

    // The corpus includes fixtures written to push the parser to its nesting
    // limit, and reaching that limit costs more stack than a test thread has.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(scan)
        .expect("the scan thread starts")
        .join()
        .expect("the scan thread finishes");
}

#[test]
fn test_fmt_keeps_the_blank_line_between_declarations() {
    let source = "struct A\n    x int\n\nstruct B\n    y int\n";
    with_source(source, |path| {
        let (_, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "the file formats: {stderr}");
        assert_eq!(
            std::fs::read_to_string(path).expect("the file is readable"),
            source,
            "a blank line between two declarations is layout the author chose"
        );
    });
}

#[test]
fn test_check_prints_the_diff_it_wants() {
    with_source(UNFORMATTED, |path| {
        let (stdout, _, ok) = fmt(&[&path.display().to_string(), "--check"]);

        assert!(!ok, "a file that is not canonical fails --check");
        assert!(
            stdout.contains("@@ -"),
            "the answer names where the file differs, got:\n{stdout}"
        );
        assert!(
            stdout.contains("-    let t = (a + b)\n") && stdout.contains("+    let t = a + b\n"),
            "the answer shows the line as written and as it would be, got:\n{stdout}"
        );
        assert!(
            !stdout.contains(" fn helper(a int, b int) int\n    return t"),
            "a line that does not change is context, not the change, got:\n{stdout}"
        );
    });
}

#[test]
fn test_check_prints_no_diff_for_a_canonical_file() {
    with_source("fn helper(a int, b int) int\n    return a + b\n", |path| {
        let (stdout, _, ok) = fmt(&[&path.display().to_string(), "--check"]);

        assert!(ok, "a canonical file passes --check");
        assert!(
            !stdout.contains("@@"),
            "there is nothing to show, got:\n{stdout}"
        );
    });
}

/// A format spec is part of the interpolation, so formatting keeps it — on a
/// string literal hole too, which would otherwise print as plain text.
#[test]
fn test_fmt_keeps_format_specs() {
    let source = "fn main()\n    let x = 3.5\n    println(f\"{x:.2f} [{'ab':>4}] {x}\")\n";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("spec.mi");
    std::fs::write(&path, source).unwrap();
    let output = crate::utils::miri_cmd()
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert!(formatted.contains("{x:.2f}"), "{formatted}");
    assert!(formatted.contains(":>4}"), "{formatted}");
}

/// The `out` of a function type is part of the type, and the name beside it
/// is the author's, so formatting keeps both.
#[test]
fn test_fmt_keeps_the_out_of_a_function_type() {
    let source = "fn twice(step fn(n out int), other fn(out int), count out int)\n    step(out count)\n    other(out count)\n\nfn main()\n    let f fn(out int) = fn(n out int): n += 1\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_accepts_a_file_holding_an_if_let() {
    let source = "fn first_or_zero(value int?) int\n    if let Some(inner) = value\n        return inner\n    0\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&["--check", &path.display().to_string()]);
        assert!(ok, "an if let is canonical as written: {stdout}{stderr}");
    });
}

#[test]
fn test_fmt_accepts_a_file_holding_a_while_let() {
    let source = "use system.io\n\nfn main()\n    var remaining int? = Some(3)\n    while let Some(count) = remaining\n        println(f\"{count}\")\n        remaining = Some(count - 1) if count > 1 else None\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&["--check", &path.display().to_string()]);
        assert!(ok, "a while let is canonical as written: {stdout}{stderr}");
    });
}

#[test]
fn test_fmt_accepts_a_hexadecimal_literal_above_the_signed_range() {
    let source = "fn top_bit() u64\n    0x8000000000000000\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&["--check", &path.display().to_string()]);
        assert!(
            ok,
            "the hexadecimal spelling is canonical: {stdout}{stderr}"
        );
    });
}

#[test]
fn test_fmt_accepts_a_block_bodied_closure_passed_as_an_argument() {
    let source = "fn apply(f fn(int) int) int\n    f(1)\n\nfn main()\n    let x = apply(fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    )\n    let y = x\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&["--check", &path.display().to_string()]);
        assert!(
            ok,
            "a closure closed on its own line is canonical: {stdout}{stderr}"
        );
    });
}

#[test]
fn test_fmt_keeps_an_if_statement_after_a_block_if_value() {
    let source =
        "fn pick(flag bool) int\n    let value = if flag\n        3\n    else\n        2\n    \
                  if value > 2: return 0\n    if value > 1\n        return 1\n    value\n";
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "fmt should succeed: {stdout}{stderr}");
        let content = std::fs::read_to_string(path).expect("file can be read");
        assert_eq!(
            content,
            "fn pick(flag bool) int\n    let value = 3 if flag else 2\n    \
             if value > 2: return 0\n    if value > 1\n        return 1\n    value\n"
        );
    });
}

/// Format `source` and return what `miri fmt` wrote back.
fn formatted(source: &str) -> String {
    with_source(source, |path| {
        let (stdout, stderr, ok) = fmt(&[&path.display().to_string()]);
        assert!(ok, "fmt should succeed: {stdout}{stderr}");
        std::fs::read_to_string(path).expect("file can be read")
    })
}

/// A function whose body is `body`, indented one level.
fn in_function(body: &str) -> String {
    format!("fn pick(flag bool, other bool) int\n{body}")
}

const LONG_CONDITION: &str =
    "flag and other and flag != other and not (flag and other) and other != flag";

#[test]
fn test_fmt_keeps_a_conditional_value_whose_branch_holds_a_statement_as_a_block() {
    let source = in_function(
        "    let value = if flag\n        let doubled = 3 * 2\n        doubled\n    else\n        2\n    value\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_writes_a_conditional_value_too_long_for_a_line_as_a_block() {
    let source = in_function(&format!(
        "    let value = 1000 if {LONG_CONDITION} else 2000\n    value\n"
    ));
    assert_eq!(
        formatted(&source),
        in_function(&format!(
            "    let value = if {LONG_CONDITION}\n        1000\n    else\n        2000\n    value\n"
        ))
    );
}

#[test]
fn test_fmt_writes_a_long_else_if_chain_as_one_block_chain() {
    let source = in_function(&format!(
        "    let value = 1000 if {LONG_CONDITION} else 3000 if other else 2000\n    value\n"
    ));
    assert_eq!(
        formatted(&source),
        in_function(&format!(
            "    let value = if {LONG_CONDITION}\n        1000\n    else if other\n        3000\n    \
             else\n        2000\n    value\n"
        ))
    );
}

#[test]
fn test_fmt_writes_a_long_conditional_assignment_as_a_block() {
    let source = in_function(&format!(
        "    var value = 0\n    value = 1000 if {LONG_CONDITION} else 2000\n    value\n"
    ));
    assert_eq!(
        formatted(&source),
        in_function(&format!(
            "    var value = 0\n    value = if {LONG_CONDITION}\n        1000\n    else\n        2000\n    \
             value\n"
        ))
    );
}

#[test]
fn test_fmt_keeps_a_long_conditional_return_on_one_line() {
    // A returned value takes the block form only for a branch that holds
    // statements; its length alone leaves it on the `return` line.
    let source = in_function(&format!("    return 1000 if {LONG_CONDITION} else 2000\n"));
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_returned_conditional_whose_branch_holds_a_statement_as_a_block() {
    let source = in_function(
        "    return if flag\n        let doubled = 3 * 2\n        doubled\n    else\n        2\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_writes_a_returned_block_conditional_of_values_on_one_line() {
    let source = in_function("    return if flag\n        3\n    else\n        2\n");
    assert_eq!(
        formatted(&source),
        in_function("    return 3 if flag else 2\n")
    );
}

#[test]
fn test_fmt_keeps_a_postfix_conditional_with_a_block_else_as_written() {
    let source = in_function(
        "    let value = 3 if flag else\n        let doubled = 2 * 2\n        doubled\n    value\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_an_assigned_postfix_conditional_with_a_block_else_as_written() {
    let source = in_function(
        "    var value = 0\n    value = 3 unless flag else\n        let doubled = 2 * 2\n        \
         doubled\n    value\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_returned_postfix_conditional_with_a_block_else_as_written() {
    let source =
        in_function("    return 3 if flag else\n        let doubled = 2 * 2\n        doubled\n");
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_postfix_conditional_with_a_block_else_in_a_lambda_as_written() {
    let source = in_function(
        "    let pick = fn(c bool) int\n        return 3 if c else\n            let doubled = 2 * 2\n            \
         doubled\n    pick(flag)\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_postfix_chain_ending_on_a_block_else_as_written() {
    let source = in_function(
        "    let value = 1 if flag else 2 if other else\n        let doubled = 2 * 2\n        \
         doubled\n    value\n",
    );
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_still_writes_a_postfix_else_holding_a_prefix_block_if_as_one_block_chain() {
    let source = in_function(
        "    let value = 1 if flag else if other\n        2\n    else\n        let doubled = 2 * 2\n        \
         doubled\n    value\n",
    );
    assert_eq!(
        formatted(&source),
        in_function(
            "    let value = if flag\n        1\n    else if other\n        2\n    else\n        \
             let doubled = 2 * 2\n        doubled\n    value\n"
        )
    );
}

#[test]
fn test_fmt_keeps_a_long_conditional_in_a_binding_list_on_one_line() {
    let source = in_function(&format!(
        "    let value = 1000 if {LONG_CONDITION} else 2000, other_value = 1\n    value\n"
    ));
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_long_conditional_in_a_one_line_body_on_its_line() {
    let source = in_function(&format!(
        "    var value = 0\n    if flag: value = 1000 if {LONG_CONDITION} else 2000\n    value\n"
    ));
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_long_conditional_assignment_inside_an_expression_on_one_line() {
    let source = in_function(&format!(
        "    var value = 0\n    let apply = fn(): value = 1000 if {LONG_CONDITION} else 2000\n    value\n"
    ));
    assert_eq!(formatted(&source), source);
}

#[test]
fn test_fmt_keeps_a_one_line_arm_holding_an_if_that_returns() {
    let source = "fn f(x int?) int\n    match x\n        Some(v): if v > 0: return 1\n        None: return 0\n    2\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_one_line_arm_holding_an_if_that_assigns() {
    let source = "fn f(x int?)\n    var total = 0\n    match x\n        Some(v): if v > 0: total = v\n        None: total = 1\n    total\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_one_line_arm_holding_an_if_else_value_on_its_line() {
    let source =
        "fn f(x int?) int\n    match x\n        Some(v): if v > 0: 10 else: 20\n        None: 0\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_one_line_arm_holding_an_else_if_chain_on_its_line() {
    let source = "fn f(x int?) int\n    match x\n        Some(v): if v > 0: 1 else if v < 0: -1 else: 0\n        None: 0\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_one_line_arm_holding_nested_ifs_on_its_line() {
    let source = "fn f(x int?, flag bool) int\n    match x\n        Some(v): unless flag: if v > 0: return 1 else: return 2\n        None: return 0\n    3\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_parenthesised_line_after_a_block_match_value_apart() {
    let source = "fn pick(which int) int\n    let base = match which\n        0: 3\n        _: 4\n    (base + 1) * 2\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_list_line_after_a_block_if_value_apart() {
    let source = "fn pick(which int) int\n    let base = if which == 0\n        let three = 3\n        three\n    else\n        4\n    [1, 2].length() + base\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn test_fmt_keeps_a_parenthesised_line_after_a_block_lambda_apart() {
    let source = "fn pick(which int) int\n    let shift = fn(x int) int\n        let moved = x + which\n        return moved\n    (shift(1) + 1) * 2\n";
    assert_eq!(formatted(source), source);
}
