// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri difftest`: every program run compiled and in the reference
//! interpreter, and the two compared.
//!
//! The two engines run the same MIR, so a program that runs on both and
//! ends differently is a compiler bug by construction: the interpreter
//! checks every step, so it is the referee of which side is wrong. A run
//! ends with its standard output and how it stopped: an exit code, or a
//! fault (a runtime trap compiled, a trap interpreted). Two runs agree when
//! both print the same bytes and stop the same way; a fault's own wording
//! is each engine's, so two faults agree with each other.
//!
//! A program the interpreter does not run yet is not compared, and is
//! reported with the form that stopped it; one that does not compile is
//! not compared either.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// How a run stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// The program exited with this code.
    Exited(i32),
    /// The program stopped on a fault: a runtime trap, a trap the
    /// interpreter caught, or a signal.
    Faulted(String),
}

/// What one engine's run of a program gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub stdout: Vec<u8>,
    pub ending: Ending,
}

/// What comparing the two engines' runs of one program says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Both printed the same bytes and stopped the same way.
    Agree,
    /// The runs differ: the first byte of standard output at which they do,
    /// or `None` when the outputs are equal and only the endings differ.
    Diverge {
        first_byte: Option<usize>,
        compiled: Outcome,
        interpreted: Outcome,
    },
    /// The program was not compared, and why.
    NotCompared(String),
}

/// The verdict on a program both engines ran.
pub fn compare(compiled: Outcome, interpreted: Outcome) -> Verdict {
    let first_byte = first_difference(&compiled.stdout, &interpreted.stdout);
    let same_ending = match (&compiled.ending, &interpreted.ending) {
        (Ending::Exited(a), Ending::Exited(b)) => a == b,
        (Ending::Faulted(_), Ending::Faulted(_)) => true,
        (Ending::Exited(_), Ending::Faulted(_)) | (Ending::Faulted(_), Ending::Exited(_)) => false,
    };
    if first_byte.is_none() && same_ending {
        return Verdict::Agree;
    }
    Verdict::Diverge {
        first_byte,
        compiled,
        interpreted,
    }
}

/// The first offset at which `a` and `b` differ; `None` when they are equal.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let shared = a.iter().zip(b).position(|(x, y)| x != y);
    match shared {
        Some(offset) => Some(offset),
        None if a.len() == b.len() => None,
        None => Some(a.len().min(b.len())),
    }
}

/// The marker the interpreter prints when it stops on a form it does not
/// run yet.
const NOT_RUN: &str = "a form the interpreter does not run yet: ";

/// The marker the interpreter prints when it stops a program.
const STOPPED: &str = "the interpreter stopped the program: ";

/// The marker a compiled program's runtime prints when it traps.
const RUNTIME_TRAP: &str = "Runtime error: ";

/// The line `miri run` prints when a signal killed the compiled program,
/// whose exit code is then the signal's and not one the program chose.
const KILLED: &str = "error: terminated by signal ";

/// The exit code `miri run` stops with when the program does not compile.
const REFUSED: i32 = 1;

/// Runs `program` on both engines through the `miri` binary at `miri`, and
/// gives the verdict.
pub fn difftest(miri: &Path, program: &Path) -> Verdict {
    match run(miri, program, false) {
        Ok(compiled) => judge(compiled, || run(miri, program, true)),
        Err(why) => Verdict::NotCompared(why),
    }
}

/// The verdict on a program whose compiled run is `compiled`. `interpret`
/// runs it in the interpreter, and is not called when the program did not
/// compile.
pub fn judge(compiled: Run, interpret: impl FnOnce() -> Result<Run, String>) -> Verdict {
    if compiled.was_refused() {
        return Verdict::NotCompared("it does not compile".to_string());
    }
    let interpreted = match interpret() {
        Ok(run) => run,
        Err(why) => return Verdict::NotCompared(why),
    };
    if let Some(at) = interpreted.stderr.find(NOT_RUN) {
        let reason = interpreted.stderr[at + NOT_RUN.len()..]
            .lines()
            .next()
            .unwrap_or_default();
        return Verdict::NotCompared(format!("the interpreter does not run {reason} yet"));
    }
    compare(compiled.outcome(false), interpreted.outcome(true))
}

/// One engine's run as the process left it.
#[derive(Debug, Clone)]
pub struct Run {
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// The exit code, `None` when a signal stopped the process.
    pub code: Option<i32>,
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Run {
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            code: output.status.code(),
        }
    }
}

impl Run {
    /// Whether the compiler refused the program, so neither engine runs it.
    pub fn was_refused(&self) -> bool {
        self.code == Some(REFUSED) && self.stderr.contains("error[")
    }

    /// The outcome the run gives: a fault when it trapped or died on a
    /// signal, else its exit code.
    fn outcome(self, interpreted: bool) -> Outcome {
        // A runtime trap stops either engine, the interpreter's run included,
        // since it runs the same runtime; the interpreter also stops a run
        // itself.
        let trap = (interpreted.then(|| self.stderr.find(STOPPED)).flatten())
            .or_else(|| self.stderr.find(RUNTIME_TRAP))
            .or_else(|| self.stderr.find(KILLED));
        let ending = match (trap, self.code) {
            (Some(at), _) => Ending::Faulted(
                self.stderr[at..]
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            ),
            (None, Some(code)) => Ending::Exited(code),
            (None, None) => Ending::Faulted("killed by a signal".to_string()),
        };
        Outcome {
            stdout: self.stdout,
            ending,
        }
    }
}

/// Runs `program` with `miri run`, interpreted when `interpreted`.
fn run(miri: &Path, program: &Path, interpreted: bool) -> Result<Run, String> {
    let mut command = Command::new(miri);
    command.arg("run");
    if interpreted {
        command.arg("--interp");
    }
    let output = (command.arg(program).output())
        .map_err(|why| format!("`{}` did not start: {why}", miri.display()))?;
    Ok(Run::from(output))
}

/// Every `.mi` file `paths` name: a file as it is, a directory searched
/// through, in a stable order.
pub fn programs(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for path in paths {
        collect(path, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn collect(path: &Path, found: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            collect(&entry.path(), found);
        }
    } else if path.extension().is_some_and(|extension| extension == "mi") {
        found.push(path.to_path_buf());
    }
}

/// The report of a divergence, as `miri difftest` prints it.
pub fn describe(program: &Path, verdict: &Verdict) -> String {
    match verdict {
        Verdict::Agree => format!("agree       {}", program.display()),
        Verdict::NotCompared(why) => format!("not compared {}: {why}", program.display()),
        Verdict::Diverge {
            first_byte,
            compiled,
            interpreted,
        } => {
            let at = match first_byte {
                Some(offset) => format!("standard output differs at byte {offset}"),
                None => "standard output agrees; the endings differ".to_string(),
            };
            let window = |stdout: &[u8]| {
                let start = first_byte.unwrap_or(0).saturating_sub(40);
                let end = (first_byte.unwrap_or(0) + 40).min(stdout.len());
                String::from_utf8_lossy(stdout.get(start..end).unwrap_or_default()).into_owned()
            };
            format!(
                "DIVERGES    {}: {at}\n  compiled:    {:?} ({:?})\n  interpreted: {:?} ({:?})",
                program.display(),
                window(&compiled.stdout),
                compiled.ending,
                window(&interpreted.stdout),
                interpreted.ending
            )
        }
    }
}
