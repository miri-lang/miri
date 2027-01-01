// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The MIR text fixtures under `tests/mir/fixtures/`: each file holds bodies
//! in the text form after a header naming what to run on them and what to
//! expect.
//!
//! ```text
//! // run: verify             the ownership verifier, on each body
//! // run: verify_proofs      the verifiers re-deriving each check a pass
//! //                           proved can never fail, on each body: an index
//! //                           in bounds, a device operation that fits
//! // run: elaborate_drops    drop elaboration, on each body
//! // run: interpret          the reference interpreter, from the body `main`:
//! //                           the value it returns, or `trap: <where and why>`
//! // expect: clean             the run finds nothing and the pass refuses nothing
//! // expect: finding: <text>   a verifier finding, or a pass's refusal, exactly
//! // expect: trap: <text>      the interpreter's trap, exactly
//! // expect: value: <literal>  the interpreter's result, as the text form writes
//! //                           the literal of a constant: `i64 42`, `bool true`
//! ```
//!
//! A run giving several findings names each on an `// expect:` line of its
//! own, in the order they are found. Drop elaboration is judged by what the
//! verifier finds once reference counting has placed a release at each end
//! the pass left: an end it failed to guard is a release too many.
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
//! A fixture declaring nothing answers from empty tables. One whose header
//! says `// aggregates: inline` answers as a program holding its structs,
//! tuples and optionals with counted members as their own bytes.

use std::path::{Path, PathBuf};

use super::{bodies, runtime};
use miri::ast::literal::{FloatLiteral, IntegerLiteral, Literal};
use miri::mir::drop_elaboration::elaborate_drops;
use miri::mir::facts::OwnershipFacts;
use miri::mir::interpret::{Machine, Value};
use miri::mir::optimization::insert_rc;
use miri::mir::rc::RcClassifier;
use miri::mir::text::{parse_program, print_literal, ProgramTables};
use miri::mir::verify::{
    verify_body, verify_in_bounds, verify_kernel_fitting, verify_retained_copies,
};
use miri::mir::Body;
use miri::type_checker::value_class::CountedAggregates;
use std::rc::Rc;

/// What a fixture runs and expects.
struct Header {
    run: String,
    expect: Vec<String>,
}

