// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The MIR text fixtures under `tests/mir/fixtures/`: each file holds bodies
//! in the text form after a header naming what to run on them and what to
//! expect.
//!
//! ```text
//! // run: verify             the ownership verifier, on each body
//! // run: elaborate_drops    drop elaboration, on each body
//! // run: interpret          the reference interpreter, from the body `main`:
//! //                           the value it returns, or `trap: <where and why>`
//! // expect: clean           nothing found
//! // expect: <text>          a finding, or the printed result, contains <text>
//! ```
//!
//! A fixture's bodies answer layout and reference-counting questions from the
//! tables the type checker builds for the types the fixture declares, written
//! in Miri between `// declare {` and `// }`, each line after its `// `:
//!
//! ```text
//! // declare {
//! // class Token
//! //     var id int
//! //     fn drop(self)
//! //         return
//! // }
//! ```
//!
//! A fixture declaring nothing answers from empty tables.

use std::path::{Path, PathBuf};

use super::{bodies, runtime};
use miri::mir::drop_elaboration::elaborate_drops;
use miri::mir::facts::OwnershipFacts;
use miri::mir::interpret::Machine;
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

/// The Miri source a fixture declares its types in, between `// declare {`
/// and `// }`; `None` when it declares none.
fn declarations(text: &str) -> Option<String> {
    let mut lines = text
        .lines()
        .skip_while(|line| line.trim() != "// declare {");
    lines.next()?;
    let source: Vec<&str> = lines
        .take_while(|line| line.trim() != "// }")
        .map(|line| line.strip_prefix("// ").unwrap_or(""))
        .collect();
    Some(source.join("\n"))
}

/// The tables the type checker builds for the types `text` declares.
fn tables_of(text: &str) -> ProgramTables {
    let Some(declared) = declarations(text) else {
        return ProgramTables {
            rc_classifier: Default::default(),
            resource_types: Default::default(),
        };
    };
    let program = format!("{declared}\n\nfn main()\n    return\n");
    let body = bodies(&program)
        .into_iter()
        .next()
        .expect("the declarations lower");
    ProgramTables {
        rc_classifier: body.rc_classifier,
        resource_types: body.resource_types,
    }
}

/// What running `run` on the bodies of `text` produced: the findings, or
/// the printed result.
fn outcome(run: &str, text: &str, path: &Path) -> String {
    let tables = tables_of(text);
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
        "interpret" => {
            let mut machine = Machine::new(&bodies, 100_000);
            match machine.run("main", Vec::new()) {
                Ok(value) => format!("{value:?}"),
                Err(trap) => format!("trap: {trap}"),
            }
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
