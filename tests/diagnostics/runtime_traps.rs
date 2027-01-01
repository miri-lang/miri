// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The contract every runtime trap answers to.
//!
//! A trap is how a program dies, and the envelope is how a tool learns that it
//! did. So each one has to arrive as a registered code with `ok` false, not as
//! a sentence on stderr beside a successful-looking run. These tests hold that
//! for the traps a program can reach today and refuse the shape that let two of
//! them ship uncoded: a trap that prints its own message and leaves through its
//! own exit call, where nothing forces it to name a code on the way out.

use crate::hook_check_pending::hook_checked_output;
use crate::utils::miri_cmd;
use miri::diagnostics::DiagnosticCode;
use std::io::Write;
use std::str::FromStr;
use tempfile::NamedTempFile;

/// A program that dies, and the code its death must be reported as.
struct Trap {
    code: &'static str,
    source: &'static str,
}

/// Every trap a Miri program can raise through `miri run`.
///
/// A trap missing from here is a trap nothing checks, so a new one belongs in
/// this table on the day it is written.
const TRAPS: &[Trap] = &[
    Trap {
        code: "MER_RT_001",
        source: "fn main() int\n    var d = 0\n    10 / d\n",
    },
    Trap {
        code: "MER_RT_002",
        source: "fn main() int\n    var d = 0\n    10 % d\n",
    },
    Trap {
        code: "MER_RT_003",
        source: "fn next(n int) int\n    n + 1\n\nfn main()\n    println(f\"{next(9223372036854775807)}\")\n",
    },
    Trap {
        code: "MER_RT_005",
        source: "use system.testing\n\nfn main()\n    assert_eq(1, 2)\n",
    },
    Trap {
        code: "MER_RT_011",
        source: "fn at(a [int; 3], i int) int\n    a[i]\n\nfn main()\n    let l = [1, 2, 3]\n    println(f\"{at(l, 7)}\")\n",
    },
    Trap {
        code: "MER_RT_011",
        source: "use system.os\n\nfn main()\n    let args = Args()\n    println(args.element_at(9))\n",
    },
    Trap {
        code: "MER_RT_012",
        source: "fn main()\n    panic(\"boom\")\n",
    },
    Trap {
        code: "MER_RT_016",
        source: "use system.collections.list\n\n@writes(\"l\")\n@closure(\"f, 2, l\")\nruntime \"core\" fn miri_rt_list_sort_by(l [int], f fn(int, int) int)\n\nclass Log\n    var l List<int>\n    fn noted(a int, b int) int\n        self.l.push(a)\n        return a - b\n\nfn main()\n    let log = Log(l: List([3, 1, 2]))\n    miri_rt_list_sort_by(log.l, fn(a int, b int) int: log.noted(a, b))\n",
    },    Trap {
        code: "MER_RT_017",
        source: SHARED_RECEIVER,
    },
    Trap {
        code: "MER_RT_019",
        source: "fn main()\n    var lo = \"a\"\n    lo = lo + \"b\"\n    for c in lo..\"e\"\n        println(c)\n",
    },
    Trap {
        code: "MER_RT_020",
        source: "fn inf(n int) int\n    return inf(n + 1) + 1\n\nfn main()\n    println(f\"{inf(0)}\")\n",
    },
    Trap {
        code: "MER_RT_019",
        source: "fn main()\n    var s = \"a\"\n    s = s + \"b\"\n    println(s.successor())\n",
    },
    Trap {
        code: "MER_RT_023",
        source: "fn below(n int) int\n    n - 3\n\nfn main()\n    forall i in below(1)..4\n        println(f\"{i}\")\n",
    },
];

/// A program handing a writing method a receiver something else still holds.
const SHARED_RECEIVER: &str = "use system.testing\n\nfn main()\n    simulate_shared_receiver()\n";

