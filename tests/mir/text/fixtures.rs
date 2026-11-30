// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The MIR text fixtures under `tests/mir/fixtures/`: each file holds bodies
//! in the text form after a header naming what to run on them and what to
//! expect.
//!
//! ```text
//! // run: verify             the ownership verifier, on each body
//! // run: elaborate_drops    drop elaboration, on each body
//! // expect: clean           nothing found
//! // expect: <text>          a finding, or the printed result, contains <text>
//! ```
//!
//! A fixture's bodies answer layout questions from empty program tables, so a
//! fixture holds no class or struct of its own.

use std::path::{Path, PathBuf};

use super::runtime;
use miri::mir::drop_elaboration::elaborate_drops;
use miri::mir::facts::OwnershipFacts;
use miri::mir::text::{parse_program, print_program, ProgramTables};
use miri::mir::verify::verify_body;

/// What a fixture runs and expects.
struct Header {
    run: String,
    expect: String,
}

/// The header lines `// key: value` of `text`.
fn header(text: &str, path: &Path) -> Header {
    let field = |key: &str| {
        (text.lines())
            .find_map(|line| line.strip_prefix(&format!("// {key}: ")))
            .map(str::trim)
            .map(str::to_string)
            .unwrap_or_else(|| panic!("{} names its `{key}`", path.display()))
    };
    Header {
        run: field("run"),
        expect: field("expect"),
    }
}

/// What running `run` on the bodies of `text` produced: the findings, or
/// the printed result.
fn outcome(run: &str, text: &str, path: &Path) -> String {
    let tables = ProgramTables {
        rc_classifier: Default::default(),
        resource_types: Default::default(),
    };
    let mut bodies =
        parse_program(text, &runtime, &tables).unwrap_or_else(|e| panic!("{}:{e}", path.display()));
    match run {
        "verify" => (bodies.iter())
            .flat_map(|(_, body)| verify_body(body, &OwnershipFacts::default()))
            .map(|violation| violation.message)
            .collect::<Vec<_>>()
            .join("\n"),
        "elaborate_drops" => {
            for (name, body) in &mut bodies {
                elaborate_drops(body).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            print_program(&bodies).expect("the result prints")
        }
        other => panic!("{}: no fixture runs `{other}`", path.display()),
    }
}

fn fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mir/fixtures");
    let mut paths: Vec<PathBuf> = (std::fs::read_dir(&dir).expect("the fixtures directory"))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "mir"))
        .collect();
    paths.sort();
    paths
}

#[test]
fn every_fixture_gives_what_it_expects() {
    let paths = fixtures();
    assert!(paths.len() >= 3, "the fixtures are found: {paths:?}");
    for path in paths {
        let text = std::fs::read_to_string(&path).expect("the fixture reads");
        let Header { run, expect } = header(&text, &path);
        let got = outcome(&run, &text, &path);
        match expect.as_str() {
            "clean" => assert!(
                got.is_empty(),
                "{}: expected clean, got:\n{got}",
                path.display()
            ),
            wanted => assert!(
                got.contains(wanted),
                "{}: expected `{wanted}`, got:\n{got}",
                path.display()
            ),
        }
    }
}

#[test]
fn a_malformed_fixture_is_an_error_at_its_line_and_column() {
    let tables = ProgramTables {
        rc_classifier: Default::default(),
        resource_types: Default::default(),
    };
    let text = "// header\nbody \"f\" cpu args 0 {\n  let _0: int\n  bb0: {\n    return\n  }\n";
    let error = parse_program(text, &runtime, &tables).expect_err("an unclosed body");
    assert_eq!(error.line, 7, "{error}");
}
