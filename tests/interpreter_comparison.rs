// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every program the suite runs compiled, run again in the reference
//! interpreter, and the two runs compared.
//!
//! The comparison is `miri difftest`'s ([`miri::cli::difftest`]): both engines
//! run the same MIR, so a program that prints or stops differently in the two
//! is a defect in one of them. The compiled run is the one the test makes
//! anyway, so a comparison costs one interpreted run and no second build.
//!
//! `MIRI_DIFFTEST=1` in the test process's environment turns it on, as CI
//! does; unset, the suite runs compiled programs alone. A test whose program
//! the engines do not agree on fails, unless [`pending::PENDING`] lists it
//! with what the comparison reports. A listed program that comes to agree, or
//! to differ in another way, fails too, and names the entry to remove.
//!
//! Four kinds of program are not compared: one the compiler refuses, which
//! neither engine runs; a probe of the machine's GPU ([`probing`]); one asked
//! for the JSON envelope, which the interpreter does not write (a conformance
//! fixture is compared by what its envelope holds, [`compare_fixture`]); and an
//! executable run without `miri run`.

pub mod pending;

use assert_cmd::Command;
use miri::cli::difftest::{describe, judge, Run, Verdict};
use pending::{Reason, PENDING, TOO_SLOW};
use regex::bytes::Regex;
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Output;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long an interpreted run may take.
const LIMIT: Duration = Duration::from_secs(120);

/// How long the interpreted run of a program listed as [`TOO_SLOW`] may take
/// before it is stopped. The programs listed take many times as long, so one
/// that ends inside it no longer belongs on the list.
const SLOW_LIMIT: Duration = Duration::from_secs(2);

thread_local! {
    /// How many programs the test on this thread has compared.
    static COMPARED: Cell<usize> = const { Cell::new(0) };
    /// The name [`naming`] gives the programs this thread runs.
    static NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Whether the program this thread runs is a question [`probing`] asks.
    static PROBES: Cell<bool> = const { Cell::new(false) };
}

/// Whether the suite compares the engines.
fn is_on() -> bool {
    std::env::var("MIRI_DIFFTEST").is_ok_and(|value| value == "1")
}

/// Runs `work` with the program it runs compared under `name`, for a harness
/// that runs its programs off the test's own thread, whose name is otherwise
/// what names them.
pub fn naming<R>(name: &str, work: impl FnOnce() -> R) -> R {
    let outer = NAME.replace(Some(name.to_string()));
    let result = work();
    NAME.set(outer);
    result
}

/// Runs `work`, whose program asks what this machine can do, without comparing
/// it. Such a program runs once for the whole binary, in whichever test asks
/// first, so no test's name could stand for it.
pub(crate) fn probing<R>(work: impl FnOnce() -> R) -> R {
    PROBES.set(true);
    let result = work();
    PROBES.set(false);
    result
}

/// Compares `compiled`, the output of the command `program`, with the same
/// program's interpreted run, and fails the test when the two do not agree
/// and the list does not say so.
pub(crate) fn compare_program(program: &Command, compiled: &Output) {
    let asks_for_envelope = program.get_args().any(|argument| argument == "--format");
    if !is_on() || asks_for_envelope || PROBES.get() {
        return;
    }
    let compiled = Run::from(compiled.clone());
    if compiled.was_refused() {
        return;
    }
    if let Some(interpreted) = interpreted_command(program) {
        if let Err(why) = settle(&next_key(), compiled, interpreted) {
            panic!("{why}");
        }
    }
}

/// Compares the conformance fixture at `fixture`, which the command `program`
/// ran to the end and which printed `stdout`, with its interpreted run: why
/// the fixture fails, when it does.
pub fn compare_fixture(program: &Command, fixture: &Path, stdout: &str) -> Result<(), String> {
    if !is_on() {
        return Ok(());
    }
    let compiled = Run {
        stdout: stdout.as_bytes().to_vec(),
        stderr: String::new(),
        code: Some(0),
    };
    let key = (fixture.strip_prefix(env!("CARGO_MANIFEST_DIR"))).unwrap_or(fixture);
    match interpreted_command(program) {
        Some(interpreted) => settle(&key.to_string_lossy(), compiled, interpreted),
        None => Ok(()),
    }
}

/// The key of the next program this thread compares: the name given by
/// [`naming`], else the test and the program's number in it, from 1.
fn next_key() -> String {
    if let Some(name) = NAME.with_borrow(Clone::clone) {
        return name;
    }
    let thread = std::thread::current();
    let Some(test) = thread.name() else {
        panic!(
            "a program run off its test's thread has no name to compare it under: \
             run it inside `interpreter_comparison::naming`"
        );
    };
    COMPARED.set(COMPARED.get() + 1);
    format!("{test}#{}", COMPARED.get())
}