#[test]
fn test_every_runtime_trap_answers_with_a_code_and_a_failed_run() {
    for trap in TRAPS {
        let mut file = NamedTempFile::new().expect("a temporary file");
        write!(file, "{}", trap.source).expect("the source is written");
        let path = file.path().to_str().expect("the path is UTF-8");

        let output =
            hook_checked_output(miri_cmd().arg("run").arg(path).arg("--format").arg("json"));
        let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
        let envelope: serde_json::Value =
            serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout));

        assert_eq!(
            envelope["ok"], false,
            "a program that trapped reports ok true: {}",
            trap.source
        );
        assert_eq!(
            envelope["diagnostics"][0]["code"], trap.code,
            "the trap in {} is not reported as {}",
            trap.source, trap.code
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "a trapped program should exit 1: {}",
            trap.source
        );
    }
}

#[test]
fn test_every_runtime_trap_prints_its_code_after_its_sentence() {
    // A person reading the run sees the code a tool reads from the envelope,
    // in the shape a GPU fault's report already gives each kind it lists:
    // `sentence (code)`.
    for trap in TRAPS {
        let mut file = NamedTempFile::new().expect("a temporary file");
        write!(file, "{}", trap.source).expect("the source is written");
        let path = file.path().to_str().expect("the path is UTF-8");

        let output = hook_checked_output(miri_cmd().arg("run").arg(path));
        let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
        let suffix = format!(" ({})", trap.code);
        let reported = stderr
            .lines()
            .any(|line| line.starts_with("Runtime error: ") && line.ends_with(&suffix));

        assert!(
            reported,
            "the trap in {} does not print {} after its sentence:\n{}",
            trap.source, trap.code, stderr
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "a trapped program should exit 1: {}",
            trap.source
        );
    }
}

/// The directory every runtime crate lives under.
const RUNTIME_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime");

/// The runtime sources a trap can be written in, or a fault reported from:
/// the core runtime, which holds the trap, and the GPU runtime, which hands
/// the faults it finds to it. Each is named by its path under the runtime
/// directory, `core/src/trap.rs`.
fn runtime_sources() -> Vec<(String, String)> {
    let mut sources = Vec::new();
    let mut pending: Vec<std::path::PathBuf> = ["core/src", "gpu/src"]
        .iter()
        .map(|dir| std::path::Path::new(RUNTIME_DIR).join(dir))
        .collect();
    while let Some(path) = pending.pop() {
        let entries = std::fs::read_dir(&path).expect("the runtime source directory is readable");
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                pending.push(entry_path);
            } else if entry_path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&entry_path).expect("the source is readable");
                let name = entry_path
                    .strip_prefix(RUNTIME_DIR)
                    .expect("the source is under the runtime directory")
                    .display()
                    .to_string();
                sources.push((name, text));
            }
        }
    }
    sources
}

#[test]
fn test_a_trap_leaves_the_runtime_by_the_one_door_that_reports_it() {
    // Reporting the code is part of leaving, so it cannot be forgotten: the
    // exit call lives in exactly one function, which takes the code as an
    // argument. A second exit anywhere else is a trap that dies without saying
    // what it was — which is how the bounds check and `panic` came to report a
    // successful run.
    //
    // Status 1 is what a fault exits with, spelled as the literal or as
    // `TRAP_STATUS`, the constant trap.rs names it by: 99 belongs to the leak
    // observer and the status a program chooses for itself comes from `exit`,
    // so neither is matched. A comment is prose about an exit rather than one
    // of them.
    let is_trap_exit =
        |line: &str| line.contains("_exit(1)") || line.contains("_exit(TRAP_STATUS)");
    let doors: Vec<String> = runtime_sources()
        .into_iter()
        .filter(|(_, text)| {
            text.lines()
                .any(|line| !line.trim_start().starts_with("//") && is_trap_exit(line))
        })
        .map(|(path, _)| path)
        .collect();

    assert_eq!(
        doors.len(),
        1,
        "a trap must exit through trap.rs alone, but these files exit on their own: {:?}",
        doors
    );
    assert!(
        doors[0] == "core/src/trap.rs",
        "the exit door moved out of trap.rs to {}",
        doors[0]
    );
}

