// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use assert_cmd::{pkg_name, Command};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tempfile::NamedTempFile;

use crate::hook_check_pending::hook_checked_output;

/// Serializes execution of GPU programs across concurrently-running tests.
///
/// Each executed GPU program spawns its own process that creates, uses, and
/// tears down a real GPU device. When many such processes run at once (the
/// integration suite is multi-threaded), the platform GPU driver intermittently
/// crashes one child with `SIGSEGV`/`SIGTRAP` during device teardown — the
/// program prints the correct result, then dies while releasing the device.
/// Holding this lock around a GPU program's run ensures only one device is being
/// created/torn down at a time, which removes the driver contention. Only the
/// execution step is serialized; compilation of every other test stays parallel.
static GPU_RUN_SERIAL: Mutex<()> = Mutex::new(());

/// True when `input` compiles to a program that drives the GPU at runtime, and
/// the GPU value suite is active. Such runs must be serialized (see
/// [`GPU_RUN_SERIAL`]); all other work stays parallel.
fn needs_gpu_serialization(command: &str, input: &str) -> bool {
    cfg!(feature = "gpu_hardware") && command == "run" && input.contains("system.gpu")
}

pub const BINARY_NAME: &str = pkg_name!();
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The flags every `run` or `build` the suite issues carries.
///
/// `MIRI_OPT_LEVEL=<0-3>` in the test process's environment builds every
/// program the suite runs or builds at that level, so the whole corpus can
/// prove optimized code keeps every reference-counting and runtime invariant.
/// Unset, programs build at the compiler's default level, 0, which neither
/// optimizes nor inlines; every level from 1 up does both. The nightly
/// `opt-level-3.yml` workflow runs the program corpus at level 3:
///
/// ```text
/// MIRI_OPT_LEVEL=3 cargo test --test mod --test integration -- integration:: stdlib:: e2e::
/// ```
///
/// `MIRI_INTERP=1` runs every program the suite runs in the reference
/// interpreter instead (`miri run --interp`), so the corpus measures the
/// interpreter against the output the compiled programs are held to; a
/// build is unaffected.
///
/// `MIRI_DIFFTEST=1` runs each program both ways and compares the two runs
/// ([`crate::interpreter_comparison`]); CI sets it.
pub fn forced_run_args(command: &str) -> Vec<String> {
    if command == "run" && std::env::var("MIRI_INTERP").is_ok_and(|value| value == "1") {
        return vec!["--interp".to_string()];
    }
    match std::env::var("MIRI_OPT_LEVEL") {
        Ok(level) if command == "run" || command == "build" => {
            vec!["--opt-level".to_string(), level]
        }
        _ => Vec::new(),
    }
}

pub fn miri_cmd() -> Command {
    Command::new(assert_cmd::cargo_bin!("miri"))
}

