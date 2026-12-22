// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every example program the website's guides show compiles.
//!
//! The guides include their programs from `_includes/examples/*.mi` in the
//! sibling `../miri-lang.org` checkout, and nothing else checks them, so a
//! change to the language could leave a page showing code the compiler
//! refuses. This test type-checks each one with the compiler under test. It
//! skips with a log line when that checkout is absent, so a green suite on a
//! machine without it proves nothing about the website.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Examples that import modules the page shows beside them, which a single
/// file cannot hold; each is a fragment of a multi-file program.
const MULTI_FILE_FRAGMENTS: [&str; 3] = [
    "docs-modules.mi",
    "docs-multi-file.mi",
    "docs-visibility.mi",
];

fn website_examples() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("miri-lang.org")
        .join("_includes")
        .join("examples");
    dir.is_dir().then_some(dir)
}

/// The refusal `miri check` reports for `program`, or `None` when it passes.
fn refusal(program: &Path) -> Option<String> {
    let output = Command::new(assert_cmd::cargo_bin!("miri"))
        .arg("check")
        .arg(program)
        .env("NO_COLOR", "1")
        .output()
        .expect("run miri check");
    (!output.status.success()).then(|| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn test_every_example_the_website_shows_compiles() {
    let Some(dir) = website_examples() else {
        eprintln!("skipping: ../miri-lang.org is not checked out next to this repository");
        return;
    };
    let mut programs: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("read the website's examples")
        .map(|entry| entry.expect("an example entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "mi"))
        .collect();
    programs.sort();
    assert!(
        !programs.is_empty(),
        "no example programs in {}",
        dir.display()
    );
    let refused: Vec<String> = programs
        .iter()
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            !MULTI_FILE_FRAGMENTS.contains(&name)
        })
        .filter_map(|path| refusal(path).map(|report| format!("{}:\n{report}", path.display())))
        .collect();
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

#[test]
fn test_every_multi_file_fragment_is_still_on_the_website() {
    // A fragment removed from the website must leave this list too, or the
    // list would excuse a file that no longer needs excusing.
    let Some(dir) = website_examples() else {
        eprintln!("skipping: ../miri-lang.org is not checked out next to this repository");
        return;
    };
    for fragment in MULTI_FILE_FRAGMENTS {
        assert!(
            dir.join(fragment).is_file(),
            "{fragment} is gone from the website"
        );
    }
}
