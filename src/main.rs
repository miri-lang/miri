// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser};
use std::path::PathBuf;

use miri::cli::{separator_hint, skill};
use miri::cli::{Cli, ColorMode, Commands, DeterminismCommand, Format, SkillCommand};
use miri::codegen::BuildTarget;
use miri::diagnostics::json::{DiagnosticsEnvelope, JsonCommand, JsonDiagnostic, JsonGpuTelemetry};
use miri::diagnostics::DiagnosticCode;
use miri::error::diagnostic::to_json;
use miri::pipeline::{
    BuildOptions, CodegenMode, InterpretedRun, Listing, Pipeline, Reported, RunCaptureResult,
};

pub fn main() -> Result<()> {
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        let argv: Vec<String> = std::env::args_os()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        separator_hint::with_separator_hint(error, &argv).exit()
    });

    // Run the whole command on a worker thread with a large stack. Compilation
    // recurses on expression-nesting depth (type inference and MIR lowering both
    // walk the expression tree), so a deep-but-valid input — e.g. a long
    // left-associative `a + b + c + ...` chain the parser builds into a deep
    // left-leaning AST — would otherwise overflow the fixed main-thread stack
    // and abort the process. A generous stack raises that ceiling far beyond any
    // realistic program while keeping the recursive passes simple.
    const COMPILE_STACK_SIZE: usize = 512 * 1024 * 1024;
    let worker = std::thread::Builder::new()
        .stack_size(COMPILE_STACK_SIZE)
        .spawn(move || run_command(cli))
        .context("failed to spawn compiler worker thread")?;
    match worker.join() {
        Ok(result) => result,
        // Propagate a panic from the worker as if it happened on this thread.
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn run_command(cli: Cli) -> Result<()> {
    match cli.command {
        Some(command) => match command {
            Commands::Run {
                path,
                interp: true,
                format,
                program_args,
                ..
            } => interpret_file(path, program_args, format, cli.verify_mir, cli.color),
            Commands::Run {
                path,
                release,
                profile,
                opt_level,
                format,
                program_args,
                interp: false,
            } => run_file(
                path,
                program_args,
                CodegenMode::from_flags(release, profile, opt_level),
                format,
                cli.verbose,
                cli.verify_mir,
                cli.color,
            ),
            Commands::Build {
                path,
                out,
                release,
                profile,
                opt_level,
                cpu_backend,
                target,
                emit,
                format,
            } => {
                let codegen = CodegenMode::from_flags(release, profile, opt_level);
                let out_path = out.or_else(|| default_build_output(&path, target));
                build_file(
                    path,
                    BuildOptions {
                        out_path,
                        release: codegen.release,
                        opt_level: codegen.opt_level,
                        preserve_frame_pointers: codegen.preserve_frame_pointers,
                        cpu_backend,
                        target,
                        // The CLI emits the native host binary alongside a
                        // web-gpu bundle; the flag is a no-op for the native
                        // target.
                        emit_native_host: true,
                        emit: Listing::written_by(emit, codegen),
                    },
                    format,
                    cli.verify_mir,
                    cli.color,
                )
            }
            Commands::Check { path, format } => check_file(path, format, cli.verify_mir, cli.color),
            Commands::Difftest { paths } => difftest_files(&paths),
            Commands::Dev { path, format } => dev_watch(path, format, cli.verify_mir, cli.color),
            Commands::Agent {} => serve_agent(cli.color),
            Commands::Explain { code, list, format } => explain_code(code, list, format, cli.color),
            Commands::View {
                path,
                fn_name,
                outline,
                type_name,
                stdlib_root,
                public,
                around,
                raw,
                format,
            } => view_file(
                path,
                fn_name,
                outline,
                type_name,
                stdlib_root,
                public,
                around,
                raw,
                format,
                cli.color,
            ),
            Commands::Fmt {
                path,
                check,
                format,
            } => fmt_file(path, check, format, cli.color),
            Commands::Patch {
                path,
                fn_name,
                old,
                new,
                old_file,
                new_file,
                replace_fn,
                body_file,
                insert_fn,
                after,
                expect_sha,
                check_only,
                dry_run,
                format,
            } => patch_file(
                path, fn_name, old, new, old_file, new_file, replace_fn, body_file, insert_fn,
                after, expect_sha, check_only, dry_run, format, cli.color,
            ),
            Commands::Fix {
                path,
                apply,
                yes,
                allow_risky,
                format,
            } => fix_file(path, apply, yes, allow_risky, format, cli.color),
            Commands::Test {
                path,
                filter,
                format,
                dir,
                timeout,
            } => run_tests(path, filter, format, dir, timeout, cli.color),
            Commands::Determinism(cmd) => match cmd {
                DeterminismCommand::Check {
                    path,
                    release,
                    profile,
                    opt_level,
                    cpu_backend,
                    target,
                    format,
                } => {
                    let codegen = CodegenMode::from_flags(release, profile, opt_level);
                    check_determinism(
                        path,
                        BuildOptions {
                            out_path: None,
                            release: codegen.release,
                            opt_level: codegen.opt_level,
                            preserve_frame_pointers: codegen.preserve_frame_pointers,
                            cpu_backend,
                            target,
                            emit_native_host: true,
                            emit: Listing::written_by(Vec::new(), codegen),
                        },
                        format,
                        cli.verify_mir,
                        cli.color,
                    )
                }
            },
            Commands::Skill(cmd) => skill_command(cmd, cli.color),
            Commands::Profile {
                path,
                top,
                hz,
                format,
                program_args,
            } => {
                let request = miri::cli::profile::ProfileRequest {
                    path: &path,
                    program_args: &program_args,
                    settings: miri::cli::profile::ProfileSettings { top, hz },
                    verify_mir: cli.verify_mir,
                };
                let status = miri::cli::profile::run(&request, format, cli.color);
                if status != 0 {
                    std::process::exit(status);
                }
                Ok(())
            }
        },
        None => {
            Cli::command().print_help()?;
            Ok(())
        }
    }
}

fn run_file(
    path: PathBuf,
    program_args: Vec<String>,
    codegen: CodegenMode,
    format: Format,
    _verbose: u8,
    verify_mir: bool,
    color_mode: ColorMode,
) -> Result<()> {
    let Some(source) =
        miri::cli::source::read_or_report(&path, JsonCommand::Run, format, color_mode)
    else {
        std::process::exit(1);
    };

    let mut pipeline = Pipeline::new()
        .with_verify_mir(verify_mir)
        .with_run_codegen(codegen);
    // Canonicalize first so that a bare filename like "main.mi" resolves to an
    // absolute path whose parent is the working directory, not an empty path.
    let abs_path = path.canonicalize().unwrap_or_else(|_| path.clone());
    if let Some(dir) = abs_path.parent() {
        pipeline = pipeline.with_source_dir(dir.to_path_buf());
    }
    pipeline = pipeline.with_source_path(abs_path.display().to_string());

    let start = std::time::Instant::now();

    if format == Format::Json {
        // In JSON mode, capture output and emit envelope
        let Reported { outcome, notices } = pipeline.run_reported(&source, &program_args);
        let notices = json_notices(&notices, &source, &pipeline);
        match outcome {
            Ok(result) => {
                let exit_code = report_run(&result, notices, start.elapsed().as_millis() as u64);
                if exit_code != 0 {
                    std::process::exit(exit_code);
                }
                Ok(())
            }
            Err(e) => {
                let elapsed_ms = start.elapsed().as_millis() as u64;
                let json_diags = e
                    .to_diagnostics()
                    .iter()
                    .map(|d| to_json(d, &source, pipeline.source_path()))
                    .chain(notices)
                    .collect();
                let envelope = DiagnosticsEnvelope::new(JsonCommand::Run, false, json_diags)
                    .with_exit_code(1)
                    .with_duration_ms(elapsed_ms);

                let output = miri::cli::serialize_envelope(&envelope);
                println!("{}", output);
                std::process::exit(1);
            }
        }
    } else {
        // In pretty mode, capture output to handle signals properly
        match pipeline.run_and_capture(&source, &program_args) {
            Ok(result) => {
                if !result.stdout.is_empty() {
                    print!("{}", String::from_utf8_lossy(&result.stdout));
                }
                if !result.stderr.is_empty() {
                    eprint!("{}", String::from_utf8_lossy(&result.stderr));
                }

                #[cfg(unix)]
                let exit_code = if let Some(sig) = result.signal {
                    let message = miri::diagnostics::signal::signal_message(sig);
                    eprintln!("error: {}", message);
                    128 + sig
                } else {
                    result.exit_code
                };

                #[cfg(not(unix))]
                let exit_code = result.exit_code;

                if exit_code != 0 {
                    std::process::exit(exit_code);
                }
                Ok(())
            }
            Err(e) => {
                eprintln!(
                    "{}",
                    e.report_with_path_and_color(
                        &source,
                        pipeline.source_path(),
                        color_mode.into()
                    )
                );
                std::process::exit(1);
            }
        }
    }
}

/// `miri difftest`: each program run compiled and interpreted, every
/// divergence and every program not compared reported, and a summary.
fn difftest_files(paths: &[PathBuf]) -> Result<()> {
    use miri::cli::difftest::{describe, difftest, programs, Verdict};
    let programs = programs(paths);
    if programs.is_empty() {
        eprintln!("error: no `.mi` program under the paths given");
        std::process::exit(2);
    }
    let miri = std::env::current_exe()?;
    let (mut agree, mut diverge, mut skipped) = (0, 0, 0);
    for program in &programs {
        let verdict = difftest(&miri, program);
        match &verdict {
            Verdict::Agree => agree += 1,
            Verdict::Diverge { .. } => {
                diverge += 1;
                println!("{}", describe(program, &verdict));
            }
            Verdict::NotCompared(_) => {
                skipped += 1;
                println!("{}", describe(program, &verdict));
            }
        }
    }
    println!(
        "{} program(s): {agree} agree, {diverge} diverge, {skipped} not compared",
        programs.len()
    );
    if diverge > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// `miri run --interp`: the program runs in the reference interpreter, its
/// output written as it runs. A trap is reported on stderr with the MIR
/// statement it stopped at, and the run exits 101.
fn interpret_file(
    path: PathBuf,
    program_args: Vec<String>,
    format: Format,
    verify_mir: bool,
    color_mode: ColorMode,
) -> Result<()> {
    if format == Format::Json {
        eprintln!(
            "error: `--interp` runs `main` in this process, writing its output as it goes; \
             drop `--format json`, or drop `--interp`"
        );
        std::process::exit(2);
    }
    let Some(source) =
        miri::cli::source::read_or_report(&path, JsonCommand::Run, format, color_mode)
    else {
        std::process::exit(1);
    };
    let abs_path = path.canonicalize().unwrap_or_else(|_| path.clone());
    let mut pipeline = Pipeline::new()
        .with_verify_mir(verify_mir)
        .with_source_path(abs_path.display().to_string());
    if let Some(dir) = abs_path.parent() {
        pipeline = pipeline.with_source_dir(dir.to_path_buf());
    }
    match pipeline.interpret(&source, &program_args) {
        Ok(InterpretedRun::Exited {
            code,
            leaked_blocks,
        }) => {
            let leaked =
                leaked_blocks > 0 && std::env::var("MIRI_LEAK_CHECK").is_ok_and(|v| v == "1");
            if leaked {
                // The blocks a compiled program counts as inline ones,
                // reported as its leak check reports them.
                eprintln!(
                    "MIRI_LEAK_CHECK: leaked {leaked_blocks} inline block(s) \
                     (class instance, tuple, enum payload or closure environment)"
                );
            }
            let e = Pipeline::end_interpreted_run(if leaked { 99 } else { code });
            eprintln!(
                "{}",
                e.report_with_path_and_color(&source, pipeline.source_path(), color_mode.into())
            );
            std::process::exit(1);
        }
        Ok(InterpretedRun::Trapped(trap)) => {
            use std::io::Write;
            eprintln!("error: the interpreter stopped the program: {trap}");
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().flush();
            // A stopped program ends where it stopped, as a compiled one that
            // traps does: the runtime's shutdown routine, its leak check
            // among its steps, would report what the stop left behind.
            // SAFETY: `_exit` ends the process; nothing runs after it.
            unsafe { libc::_exit(101) }
        }
        Err(e) => {
            eprintln!(
                "{}",
                e.report_with_path_and_color(&source, pipeline.source_path(), color_mode.into())
            );
            std::process::exit(1);
        }
    }
}

/// Write the envelope for a program that compiled and ran, and say how it left.
///
/// `ok` reports the run rather than the status the program chose: a `main`
/// returning 7 succeeded at being compiled and run, and a caller that wants
/// that number reads `exitCode`. What makes it false is the program dying
/// rather than finishing — a runtime trap, or a signal death, or a trap that
/// produced no status of its own at all. The warnings and notes compiling
/// raised follow whatever ended the run, and never make it fail.
fn report_run(result: &RunCaptureResult, notices: Vec<JsonDiagnostic>, elapsed_ms: u64) -> i32 {
    let (exit_code, signal, trap_code) = (result.exit_code, result.signal, result.trap_code);
    let (stdout_tail, stdout_truncated) = miri::cli::output_tail(&result.stdout, 8192);
    let (stderr_tail, stderr_truncated) = miri::cli::output_tail(&result.stderr, 8192);

    // Compute the final exit code: if killed by signal, use 128 + signal; otherwise use the status code.
    // If there's no status code and no signal, NO_EXIT_STATUS (-1) reports as 255.
    #[cfg(unix)]
    let (final_exit_code, signal_diagnostic) = if let Some(sig) = signal {
        let code = 128_i32.saturating_add(sig);
        let (diag_code, _) = miri::diagnostics::signal::signal_to_code_and_name(sig);
        let message = miri::diagnostics::signal::signal_message(sig);
        let diag = error_diagnostic(diag_code.to_string(), message);
        (code, Some(diag))
    } else {
        (exit_code, None)
    };

    #[cfg(not(unix))]
    let (final_exit_code, signal_diagnostic) = (exit_code, None);

    // A trap report is only meaningful for a run that actually died. A program
    // that completed successfully cannot be carrying a trap, so its report is
    // ignored rather than allowed to turn a successful run into a failed one.
    let trap_code = trap_code.filter(|_| final_exit_code != 0);
    let has_trap = trap_code.is_some();
    let has_signal = signal_diagnostic.is_some();

    // Build diagnostics: signal diagnostic takes priority, then trap diagnostic
    let diagnostics = signal_diagnostic
        .into_iter()
        .chain(trap_code.map(trap_diagnostic))
        .chain(notices)
        .collect();

    let completed = !has_trap && !has_signal && final_exit_code != NO_EXIT_STATUS;

    let mut envelope = DiagnosticsEnvelope::new(JsonCommand::Run, completed, diagnostics)
        .with_exit_code(final_exit_code)
        .with_duration_ms(elapsed_ms)
        .with_stdout(stdout_tail, stdout_truncated)
        .with_stderr(stderr_tail, stderr_truncated);

    if let Some(sig) = signal {
        envelope = envelope.with_signal(sig);
    }

    if let Some(gpu) = result.gpu {
        envelope = envelope.with_gpu(JsonGpuTelemetry {
            uploads: gpu.uploads,
            launches: gpu.launches,
            readbacks: gpu.readbacks,
        });
    }

    println!("{}", miri::cli::serialize_envelope(&envelope));
    final_exit_code
}

/// The warnings and notes compiling raised, as an envelope carries them.
fn json_notices(
    notices: &[miri::error::diagnostic::Diagnostic],
    source: &str,
    pipeline: &Pipeline,
) -> Vec<JsonDiagnostic> {
    notices
        .iter()
        .map(|notice| to_json(notice, source, pipeline.source_path()))
        .collect()
}

/// Create an error diagnostic from a code and message.
fn error_diagnostic(code: String, message: String) -> JsonDiagnostic {
    JsonDiagnostic::error(message, Some(code))
}

/// The diagnostic a runtime trap is reported as.
///
/// The trap channel carries the code alone, and the sentence comes from the
/// registry entry that code names. The program that died also wrote a line to
/// its own stderr saying which index or which divisor, and a reader wanting
/// that reads `stderrTail` — it is the program's text, and keeping it out of
/// the diagnostic is what stops a program dressing its own output up as the
/// compiler's account of what happened.
///
/// Reading the sentence out of the registry rather than a table here is what
/// makes a trap added to the runtime tomorrow arrive named rather than as
/// something generic.
fn trap_diagnostic(code: DiagnosticCode) -> JsonDiagnostic {
    error_diagnostic(code.as_str().to_string(), code.title().to_string())
}

/// The status stood in for a program that finished without one of its own.
///
/// A process killed by a signal has no exit status to report, and the run
/// reports that stand-in rather than a number the program chose: a program
/// that exits with -1 is reported as 255, so the two cannot be confused.
const NO_EXIT_STATUS: i32 = -1;

/// Where `miri build` writes a native executable it was not told where to
/// put: the working directory, under the source file's name without its last
/// extension (`my.prog.mi` builds `my.prog`), as `cc` and `rustc` do. A
/// browser bundle is not given one here and keeps its own default.
// TODO: a `--target web-gpu` build without `-o` still writes its bundle into
// a temporary directory nothing removes; it should take the same
// working-directory default once the bundle's layout under it is settled.
fn default_build_output(source: &std::path::Path, target: BuildTarget) -> Option<PathBuf> {
    match target {
        BuildTarget::Native => {
            let mut name = source.file_stem()?.to_os_string();
            name.push(std::env::consts::EXE_SUFFIX);
            Some(PathBuf::from(name))
        }
        BuildTarget::WebGpu => None,
    }
}

fn build_file(
    path: PathBuf,
    build_options: BuildOptions,
    format: Format,
    verify_mir: bool,
    color_mode: ColorMode,
) -> Result<()> {
    let Some(source) =
        miri::cli::source::read_or_report(&path, JsonCommand::Build, format, color_mode)
    else {
        std::process::exit(1);
    };

    let mut pipeline = Pipeline::new().with_verify_mir(verify_mir);
    let abs_path = path.canonicalize().unwrap_or_else(|_| path.clone());
    if let Some(dir) = abs_path.parent() {
        pipeline = pipeline.with_source_dir(dir.to_path_buf());
    }
    pipeline = pipeline.with_source_path(abs_path.display().to_string());

    let start = std::time::Instant::now();
    let Reported { outcome, notices } = pipeline.build_reported(&source, &build_options);
    if format != Format::Json {
        pipeline.print_notices(&source, &notices);
    }
    let notices = json_notices(&notices, &source, &pipeline);
    match outcome {
        Ok(artifact_path) => {
            let elapsed_ms = start.elapsed().as_millis() as u64;
            if format == Format::Json {
                let envelope = DiagnosticsEnvelope::new(JsonCommand::Build, true, notices)
                    .with_artifact(artifact_path.display().to_string())
                    .with_exit_code(0)
                    .with_duration_ms(elapsed_ms);
                let output = miri::cli::serialize_envelope(&envelope);
                println!("{}", output);
            } else {
                println!("Build successful. Artifact at: {}", artifact_path.display());
            }
            Ok(())
        }
        Err(e) => {
            let elapsed_ms = start.elapsed().as_millis() as u64;
            if format == Format::Json {
                let json_diags = e
                    .to_diagnostics()
                    .iter()
                    .map(|d| to_json(d, &source, pipeline.source_path()))
                    .chain(notices)
                    .collect();
                let envelope = DiagnosticsEnvelope::new(JsonCommand::Build, false, json_diags)
                    .with_exit_code(1)
                    .with_duration_ms(elapsed_ms);
                let output = miri::cli::serialize_envelope(&envelope);
                println!("{}", output);
            } else {
                eprintln!(
                    "{}",
                    e.report_with_path_and_color(
                        &source,
                        pipeline.source_path(),
                        color_mode.into()
                    )
                );
            }
            std::process::exit(1);
        }
    }
}

/// Check one file. The command's work and its rendering live in the CLI layer;
/// this arm only maps the outcome onto a process exit code.
fn check_file(
    path: PathBuf,
    format: Format,
    verify_mir: bool,
    color_mode: ColorMode,
) -> Result<()> {
    match miri::cli::check::run(&path, format, verify_mir, color_mode) {
        miri::cli::check::Outcome::Succeeded => Ok(()),
        miri::cli::check::Outcome::Failed => std::process::exit(1),
    }
}

/// Format one file to its canonical form.
fn fmt_file(path: PathBuf, check: bool, format: Format, color_mode: ColorMode) -> Result<()> {
    match miri::cli::fmt::run(&path, check, format, color_mode) {
        miri::cli::fmt::Outcome::Succeeded => Ok(()),
        miri::cli::fmt::Outcome::Failed => std::process::exit(1),
    }
}

/// Watch a file for changes and re-check on each change.
fn dev_watch(path: PathBuf, format: Format, verify_mir: bool, color_mode: ColorMode) -> Result<()> {
    match miri::cli::dev::run(path, format, verify_mir, color_mode) {
        miri::cli::dev::Outcome::Exited => Ok(()),
        miri::cli::dev::Outcome::Failed => std::process::exit(1),
    }
}

/// Serve JSON-RPC requests until the client closes stdin.
///
/// The session runs on this thread, which already has the stack the compiler's
/// recursive passes need, so every request is served with the same headroom a
/// one-shot command gets.
fn serve_agent(color_mode: ColorMode) -> Result<()> {
    match miri::cli::agent::run(color_mode).context("the agent session ended in an I/O error")? {
        miri::cli::agent::Outcome::Ended => Ok(()),
        miri::cli::agent::Outcome::Refused => std::process::exit(1),
    }
}

/// Explain one diagnostic code. Rendering lives in the CLI layer; this arm only
/// maps the outcome onto a process exit code.
fn explain_code(
    code: Option<String>,
    list: bool,
    format: Format,
    color_mode: ColorMode,
) -> Result<()> {
    if list {
        miri::cli::explain::run_list(format);
        return Ok(());
    }
    match code {
        Some(code) => match miri::cli::explain::run(&code, format, color_mode) {
            miri::cli::explain::Outcome::Explained => Ok(()),
            miri::cli::explain::Outcome::UnknownCode => std::process::exit(1),
        },
        // The argument group rejects an invocation carrying neither a code nor
        // `--list`, so this stands as the exhaustive branch rather than a
        // reachable failure.
        None => std::process::exit(1),
    }
}

/// Run the fix command: emit repair suggestions or apply them.
fn fix_file(
    path: PathBuf,
    apply: bool,
    yes: bool,
    allow_risky: bool,
    format: Format,
    color_mode: ColorMode,
) -> Result<()> {
    match miri::cli::fix::run(&path, apply, yes, allow_risky, format, color_mode) {
        miri::cli::fix::Outcome::Succeeded => Ok(()),
        miri::cli::fix::Outcome::Refused | miri::cli::fix::Outcome::Failed => std::process::exit(1),
    }
}

/// View a scoped section of source code.
#[allow(clippy::too_many_arguments)]
fn view_file(
    path: Option<String>,
    fn_name: Option<String>,
    outline: bool,
    type_name: Option<String>,
    stdlib_root: bool,
    public: bool,
    around: Option<String>,
    raw: bool,
    format: Format,
    color_mode: ColorMode,
) -> Result<()> {
    if stdlib_root {
        return match miri::cli::view::run_stdlib_roots(format) {
            miri::cli::view::Outcome::Read => Ok(()),
            miri::cli::view::Outcome::Failed => std::process::exit(1),
        };
    }

    // A type is looked up in the program's own scope when a path is given, and
    // in the implicit prelude when one is not, so this shape is the only one
    // that answers without a file to read.
    if let Some(name) = type_name {
        return match miri::cli::view::run_members(
            path.as_deref(),
            &name,
            public,
            format,
            color_mode,
        ) {
            miri::cli::view::Outcome::Read => Ok(()),
            miri::cli::view::Outcome::Failed => std::process::exit(1),
        };
    }

    let _ = outline;
    let shape = miri::cli::view::shape_for(fn_name, around, public, raw);
    match miri::cli::view::run(path.as_deref(), &shape, format, color_mode) {
        miri::cli::view::Outcome::Read => Ok(()),
        miri::cli::view::Outcome::Failed => std::process::exit(1),
    }
}

/// Apply source edits with re-validation.
#[allow(clippy::too_many_arguments)]
fn patch_file(
    path: PathBuf,
    fn_name: Vec<String>,
    old: Vec<String>,
    new: Vec<String>,
    old_file: Vec<String>,
    new_file: Vec<String>,
    replace_fn: Vec<String>,
    body_file: Vec<String>,
    insert_fn: Vec<String>,
    after: Vec<String>,
    expect_sha: Option<String>,
    check_only: bool,
    dry_run: bool,
    format: Format,
    color_mode: ColorMode,
) -> Result<()> {
    let request = miri::cli::patch::Request {
        functions: fn_name,
        old,
        new,
        old_file,
        new_file,
        replace_functions: replace_fn,
        body_file,
        insert_functions: insert_fn,
        after,
    };
    // A run that names no writable mode writes; --check-only and --dry-run each
    // hold the result back, and asking for both is asking for the stricter one.
    let mode = if check_only {
        miri::cli::patch::Mode::CheckOnly
    } else if dry_run {
        miri::cli::patch::Mode::DryRun
    } else {
        miri::cli::patch::Mode::Apply
    };

    let outcome = match miri::cli::patch::operations(&request) {
        Ok(operations) => miri::cli::patch::run(
            &path,
            &operations,
            expect_sha.as_deref(),
            mode,
            format,
            color_mode,
        ),
        Err(diagnostic) => {
            miri::cli::patch::report_malformed(&path, *diagnostic, format, color_mode)
        }
    };

    match outcome {
        miri::cli::patch::Outcome::Succeeded => Ok(()),
        miri::cli::patch::Outcome::Failed => std::process::exit(1),
    }
}

fn outcome_to_string(outcome: miri::test_runner::Outcome) -> String {
    match outcome {
        miri::test_runner::Outcome::Passed => "passed".to_string(),
        miri::test_runner::Outcome::Failed => "failed".to_string(),
        miri::test_runner::Outcome::Ignored => "ignored".to_string(),
        miri::test_runner::Outcome::ExpectedFailure => "expected_failure".to_string(),
        miri::test_runner::Outcome::UnexpectedPass => "unexpected_pass".to_string(),
        miri::test_runner::Outcome::Crashed => "crashed".to_string(),
        miri::test_runner::Outcome::RunnerFault => "runner_fault".to_string(),
    }
}

fn rejection_reason_to_string(reason: miri::test_runner::RejectionReason) -> String {
    match reason {
        miri::test_runner::RejectionReason::Unparseable => "unparseable".to_string(),
        miri::test_runner::RejectionReason::DeclaresMain => "declares_main".to_string(),
        miri::test_runner::RejectionReason::TopLevelStatements => {
            "top_level_statements".to_string()
        }
        miri::test_runner::RejectionReason::DoesNotCompile => "does_not_compile".to_string(),
    }
}

/// One test's verdict as the envelope carries it.
fn to_json_test_result(
    result: &miri::test_runner::TestResult,
) -> miri::diagnostics::json::JsonTestResult {
    let failure = result.failure.as_ref();
    let field =
        |pick: fn(&miri::test_runner::AssertionFailure) -> Option<String>| failure.and_then(pick);

    // Signal-killed tests carry the code in the TestResult, not in failure
    let code = failure
        .map(|f| f.code.clone())
        .or_else(|| result.code.clone());

    miri::diagnostics::json::JsonTestResult {
        path: result.path.clone(),
        name: result.name.clone(),
        outcome: outcome_to_string(result.outcome),
        detail: result.detail.clone(),
        code,
        line: failure.and_then(|f| f.line),
        column: failure.and_then(|f| f.column),
        expression: field(|f| f.expression.clone()),
        expected: field(|f| f.expected.clone()),
        actual: field(|f| f.actual.clone()),
        difference: field(|f| f.difference.clone()),
        message: field(|f| f.message.clone()),
    }
}

/// Build DiagnosticsEnvelope for test results in JSON format.
fn build_test_envelope(
    summary: &miri::test_runner::TestSummary,
    elapsed_ms: u64,
    exit_code: i32,
) -> DiagnosticsEnvelope {
    let json_results = summary.results.iter().map(to_json_test_result).collect();

    let json_rejected = summary
        .rejected_files
        .iter()
        .map(|rf| miri::diagnostics::json::JsonRejectedFile {
            path: rf.path.clone(),
            reason: rejection_reason_to_string(rf.reason),
        })
        .collect();

    // A file that would not compile carries the compiler's own diagnostics, so
    // they travel where a consumer already reads them: the same `diagnostics`
    // array `check` fills, with the same `help` and the same `repair`.
    let mut diagnostics: Vec<_> = summary
        .rejected_files
        .iter()
        .flat_map(|rf| rf.diagnostics.iter().cloned())
        .collect();

    // The warnings and notes compiling the test files raised follow the errors
    // of the files that would not compile, and never make the run red.
    diagnostics.extend(
        summary
            .notices
            .iter()
            .map(|notice| notice.diagnostic.clone()),
    );

    // A run that discovered nothing is refused under a code, and the refusal
    // reaches a consumer where every other one does.
    if let Some(diagnostic) = summary.empty_run_diagnostic() {
        diagnostics.push(miri::error::diagnostic::to_json(&diagnostic, "", None));
    }

    let json_summary = miri::diagnostics::json::JsonTestSummary {
        total: summary.total,
        passed: summary.passed,
        failed: summary.failed,
        ignored: summary.ignored,
        results: json_results,
        rejected_files: json_rejected,
        files_read: summary.census.files_read,
    };

    DiagnosticsEnvelope::new(JsonCommand::Test, summary.is_green(), diagnostics)
        .with_duration_ms(elapsed_ms)
        .with_tests(json_summary)
        .with_exit_code(exit_code)
}

fn run_tests(
    path: Option<PathBuf>,
    filter: Option<String>,
    format: Format,
    dir: Option<PathBuf>,
    timeout: u64,
    color_mode: ColorMode,
) -> Result<()> {
    let start = std::time::Instant::now();
    // A run names one file or one directory. `--dir` is the older spelling of
    // the directory form and clap keeps the two apart, so at most one is set.
    let target = path.or(dir).unwrap_or_else(|| PathBuf::from("."));

    // A path that is not there discovers no tests, and a run of no tests is
    // green. Reporting that would answer a mistyped path with a passing suite,
    // so the path is checked before anything is discovered.
    if !target.exists() {
        let diagnostic = miri::cli::source::missing(&target);
        miri::cli::source::report_unreadable(
            &target,
            &diagnostic,
            JsonCommand::Test,
            format,
            color_mode,
        );
        std::process::exit(1);
    }
    let limit = (timeout > 0).then(|| std::time::Duration::from_secs(timeout));
    let summary = miri::test_runner::run_tests(&target, filter.as_deref(), limit)?;
    let elapsed_ms = start.elapsed().as_millis() as u64;

    // Compute exit code once: a run that did not happen takes priority over one
    // that happened and disagreed with its assertions. A rejected file and a
    // run that discovered nothing are both the former — no test executed — so
    // they share the incomplete-run code, apart from the failure code that
    // means the tests ran.
    let exit_code = if !summary.rejected_files.is_empty() || summary.discovered_nothing() {
        2 // No test was built, so none has a verdict
    } else if summary.failed > 0 {
        1 // Tests failed
    } else {
        0 // All green
    };

    if format == Format::Json {
        let envelope = build_test_envelope(&summary, elapsed_ms, exit_code);
        let output = miri::cli::serialize_envelope(&envelope);
        println!("{}", output);
    } else {
        for notice in &summary.notices {
            eprintln!("{}", notice.rendered);
        }
        print!("{}", miri::test_runner::report::format_pretty(&summary));
    }

    if exit_code != 0 {
        std::process::exit(exit_code);
    }

    Ok(())
}

/// Check determinism of a file: build twice and verify artifacts are identical.
fn check_determinism(
    path: PathBuf,
    build_options: BuildOptions,
    format: Format,
    verify_mir: bool,
    color_mode: ColorMode,
) -> Result<()> {
    match miri::cli::determinism::run(&path, format, verify_mir, color_mode, &build_options) {
        miri::cli::determinism::Outcome::DeterministicArtifacts => Ok(()),
        miri::cli::determinism::Outcome::NonDeterministicArtifacts => std::process::exit(1),
        miri::cli::determinism::Outcome::BuildFailed => std::process::exit(1),
    }
}

fn skill_command(cmd: SkillCommand, color_mode: ColorMode) -> Result<()> {
    let outcome = match cmd {
        SkillCommand::List { format } => skill::run_list(format, color_mode),
        SkillCommand::Show { name, format } => skill::run_show(&name, format, color_mode),
        SkillCommand::Install {
            names,
            agent,
            target,
            force,
            format,
        } => skill::run_install(&names, agent, &target, force, format, color_mode),
    };

    if outcome == skill::Outcome::Failed {
        std::process::exit(outcome.exit_code());
    }
    Ok(())
}