/// The runtime files that still write a fault's sentence themselves, so a
/// person reads it with no code beside it. The core runtime's then abort, and
/// a tool reads the abort signal's code; the GPU runtime's says the device
/// fault word could not be read at exit, and the program ends as it would
/// have. Each is to report through the trap under a code of its own; the list
/// may only shrink.
const SENTENCES_OUTSIDE_THE_DOOR: &[&str] = &[
    "core/src/element_bytes.rs",
    "core/src/element_callbacks.rs",
    "core/src/map.rs",
    "core/src/place.rs",
    "gpu/src/fault.rs",
];

#[test]
fn test_a_runtime_error_sentence_is_written_by_the_door_that_prints_its_code() {
    // `trap` prints every sentence it is handed with the code beside it, so a
    // sentence written anywhere else is a fault a person reads without one.
    let mut writers: Vec<String> = runtime_sources()
        .into_iter()
        .filter(|(path, text)| {
            path != "core/src/trap.rs"
                && text.lines().any(|line| {
                    !line.trim_start().starts_with("//") && line.contains("\"Runtime error:")
                })
        })
        .map(|(path, _)| path)
        .collect();
    writers.sort();

    assert_eq!(
        writers, SENTENCES_OUTSIDE_THE_DOOR,
        "a runtime fault's sentence is written outside trap.rs, where no code is printed with it; \
         leave through `trap`, and drop a file from the list once it does"
    );
}

#[test]
fn test_every_code_the_runtime_names_is_a_registered_runtime_code() {
    // The runtime is a separate crate and cannot reach the registry, so it
    // writes its codes as text. This is what keeps that text honest: a typo, or
    // a code retired on the compiler side, fails here rather than reaching a
    // reader as a diagnostic naming nothing.
    let mut seen = 0;
    for (path, text) in runtime_sources() {
        // A code starts a word: `ITIMER_PROF` holds the letters and names none.
        let starts_a_word = |at: usize| {
            text[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
        };
        for start in text
            .match_indices("MER_")
            .map(|(at, _)| at)
            .filter(|&at| starts_a_word(at))
        {
            let name: String = text[start..]
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                .collect();
            let code = DiagnosticCode::from_str(&name)
                .unwrap_or_else(|_| panic!("{} names {}, which is not registered", path, name));
            assert_eq!(
                code.area(),
                "RT",
                "{} names {}, which is not a runtime code",
                path,
                name
            );
            seen += 1;
        }
    }
    assert!(seen > 0, "no runtime code was found to check");
}

#[test]
fn test_a_double_free_the_heap_guard_catches_is_reported_as_heap_corruption() {
    // With the guard on, it sees the second release before the runtime's own
    // check does and ends the program with its detailed report. The fault is
    // the same one, so the envelope has to name the same code either way.
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(
        file,
        "use system.testing\n\nfn main()\n    simulate_double_free()\n"
    )
    .expect("the source is written");
    let path = file.path().to_str().expect("the path is UTF-8");

    let output = hook_checked_output(
        miri_cmd()
            .env("MIRI_HEAP_GUARD", "1")
            .arg("run")
            .arg(path)
            .arg("--format")
            .arg("json"),
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let envelope: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout));

    assert_eq!(
        envelope["ok"], false,
        "the guarded run reports ok true: {}",
        stdout
    );
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_015",
        "the guard's double free is not reported as heap corruption: {}",
        stdout
    );
    assert!(
        envelope["stderrTail"]
            .as_str()
            .is_some_and(|tail| tail.contains("MIRI_HEAP_GUARD: double-free detected")),
        "the guard's own report is missing: {}",
        stdout
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a fault the guard catches should exit like any trap: {}",
        stdout
    );
}