/// Why `key` is listed, if it is: by its own entry, or by its test's, which
/// covers every program the test runs.
fn listed(key: &str) -> Option<&'static Reason> {
    let test = key.split('#').next().unwrap_or(key);
    (PENDING.iter())
        .find(|(entry, _)| *entry == key || *entry == test)
        .map(|(_, reason)| *reason)
}

/// Runs `interpreted` and holds its comparison with `compiled` to the list.
fn settle(key: &str, compiled: Run, mut interpreted: Command) -> Result<(), String> {
    let reason = listed(key);
    let limit = match reason {
        Some(reason) if reason == TOO_SLOW => SLOW_LIMIT,
        Some(_) | None => LIMIT,
    };
    let verdict = judge(without_clock_readings(compiled), || {
        let started = Instant::now();
        let output = (interpreted.timeout(limit).output()).map_err(|why| why.to_string())?;
        if output.status.code().is_none() && started.elapsed() >= limit {
            return Err(format!("{} {}s", TOO_SLOW.shows, limit.as_secs()));
        }
        Ok(without_clock_readings(Run::from(output)))
    });
    hold_to_list(key, &verdict, reason)
}

/// `run` with each time it printed in nanoseconds blanked: a program that times
/// itself prints another number on every run, whatever engine runs it.
pub(crate) fn without_clock_readings(run: Run) -> Run {
    static READING: OnceLock<Regex> = OnceLock::new();
    let reading = READING.get_or_init(|| Regex::new(r"\d+ ns\b").expect("a valid pattern"));
    Run {
        stdout: reading.replace_all(&run.stdout, &b"_ ns"[..]).into_owned(),
        ..run
    }
}

/// Whether `verdict` on the program `key` is what the list says: agreement
/// for a program it does not hold, and for one listed for `reason` a report
/// that shows it.
pub(crate) fn hold_to_list(
    key: &str,
    verdict: &Verdict,
    reason: Option<&Reason>,
) -> Result<(), String> {
    let report = describe(Path::new(key), verdict);
    match (reason, verdict) {
        (None, Verdict::Agree) => Ok(()),
        (None, Verdict::Diverge { .. } | Verdict::NotCompared(_)) => Err(format!(
            "the compiled program and the interpreter do not agree:\n{report}\n\
             Find which of the two is wrong and fix it. Only a program the interpreter stops \
             in at a gap that tests/interpreter_comparison/pending.rs already names is listed \
             there, under that gap.",
        )),
        (Some(_), Verdict::Agree) => Err(format!(
            "the compiled program and the interpreter now agree on `{key}`: remove its entry \
             from tests/interpreter_comparison/pending.rs",
        )),
        (Some(reason), Verdict::Diverge { .. } | Verdict::NotCompared(_)) => {
            if report.contains(reason.shows) {
                return Ok(());
            }
            Err(format!(
                "`{key}` is listed in tests/interpreter_comparison/pending.rs because {}, \
                 which the comparison no longer shows (`{}`):\n{report}",
                reason.why, reason.shows,
            ))
        }
    }
}

/// The command that runs in the interpreter what `program` runs compiled;
/// `None` when `program` is not a `miri run` of a compiled program.
///
/// The environment is the same but for two checks the compiled run has
/// already made: the MIR verifier, whose findings are about the bodies both
/// engines run, and the hook check, which a pending test runs without.
fn interpreted_command(program: &Command) -> Option<Command> {
    let arguments: Vec<&OsStr> = program.get_args().collect();
    let (command, rest) = arguments.split_first()?;
    if *command != "run" || rest.contains(&OsStr::new("--interp")) {
        return None;
    }
    let mut interpreted = Command::new(program.get_program());
    (interpreted.args(["run", "--interp"])).args(without_compiled_options(rest));
    for (name, value) in program.get_envs() {
        match value {
            Some(value) => interpreted.env(name, value),
            None => interpreted.env_remove(name),
        };
    }
    if let Some(directory) = program.get_current_dir() {
        interpreted.current_dir(directory);
    }
    (interpreted.env("MIRI_HOOK_CHECK", "0")).env_remove("MIRI_VERIFY_MIR");
    Some(interpreted)
}

/// `arguments` without the options an interpreted run refuses, each with its
/// value: the level the program is optimized at and the envelope's format.
/// What follows `--` is the program's own and is kept.
pub(crate) fn without_compiled_options<'a>(arguments: &[&'a OsStr]) -> Vec<&'a OsStr> {
    let own = (arguments.iter().position(|argument| *argument == "--")).unwrap_or(arguments.len());
    let (compiler, program) = arguments.split_at(own);
    let mut kept = Vec::new();
    let mut compiler = compiler.iter();
    while let Some(argument) = compiler.next() {
        if *argument == "--opt-level" || *argument == "--format" {
            compiler.next();
        } else {
            kept.push(*argument);
        }
    }
    kept.extend(program);
    kept
}
