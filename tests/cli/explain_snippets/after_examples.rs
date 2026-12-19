// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Proves that the `After` example on each diagnostic's page is a program the
//! compiler accepts.
//!
//! The `After` is the repair a reader copies. One that the compiler refuses
//! teaches a spelling that does not work, and nothing else notices: the
//! `Before` gate only asks whether the broken program reports its code. So
//! every `After` written as a `miri` block is handed to the compiler here and
//! must report no error and never its own page's code. A page verified through
//! `miri run` has its `After` run, since the repair has to get past the fault
//! the `Before` hit; every other page has its `After` checked.

use super::{
    report_of, section_example, spread_over_workers, verified_on_host, Diagnostic, Surface,
    VERIFIED_BY_RUN_ON_GPU,
};
use miri::diagnostics::DiagnosticCode;

/// Codes whose `After` example cannot stand alone as one source file, each
/// with the reason. An entry leaves the list once its example compiles; the
/// test below fails until it does.
const AFTER_NOT_STANDALONE: &[(&str, &str)] = &[
    (
        "MER_IMP_001",
        "spans three files, each marked `// file:`; an example handed to the compiler is a single file",
    ),
    (
        "MER_OWN_002",
        "illustrates a linear type parameter, which no source spelling produces, so the repair cannot be written as source either",
    ),
];

/// One page's `After` example: its code, the command it goes to, and what
/// that command reported.
type AfterExample = (&'static str, Surface, Result<Vec<Diagnostic>, String>);

/// Read the `After` example out of a code's documentation.
fn after_example(code: DiagnosticCode) -> Option<String> {
    section_example(code, "## After")
}

/// The command an `After` goes to on this host: a run when its `Before` is
/// verified by a run, so the repair is proven to get past the fault; `check`
/// for every other page, since the commands that inspect or edit source
/// (`view`, `patch`, `fix`, `test`, `profile`) have no verdict on the program.
fn after_surface(wire: &str) -> Surface {
    match verified_on_host().find(|(gated, _)| *gated == wire) {
        Some((_, surface @ (Surface::Run | Surface::GuardedRun))) => surface,
        Some((_, Surface::Check | Surface::Command(..) | Surface::Fix(_))) | None => Surface::Check,
    }
}

/// Every live code with an `After` example to hand to the compiler.
fn standalone_afters() -> Vec<(&'static str, String)> {
    DiagnosticCode::all()
        .iter()
        .filter(|code| !code.is_reserved())
        .filter(|code| {
            !AFTER_NOT_STANDALONE
                .iter()
                .any(|(excused, _)| *excused == code.as_str())
        })
        .filter_map(|code| after_example(*code).map(|example| (code.as_str(), example)))
        .collect()
}

/// Hand one `After` example to `surface` and read what it reports.
fn reported_after(wire: &'static str, example: &str, surface: Surface) -> AfterExample {
    let slot = format!("{}-after", wire);
    (wire, surface, report_of(example, &slot, surface))
}

/// What is wrong with one `After`: a run that printed no envelope, any error,
/// or a diagnostic carrying the code its page documents.
fn after_failures(
    wire: &str,
    surface: Surface,
    reported: &Result<Vec<Diagnostic>, String>,
) -> Vec<String> {
    let reported = match reported {
        Ok(found) => found,
        Err(run) => return vec![format!("{}: its After example: {}", wire, run)],
    };
    let refused: Vec<String> = reported
        .iter()
        .filter(|d| d.is_error || d.code.as_deref() == Some(wire))
        .map(|d| {
            format!(
                "{} {}",
                d.code.as_deref().unwrap_or("(no code)"),
                d.message.as_deref().unwrap_or("(no message)")
            )
        })
        .collect();
    if refused.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "{}: `miri {}` on its After example must report no error and not its own code; it reported {:?}",
        wire,
        surface.command(),
        refused
    )]
}

#[test]
fn every_after_example_compiles_without_its_code() {
    let afters = standalone_afters();
    let reported = spread_over_workers(&afters, |(wire, example)| {
        reported_after(wire, example, after_surface(wire))
    });
    let failures: Vec<String> = reported
        .iter()
        .flat_map(|(wire, surface, report)| after_failures(wire, *surface, report))
        .collect();
    super::assert_no_failures("After examples are refused", failures);
}

/// A page whose `Before` only a GPU can refuse has its `After` run on one, so
/// the repair is proven to launch.
#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn gpu_after_examples_run_on_the_device() {
    let failures: Vec<String> = VERIFIED_BY_RUN_ON_GPU
        .iter()
        .flat_map(|wire| {
            let code = wire.parse::<DiagnosticCode>().ok();
            let Some(example) = code.and_then(after_example) else {
                return vec![format!("{} has no After example to run", wire)];
            };
            let (_, surface, report) = reported_after(wire, &example, Surface::Run);
            after_failures(wire, surface, &report)
        })
        .collect();
    super::assert_no_failures("GPU After examples failed", failures);
}

/// An excused `After` must still be one that cannot compile as a single file,
/// so the excuse cannot outlive its reason: an example that has become valid
/// joins the gate above.
#[test]
fn excused_after_examples_still_cannot_stand_alone() {
    for (wire, reason) in AFTER_NOT_STANDALONE {
        assert!(
            reason.len() > 20,
            "{} is excused without a real reason",
            wire
        );
        let code = wire
            .parse::<DiagnosticCode>()
            .unwrap_or_else(|_| panic!("{} is not a registered code", wire));
        let example =
            after_example(code).unwrap_or_else(|| panic!("{} has no After example", wire));
        if example.contains("// file:") {
            continue;
        }
        let reported = report_of(&example, &format!("{}-after", wire), Surface::Check)
            .unwrap_or_else(|run| panic!("{}: {}", wire, run));
        assert!(
            reported.iter().any(|d| d.is_error),
            "{} is excused from the After gate, but its After example now compiles; \
             remove it from AFTER_NOT_STANDALONE",
            wire
        );
    }
}