pub struct CompilerResult {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl CompilerResult {
    pub fn output(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// Execute Miri binary with given command, forwarding `program_args` to the
/// compiled program after a `--` separator when any are given.
fn exec_miri(command: &str, input: &str, program_args: &[&str]) -> CompilerResult {
    use std::path::PathBuf;

    let mut file = NamedTempFile::new().unwrap();
    write!(file, "{}", input).unwrap();
    let path = file.path().to_str().unwrap().to_string();

    // Set MIRI_STDLIB_PATH so the compiler can find prelude and stdlib modules
    // from single-file tests running in temporary directories.
    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    let gpu_run = needs_gpu_serialization(command, input);
    // A GPU program that crashes only intermittently is retried a few times: the
    // platform driver occasionally kills a child with a signal while it tears the
    // device down, *after* it has already produced the correct result. `miri run`
    // surfaces a signal-killed child as exit code 255 (its `unwrap_or(-1)` for a
    // `None` exit code), so that specific code — and only for a GPU run — marks a
    // transient teardown crash worth retrying. A genuine error exits with its own
    // code and is returned immediately.
    let max_attempts = if gpu_run { 3 } else { 1 };
    const SIGNAL_KILLED_CHILD_CODE: i32 = 255;
    // A build names its output inside a directory this call owns, so the
    // executable is removed with it; without `-o` the compiler keeps a fresh
    // temporary directory per build that nothing removes.
    let build_dir = (command == "build").then(|| tempfile::tempdir().unwrap());

    let mut result = None;
    for attempt in 1..=max_attempts {
        let mut cmd = miri_cmd();
        cmd.env("RUST_BACKTRACE", "1")
            // The leak check counts every block: those the runtime allocates
            // with a count header and those compiled code lays out itself
            // (class instances, tuples, enum payloads, closure environments).
            // The hook check, set where the program runs
            // ([`program_output`]), stops a program whose value with a drop
            // hook gains a second holder.
            .env("MIRI_LEAK_CHECK", "1")
            // Findings are fatal: every program the suite compiles is verifier
            // corpus, so an RC seam introduced anywhere fails the test that
            // compiles it rather than printing a warning nobody reads.
            .env("MIRI_VERIFY_MIR", "1")
            .env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
            // Prevent linker-override env vars from leaking in from concurrent tests.
            .env_remove("MIRI_CC")
            .env_remove("CC")
            .arg(command)
            .arg(&path)
            .args(forced_run_args(command));
        if let Some(dir) = &build_dir {
            cmd.arg("-o").arg(dir.path().join("a.out"));
        }

        if !program_args.is_empty() {
            cmd.arg("--");
            cmd.args(program_args);
        }

        // Serialize GPU program runs so only one process creates/tears down a
        // device at a time; a poisoned lock is irrelevant (it guards no state).
        let output = {
            let _gpu_guard =
                gpu_run.then(|| GPU_RUN_SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
            program_output(&mut cmd, command)
        };

        let transient_crash = gpu_run && output.status.code() == Some(SIGNAL_KILLED_CHILD_CODE);
        result = Some(CompilerResult {
            success: output.status.success(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        });
        if !transient_crash || attempt == max_attempts {
            break;
        }
    }
    result.expect("at least one attempt runs")
}

/// Run Miri binary with 'check' command (type-checking only)
pub fn miri_check(input: &str) -> CompilerResult {
    exec_miri("check", input, &[])
}

/// The envelope `miri check --format json` produces for `input`.
pub fn miri_check_json(input: &str) -> miri::diagnostics::json::DiagnosticsEnvelope {
    let mut file = NamedTempFile::new().expect("a temp file for the program");
    write!(file, "{}", input).expect("the program is written");
    let stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");
    let output = miri_cmd()
        .env("MIRI_STDLIB_PATH", stdlib.to_str().expect("a utf-8 path"))
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg("check")
        .arg(file.path())
        .arg("--format")
        .arg("json")
        .output()
        .expect("check runs");
    let stdout = String::from_utf8(output.stdout).expect("utf-8 output");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("a parseable envelope: {e}\n{stdout}"))
}

/// Run Miri binary with 'build' command (compilation)
pub fn miri_build(input: &str) -> CompilerResult {
    exec_miri("build", input, &[])
}

/// Run Miri binary with 'run' command (compilation + execution)
pub fn miri_run(input: &str) -> CompilerResult {
    exec_miri("run", input, &[])
}

/// Run Miri binary with 'run' command, forwarding `args` to the compiled program.
pub fn miri_run_with_args(input: &str, args: &[&str]) -> CompilerResult {
    exec_miri("run", input, args)
}

/// The `MIRI_HOOK_CHECK` value a program the harness runs is given: on,
/// except for a test whose program still gives a value with a drop hook a
/// second holder ([`crate::hook_check_pending`]).
fn hook_check_value() -> &'static str {
    if crate::hook_check_pending::hook_check_applies() {
        "1"
    } else {
        "0"
    }
}

/// The output of `cmd`, which runs the compiler's `command`: a `run` or a
/// `test` runs a program, which it does under the hook check
/// ([`hook_checked_output`]).
pub fn program_output(cmd: &mut Command, command: &str) -> std::process::Output {
    if command == "run" || command == "test" {
        hook_checked_output(cmd)
    } else {
        cmd.env("MIRI_HOOK_CHECK", hook_check_value())
            .output()
            .unwrap()
    }
}

/// Run Miri binary with 'run' command with an additional environment variable.
/// Sets both the standard variables and the provided extra variable.
pub fn miri_run_with_env(input: &str, env_var: &str, env_value: &str) -> CompilerResult {
    use std::path::PathBuf;

    let mut file = NamedTempFile::new().unwrap();
    write!(file, "{}", input).unwrap();
    let path = file.path().to_str().unwrap().to_string();

    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    let mut cmd = miri_cmd();
    cmd.env("RUST_BACKTRACE", "1")
        .env("MIRI_LEAK_CHECK", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        .env(env_var, env_value)
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg("run")
        .arg(&path)
        .args(forced_run_args("run"));

    // A test that sets the hook check itself runs its program as it asked.
    let output = if env_var == "MIRI_HOOK_CHECK" {
        cmd.output().unwrap()
    } else {
        hook_checked_output(&mut cmd)
    };

    CompilerResult {
        success: output.status.success(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Execute Miri with multiple custom environment variables.
/// This overrides the default MIRI_LEAK_CHECK=1 with the supplied variables.
pub fn miri_run_with_env_multiple(input: &str, env_vars: &[(&str, &str)]) -> CompilerResult {
    use std::path::PathBuf;

    let mut file = NamedTempFile::new().unwrap();
    write!(file, "{}", input).unwrap();
    let path = file.path().to_str().unwrap().to_string();

    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    let mut cmd = miri_cmd();
    cmd.env("RUST_BACKTRACE", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap());

    // Set provided environment variables (which may override defaults)
    for (key, value) in env_vars {
        cmd.env(key, value);
    }

    cmd.env_remove("MIRI_CC")
        .env_remove("CC")
        .arg("run")
        .arg(&path)
        .args(forced_run_args("run"));

    // A test that sets the hook check itself runs its program as it asked.
    let output = if env_vars.iter().any(|(key, _)| *key == "MIRI_HOOK_CHECK") {
        cmd.output().unwrap()
    } else {
        hook_checked_output(&mut cmd)
    };

    CompilerResult {
        success: output.status.success(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Run a multi-file Miri project.
///
/// `files` is a slice of `(relative_path, content)` pairs. The first file is
/// used as the entry point (`miri run <first_path>`). All files are written
/// into a temporary directory and the compiler is invoked with that directory
/// as the working directory. `MIRI_STDLIB_PATH` is set to the project's own
/// stdlib so it remains accessible even when CWD changes.
pub fn miri_run_project(files: &[(&str, &str)]) -> CompilerResult {
    miri_project(files, "run", &[])
}

/// Run a multi-file Miri project with `env_vars` set on the compiler on top
/// of the defaults [`miri_run_project`] sets.
pub fn miri_run_project_with_env(
    files: &[(&str, &str)],
    env_vars: &[(&str, &str)],
) -> CompilerResult {
    miri_project(files, "run", env_vars)
}

/// Type-check a multi-file Miri project, without building or running it.
///
/// The warnings a file earns are decided by the type checker, so a test about
/// one need not pay for a link and a process launch to read it.
pub fn miri_check_project(files: &[(&str, &str)]) -> CompilerResult {
    miri_project(files, "check", &[])
}

/// Runs `command` over a multi-file project written into a temporary
/// directory, with `env_vars` set on top of the defaults.
fn miri_project(
    files: &[(&str, &str)],
    command: &str,
    env_vars: &[(&str, &str)],
) -> CompilerResult {
    use std::fs;
    use tempfile::tempdir;

    assert!(
        !files.is_empty(),
        "miri_project: files list must not be empty"
    );

    let temp_dir = tempdir().unwrap();

    for (rel_path, content) in files {
        let file_path = temp_dir.path().join(rel_path);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(file_path, content).unwrap();
    }

    let entry_file = files[0].0;
    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    let mut cmd = miri_cmd();
    cmd.env("RUST_BACKTRACE", "1")
        .env("MIRI_LEAK_CHECK", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        // Prevent linker-override env vars from leaking in from concurrent tests.
        .envs(env_vars.iter().copied())
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .current_dir(temp_dir.path())
        .arg(command)
        .arg(entry_file)
        .args(forced_run_args(command));
    let output = program_output(&mut cmd, command);

    CompilerResult {
        success: output.status.success(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

#[derive(Clone, Copy)]
pub enum WorkingDirMode {
    ProjectRoot,
    ProjectParent,
    FilesystemRoot,
}

/// Run a multi-file Miri project with any command from a specified working directory.
///
/// `files` is a slice of `(relative_path, content)` pairs. The first file is
/// used as the entry point for "run" and "check" commands. All files are written
/// into a temporary directory. `command` is the Miri subcommand to run
/// (e.g., "run", "check", "build", or "test"). `working_dir_mode` determines
/// where to run from (project root, parent, or root filesystem).
/// `stdlib_path_override` controls which stdlib is used:
/// - `None`: don't set `MIRI_STDLIB_PATH` (use manifest dir fallback)
/// - `Some(path)`: set `MIRI_STDLIB_PATH` to the given path
fn miri_project_with_command_and_cwd(
    files: &[(&str, &str)],
    command: &str,
    working_dir_mode: WorkingDirMode,
    stdlib_path_override: Option<&std::path::Path>,
) -> CompilerResult {
    use std::fs;
    use tempfile::tempdir;

    assert!(
        !files.is_empty(),
        "miri_project_with_command_and_cwd: files list must not be empty"
    );

    let temp_dir = tempdir().unwrap();

    for (rel_path, content) in files {
        let file_path = temp_dir.path().join(rel_path);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(file_path, content).unwrap();
    }

    let entry_file_rel = files[0].0;
    let entry_file_abs = temp_dir.path().join(entry_file_rel);

    let mut cmd = miri_cmd();
    cmd.env("RUST_BACKTRACE", "1")
        .env("MIRI_LEAK_CHECK", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env_remove("MIRI_CC")
        .env_remove("CC");

    // Conditionally set MIRI_STDLIB_PATH
    if let Some(stdlib_path) = stdlib_path_override {
        cmd.env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap());
    } else {
        cmd.env_remove("MIRI_STDLIB_PATH");
    }

    // Determine working directory and pass arguments based on command
    let (working_dir, additional_args) = match working_dir_mode {
        WorkingDirMode::ProjectRoot => (temp_dir.path().to_path_buf(), Vec::new()),
        WorkingDirMode::ProjectParent => (
            temp_dir.path().parent().unwrap().to_path_buf(),
            vec![entry_file_abs.to_string_lossy().to_string()],
        ),
        WorkingDirMode::FilesystemRoot => (
            PathBuf::from("/"),
            vec![entry_file_abs.to_string_lossy().to_string()],
        ),
    };

    cmd.current_dir(&working_dir).arg(command);

    // Handle command-specific arguments
    match command {
        "test" => {
            // For test command, use --dir to specify the directory
            let dir_path = if matches!(working_dir_mode, WorkingDirMode::ProjectRoot) {
                ".".to_string()
            } else {
                temp_dir.path().to_string_lossy().to_string()
            };
            cmd.arg("--dir").arg(&dir_path);
        }
        _ => {
            // For run and check, pass the file path
            if !additional_args.is_empty() {
                cmd.args(&additional_args);
            } else {
                cmd.arg(entry_file_rel);
            }
            cmd.args(forced_run_args(command));
        }
    }

    let output = program_output(&mut cmd, command);

    CompilerResult {
        success: output.status.success(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

pub fn miri_run_project_with_cwd(
    files: &[(&str, &str)],
    working_dir_mode: WorkingDirMode,
    stdlib_path_override: Option<&std::path::Path>,
) -> CompilerResult {
    miri_project_with_command_and_cwd(files, "run", working_dir_mode, stdlib_path_override)
}

pub fn miri_check_project_with_cwd(
    files: &[(&str, &str)],
    working_dir_mode: WorkingDirMode,
    stdlib_path_override: Option<&std::path::Path>,
) -> CompilerResult {
    miri_project_with_command_and_cwd(files, "check", working_dir_mode, stdlib_path_override)
}

pub fn miri_test_project_with_cwd(
    files: &[(&str, &str)],
    working_dir_mode: WorkingDirMode,
    stdlib_path_override: Option<&std::path::Path>,
) -> CompilerResult {
    miri_project_with_command_and_cwd(files, "test", working_dir_mode, stdlib_path_override)
}

/// Strip ANSI escape codes from a string
pub fn strip_ansi(s: &str) -> String {
    static ANSI_RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = ANSI_RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    re.replace_all(s, "").to_string()
}

/// Check that the output contains the expected error messages
pub fn check_error_output(source: &str, expected_parts: &[&str]) {
    let result = miri_check(source);
    let output = result.output();
    let clean_output = strip_ansi(&output);

    for part in expected_parts {
        assert!(
            clean_output.contains(part),
            "Output did not contain expected part.\nExpected: '{}'\nActual Output:\n{}",
            part,
            clean_output
        );
    }
}

/// Build `input` once and run the resulting executable `runs` times, returning
/// one [`CompilerResult`] per run.
///
/// A defect that leaves a freed object reachable does not fail every time: the
/// allocator hands the block back to a later allocation on some runs and leaves
/// its contents readable on others, so the same binary prints the right answer,
/// prints zeroes, or dies with a signal from one run to the next. Compiling once
/// and running repeatedly is what separates that from a program that is simply
/// correct.
pub fn miri_build_and_run_repeatedly(input: &str, runs: usize) -> Vec<CompilerResult> {
    let dir = tempfile::tempdir().expect("temporary build directory");
    let source_path = dir.path().join("program.mi");
    std::fs::write(&source_path, input).expect("write program source");
    let artifact_path = dir.path().join("program");

    let stdlib_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("stdlib");

    let build = miri_cmd()
        .env("RUST_BACKTRACE", "1")
        .env("MIRI_VERIFY_MIR", "1")
        .env("MIRI_STDLIB_PATH", stdlib_path.to_str().unwrap())
        .env_remove("MIRI_CC")
        .env_remove("CC")
        .arg("build")
        .arg(&source_path)
        .arg("-o")
        .arg(&artifact_path)
        .output()
        .expect("run miri build");
    assert!(
        build.status.success(),
        "Expected program to build, but it failed:\n{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    (0..runs)
        .map(|_| {
            let output =
                hook_checked_output(Command::new(&artifact_path).env("MIRI_LEAK_CHECK", "1"));
            CompilerResult {
                success: output.status.success(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }
        })
        .collect()
}