#[test]
fn test_a_shared_receiver_is_reported_under_the_heap_guard_without_a_double_free() {
    // The check reads the count and stops the program before any release, so
    // the guard has nothing of its own to report: the envelope names the
    // receiver, never heap corruption.
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{}", SHARED_RECEIVER).expect("the source is written");
    let path = file.path().to_str().expect("the path is UTF-8");

    let output = hook_checked_output(
        miri_cmd()
            .env("MIRI_HEAP_GUARD", "1")
            .arg("run")
            .arg(path)
            .arg("--format")
            .arg("json"),
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let envelope: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout));

    assert_eq!(
        envelope["ok"], false,
        "the guarded run reports ok true: {}",
        stdout
    );
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_017",
        "the shared receiver is not reported as such: {}",
        stdout
    );
    assert!(
        !stdout.contains("double-free detected"),
        "the check released what it only reads: {}",
        stdout
    );
    assert_eq!(output.status.code(), Some(1), "{}", stdout);
}

const USE_AFTER_FREE: &str = "use system.testing\n\nfn main()\n    simulate_use_after_free()\n";

/// Runs `source` with `--format json`, the heap guard on when `guarded` and
/// off otherwise, whatever the suite runs under, and returns the envelope
/// with the process's exit status.
fn run_envelope(source: &str, guarded: bool) -> (serde_json::Value, Option<i32>, String) {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{}", source).expect("the source is written");
    let path = file.path().to_str().expect("the path is UTF-8");
    let mut command = miri_cmd();
    if guarded {
        command.env("MIRI_HEAP_GUARD", "1");
    } else {
        command.env_remove("MIRI_HEAP_GUARD");
    }
    let output = hook_checked_output(command.arg("run").arg(path).arg("--format").arg("json"));
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let envelope: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout));
    (envelope, output.status.code(), stdout)
}

#[test]
fn test_a_block_the_heap_guard_finds_used_after_release_is_reported_as_use_after_free() {
    // The guard's entry check used to write its report and exit 99, the leak
    // observer's status, with no code: the envelope then read the fault as a
    // successful run.
    let (envelope, status, stdout) = run_envelope(USE_AFTER_FREE, true);
    assert_eq!(
        envelope["ok"], false,
        "the guarded run reports ok true: {}",
        stdout
    );
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_018",
        "the use after free carries no code of its own: {}",
        stdout
    );
    assert!(
        envelope["stderrTail"]
            .as_str()
            .is_some_and(|tail| tail.contains("MIRI_HEAP_GUARD: use-after-free detected")),
        "the guard's own report is missing: {}",
        stdout
    );
    assert_eq!(
        status,
        Some(1),
        "a fault the guard catches should exit like any trap: {}",
        stdout
    );
}

const SHARED_HOOKED_BLOCK: &str =
    "use system.testing\n\nfn main()\n    simulate_shared_hooked_block()\n";

#[test]
fn test_a_hooked_block_given_a_second_holder_is_reported_as_shared() {
    let (envelope, status, stdout) = run_envelope(SHARED_HOOKED_BLOCK, false);
    assert_eq!(envelope["ok"], false, "{}", stdout);
    assert_eq!(
        envelope["diagnostics"][0]["code"], "MER_RT_021",
        "the shared hooked block carries no code of its own: {}",
        stdout
    );
    assert!(
        envelope["stderrTail"]
            .as_str()
            .is_some_and(|tail| tail.contains("gained a second holder")),
        "the check's own report is missing: {}",
        stdout
    );
    assert_eq!(status, Some(1), "{}", stdout);
}

#[test]
fn test_without_the_heap_guard_the_use_after_free_helper_reads_nothing() {
    let (envelope, status, stdout) = run_envelope(USE_AFTER_FREE, false);
    assert_eq!(envelope["ok"], true, "{}", stdout);
    assert_eq!(status, Some(0), "{}", stdout);
}