/// The header lines `// key: value` of `text`: one `run`, and one `expect`
/// line or more.
fn header(text: &str, path: &Path) -> Header {
    let values = |key: &str| -> Vec<String> {
        let prefix = format!("// {key}: ");
        (text.lines())
            .filter_map(|line| line.strip_prefix(&prefix))
            .map(|value| value.trim().to_string())
            .collect()
    };
    let mut run = values("run");
    assert_eq!(run.len(), 1, "{} names one `run`", path.display());
    let expect = values("expect");
    assert!(!expect.is_empty(), "{} names its `expect`", path.display());
    Header {
        run: run.remove(0),
        expect,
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
    let is_inline = text.lines().any(|line| line == "// aggregates: inline");
    let aggregates = if is_inline {
        CountedAggregates::Inline
    } else {
        CountedAggregates::SHIPPED
    };
    let Some(declared) = declarations(text) else {
        return ProgramTables {
            rc_classifier: RcClassifier::new(Default::default(), aggregates),
            resource_types: Default::default(),
        };
    };
    let program = format!("{declared}\n\nfn main()\n    return\n");
    let body = bodies(&program)
        .into_iter()
        .next()
        .expect("the declarations lower");
    ProgramTables {
        rc_classifier: RcClassifier::new(
            Rc::new(body.rc_classifier.definitions().clone()),
            aggregates,
        ),
        resource_types: body.resource_types,
    }
}

/// What the verifier finds in each of `bodies`, each as `finding: <text>`.
fn findings(bodies: &[(String, Body)]) -> Vec<String> {
    (bodies.iter())
        .flat_map(|(_, body)| {
            let mut found = verify_body(body, &OwnershipFacts::default());
            found.extend(verify_retained_copies(body));
            found
        })
        .map(|violation| format!("finding: {}", violation.message))
        .collect()
}

/// What the verifiers of proven checks find in each of `bodies`, each as
/// `finding: <text>`.
fn proof_findings(bodies: &[(String, Body)]) -> Vec<String> {
    (bodies.iter())
        .flat_map(|(_, body)| {
            let mut found = verify_in_bounds(body);
            found.extend(verify_kernel_fitting(body));
            found
        })
        .map(|violation| format!("finding: {}", violation.message))
        .collect()
}

/// What the verifier finds once drop elaboration and then reference
/// counting have run on each of `bodies`; a body either pass refuses is a
/// finding naming it.
fn elaborated_findings(mut bodies: Vec<(String, Body)>) -> Vec<String> {
    for (name, body) in &mut bodies {
        let elaborated =
            elaborate_drops(body).and_then(|()| insert_rc(body, &mut OwnershipFacts::default()));
        if let Err(refusal) = elaborated {
            return vec![format!("finding: {name}: {refusal}")];
        }
    }
    findings(&bodies)
}

/// The result of a run of `main`, `value: <literal>`, or its trap.
fn interpreted(bodies: &[(String, Body)], path: &Path) -> Vec<String> {
    let mut machine = Machine::new(bodies, 100_000);
    let outcome = match machine.run("main", Vec::new()) {
        Ok(value) => {
            let literal = literal_of(&value)
                .unwrap_or_else(|| panic!("{}: {value:?} has no literal", path.display()));
            let printed = print_literal(&literal).expect("a scalar literal prints");
            format!("value: {printed}")
        }
        Err(trap) => format!("trap: {trap}"),
    };
    vec![outcome]
}

/// The literal of a constant holding `value`; `None` for a value no
/// constant holds, an address or the unit.
fn literal_of(value: &Value) -> Option<Literal> {
    match *value {
        Value::Int { bits, width } => integer_literal(bits, width.bits, width.signed),
        Value::F32(float) => Some(Literal::Float(FloatLiteral::F32(float.to_bits()))),
        Value::F64(float) => Some(Literal::Float(FloatLiteral::F64(float.to_bits()))),
        Value::Bool(truth) => Some(Literal::Boolean(truth)),
        Value::Unit | Value::Addr(_) => None,
    }
}

/// The integer literal of `bits` at a width of `width` bits, signed or not.
fn integer_literal(bits: u128, width: u32, signed: bool) -> Option<Literal> {
    let sign_extended = if signed && width < 128 && bits >> (width - 1) & 1 == 1 {
        (bits | (u128::MAX << width)) as i128
    } else {
        bits as i128
    };
    let integer = match (width, signed) {
        (8, true) => IntegerLiteral::I8(i8::try_from(sign_extended).ok()?),
        (16, true) => IntegerLiteral::I16(i16::try_from(sign_extended).ok()?),
        (32, true) => IntegerLiteral::I32(i32::try_from(sign_extended).ok()?),
        (64, true) => IntegerLiteral::I64(i64::try_from(sign_extended).ok()?),
        (128, true) => IntegerLiteral::I128(sign_extended),
        (8, false) => IntegerLiteral::U8(u8::try_from(bits).ok()?),
        (16, false) => IntegerLiteral::U16(u16::try_from(bits).ok()?),
        (32, false) => IntegerLiteral::U32(u32::try_from(bits).ok()?),
        (64, false) => IntegerLiteral::U64(u64::try_from(bits).ok()?),
        (128, false) => IntegerLiteral::U128(bits),
        _ => return None,
    };
    Some(Literal::Integer(integer))
}

/// What running `run` on the bodies of `text` gave, one line per outcome;
/// none when the run finds nothing.
fn outcome(run: &str, text: &str, path: &Path) -> Vec<String> {
    let tables = tables_of(text);
    let bodies =
        parse_program(text, &runtime, &tables).unwrap_or_else(|e| panic!("{}:{e}", path.display()));
    match run {
        "verify" => findings(&bodies),
        "verify_proofs" => proof_findings(&bodies),
        "elaborate_drops" => elaborated_findings(bodies),
        "interpret" => interpreted(&bodies, path),
        other => panic!("{}: no fixture runs `{other}`", path.display()),
    }
}

/// Whether `line` is one of the expectation kinds a fixture may name.
fn is_expectation(line: &str) -> bool {
    line == "clean"
        || ["finding: ", "trap: ", "value: "]
            .iter()
            .any(|kind| line.starts_with(kind))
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
        if let Some(unknown) = expect.iter().find(|line| !is_expectation(line)) {
            panic!(
                "{}: `{unknown}` is no expectation: `clean`, `finding: `, `trap: ` or `value: `",
                path.display()
            );
        }
        assert!(
            expect.len() == 1 || !expect.iter().any(|line| line == "clean"),
            "{}: `clean` stands alone",
            path.display()
        );
        let got = outcome(&run, &text, &path);
        let wanted: Vec<String> = expect.into_iter().filter(|line| line != "clean").collect();
        assert_eq!(got, wanted, "{}", path.display());
    }
}

#[test]
fn a_malformed_fixture_is_an_error_at_its_line_and_column() {
    let tables = ProgramTables {
        rc_classifier: RcClassifier::new(Default::default(), CountedAggregates::SHIPPED),
        resource_types: Default::default(),
    };
    let text = "// header\nbody \"f\" cpu args 0 {\n  let _0: int\n  bb0: {\n    return\n  }\n";
    let error = parse_program(text, &runtime, &tables).expect_err("an unclosed body");
    assert_eq!((error.line, error.column), (7, 1), "{error}");
}
