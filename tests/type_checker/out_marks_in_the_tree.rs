// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every call the repository ships spells `out` where its callee declares it,
//! and nowhere else: each `.mi` file and each `miri` block of a document is
//! judged by the checker.

use miri::error::compiler::CompilerError;
use miri::pipeline::Pipeline;
use std::fs;
use std::path::{Path, PathBuf};

const MARK_CODES: [&str; 2] = ["MER_TYP_108", "MER_TYP_109"];

/// What the repository ships programs in.
const ROOTS: &[&str] = &[
    "README.md",
    "SPEC.md",
    "bench",
    "conformance",
    "docs",
    "evals",
    "examples",
    "skills",
    "src/stdlib",
    "tests",
];

/// Fewest programs the walk may find, so a root that moves fails here rather
/// than leaving its programs unread.
const FEWEST_PROGRAMS: usize = 700;

/// A program and the name a failure gives it.
struct Shipped {
    name: String,
    directory: PathBuf,
    source: String,
}

/// The code of each refusal of `source` that is about a mark.
fn mark_refusals(source: &str, directory: &Path) -> Vec<String> {
    let pipeline = Pipeline::new().with_source_dir(directory.to_path_buf());
    let errors = match pipeline.frontend(source) {
        Err(CompilerError::TypeErrors { errors, .. }) => errors,
        Ok(_) | Err(_) => return Vec::new(),
    };
    (errors.iter())
        .filter(|error| MARK_CODES.contains(&error.kind.properties().code.as_str()))
        .map(|error| error.to_string())
        .collect()
}

/// Whether the program `name` is there to show a refusal of a mark.
fn shows_a_refusal(name: &str) -> bool {
    let is_fixture = name.contains("conformance/agent/fail/");
    let is_page = name.contains("docs/diagnostics/");
    (is_fixture || is_page) && MARK_CODES.iter().any(|code| name.contains(code))
}

/// The `miri` blocks of the document `text`, each with the line it opens on.
fn miri_blocks(text: &str) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (at, line) in text.lines().enumerate() {
        match &mut open {
            Some(_) if line.trim_start().starts_with("```") => blocks.extend(open.take()),
            Some((_, source)) => {
                source.push_str(line);
                source.push('\n');
            }
            None if line.trim_start().starts_with("```miri") => {
                open = Some((at + 1, String::new()))
            }
            None => {}
        }
    }
    blocks
}

/// Adds every program at or under `path` to `found`.
fn collect(path: &Path, found: &mut Vec<Shipped>) {
    if path.is_dir() {
        let entries = fs::read_dir(path).expect("a shipped directory is readable");
        for entry in entries {
            collect(&entry.expect("a directory entry is readable").path(), found);
        }
        return;
    }
    let extension = path.extension().and_then(|extension| extension.to_str());
    if !matches!(extension, Some("mi" | "md")) {
        return;
    }
    let text = fs::read_to_string(path).expect("a shipped file is text");
    let name = path.display().to_string();
    let directory = path.parent().map(Path::to_path_buf).unwrap_or_default();
    if extension == Some("mi") {
        found.push(Shipped {
            name,
            directory,
            source: text,
        });
        return;
    }
    found.extend(
        miri_blocks(&text)
            .into_iter()
            .map(|(line, source)| Shipped {
                name: format!("{name}:{line}"),
                directory: directory.clone(),
                source,
            }),
    );
}

/// The refusals of the programs of `part`, each after the program's name.
fn judged(part: &[&Shipped]) -> Vec<String> {
    (part.iter())
        .flat_map(|program| {
            (mark_refusals(&program.source, &program.directory).into_iter())
                .map(move |refusal| format!("{}: {refusal}", program.name))
        })
        .collect()
}

#[test]
fn every_shipped_call_spells_out_where_its_callee_declares_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut shipped = Vec::new();
    for name in ROOTS {
        collect(&root.join(name), &mut shipped);
    }
    assert!(
        shipped.len() >= FEWEST_PROGRAMS,
        "the walk found only {} programs",
        shipped.len()
    );
    let programs: Vec<&Shipped> = (shipped.iter())
        .filter(|program| !shows_a_refusal(&program.name))
        .collect();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(4));
    let chunk = programs.len().div_ceil(workers).max(1);
    let refused: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = (programs.chunks(chunk))
            .map(|part| scope.spawn(move || judged(part)))
            .collect();
        (handles.into_iter())
            .flat_map(|handle| handle.join().expect("a worker finishes"))
            .collect()
    });
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// The audit sees what it looks for: each fixture of the two refusals is one.
#[test]
fn the_audit_refuses_the_programs_that_get_a_mark_wrong() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance/agent/fail");
    for code in MARK_CODES {
        let source = fs::read_to_string(fixtures.join(format!("{code}.mi")))
            .expect("each refusal has a fixture");
        assert_eq!(mark_refusals(&source, &fixtures).len(), 1, "{code}");
    }
}
