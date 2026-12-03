// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use clap::{ArgAction, ArgGroup, Parser, Subcommand};
use std::path::PathBuf;

use crate::cli::version::version_ref;
pub use crate::codegen::{BuildTarget, CpuBackend};
pub use crate::pipeline::Listing;

/// Output format for commands (pretty-printed or JSON).
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Pretty-printed output (default).
    #[default]
    Pretty,
    /// JSON-formatted output.
    Json,
}

/// Color output mode.
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorMode {
    /// Detect color support based on whether stderr is a TTY (default).
    #[default]
    Auto,
    /// Always emit ANSI color codes.
    Always,
    /// Never emit ANSI color codes.
    Never,
}

impl From<ColorMode> for crate::error::format::ColorChoice {
    fn from(mode: ColorMode) -> Self {
        match mode {
            ColorMode::Auto => crate::error::format::ColorChoice::Auto,
            ColorMode::Always => crate::error::format::ColorChoice::Always,
            ColorMode::Never => crate::error::format::ColorChoice::Never,
        }
    }
}

/// Agent configuration flavor for skill installation.
///
/// Specifies where skills are installed based on which agent tool uses them:
/// - `claude` → `.claude/skills/<name>/SKILL.md` (Claude Code reads this path)
/// - `agents`, `cursor`, `codex` → `.agents/skills/<name>/SKILL.md` (vendor-neutral path used by Cursor, Codex, OpenCode, Windsurf, Gemini CLI)
/// - `generic` → `skills/<name>/SKILL.md` (generic project-local path)
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentFlavor {
    /// Claude Code (`claude` tool)
    #[default]
    Claude,
    /// Vendor-neutral agents path (used by Cursor, Codex, OpenCode, Windsurf, Gemini CLI)
    Agents,
    /// Cursor (alias for `agents` path)
    Cursor,
    /// Codex (alias for `agents` path)
    Codex,
    /// Generic project-local path
    Generic,
}

/// Top-level CLI argument definition parsed by clap.
#[derive(Parser, Debug)]
#[command(
    name = "miri",
    version = version_ref(),
    about = "Miri Compiler",
    author = "Slavik Shynkarenko <slavik@slavikdev.com>",
    long_about = "Miri Compiler - a modern, GPU-first, statically-typed programming language.\n\n\
Recommended loop: `miri check FILE --format json` -> edit (`miri fix FILE --apply --yes` where a \
diagnostic carries a repair) -> `miri test`. `miri view --type NAME --public` lists what a type \
offers. The full guide is the miri-lang skill pack (`miri skill install`).\n\n\
Global options:\n\n\
--verify-mir: Run the MIR verification pass after RC insertion, checking RC invariants \
(StorageLive/Dead balance, no RC ops on parameters) and that every copy of a gpu-resident \
binding to the host is fenced by a readback. Disabled by default. Also enabled by \
setting MIRI_VERIFY_MIR to any non-empty value in the environment.\n\n\
--color: Control ANSI color codes in diagnostic output. `auto` (default) detects TTY and emits \
colors only if stderr is a terminal. `always` forces color codes on; useful for piping to \
another tool that supports them. `never` disables all color codes. Note: JSON format \
(`--format json`) never emits ANSI codes regardless of this setting."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    #[arg(short, long, action = ArgAction::Count, global = true, help = "Increase verbosity level", help_heading = "Global options")]
    pub verbose: u8,

    #[arg(
        long,
        global = true,
        help = "Verify RC invariants after RC insertion",
        help_heading = "Global options"
    )]
    pub verify_mir: bool,

    // The variants are named in the help text rather than enumerated by clap:
    // this flag is repeated on every subcommand, and a six-line value listing
    // there is documentation a tool pays for on every command it reads.
    #[arg(
        long,
        value_enum,
        default_value_t = ColorMode::Auto,
        global = true,
        help = "ANSI color in diagnostics: auto, always, never",
        help_heading = "Global options",
        hide_possible_values = true
    )]
    pub color: ColorMode,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Run a Miri source file
    Run {
        /// Path to the Miri source file to run
        #[arg(required = true)]
        path: PathBuf,

        /// Build in release mode: optimized code, as `--opt-level 3`, without
        /// the runtime checks (`MIRI_HEAP_GUARD`, `MIRI_LEAK_CHECK`). Use it
        /// for anything you time
        #[arg(long)]
        release: bool,

        /// Build for a profiler: release code, as `--release`, keeping a frame
        /// pointer in every function so a profiler that walks frame pointers
        /// sees every caller
        #[arg(long)]
        profile: bool,

        /// Optimization level (0-3): 0 does not optimize, 1-3 optimize for
        /// speed. Defaults to 3 with `--release` and 0 without
        #[arg(long, value_name = "LEVEL", value_parser = clap::value_parser!(u8).range(0..=3))]
        opt_level: Option<u8>,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,

        /// Run the program in the reference interpreter instead of compiling
        /// it: every step is checked, and a release past a value's last
        /// reference, a touch of freed memory or an arithmetic fault stops
        /// the run at the MIR statement that did it. The program's output is
        /// written as it runs, so `--format json` does not apply
        #[arg(long, conflicts_with_all = ["release", "profile", "opt_level"])]
        interp: bool,

        /// Arguments to pass to the program
        #[arg(last = true)]
        program_args: Vec<String>,
    },

    /// Profile a Miri program: run it sampled, and report its hottest lines
    ///
    /// Builds the program as `--profile` does, runs it with `program args`
    /// while the runtime samples its CPU time, and charges each sample to
    /// the source line it was taken on (self time) and to every line of its
    /// stack (inclusive time). The program's own output passes through; the
    /// report follows it on stderr, or, with `--format json`, goes into the
    /// envelope's `profile` member. Runs on macOS and Linux, on aarch64 and
    /// x86-64.
    Profile {
        /// Path to the Miri source file to profile
        #[arg(required = true)]
        path: PathBuf,

        /// How many lines, and runtime functions, the report lists
        #[arg(long, value_name = "N", default_value_t = crate::cli::profile::DEFAULT_TOP)]
        top: usize,

        /// Samples per second of CPU time (1-10000). The kernel may deliver
        /// fewer: macOS caps its profiling timer near 100-150 Hz
        #[arg(long, value_name = "RATE", default_value_t = crate::cli::profile::DEFAULT_HZ,
              value_parser = clap::value_parser!(u32).range(1..=crate::cli::profile::MAX_HZ as i64))]
        hz: u32,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,

        /// Arguments to pass to the program
        #[arg(last = true)]
        program_args: Vec<String>,
    },

    /// Build a Miri source file
    Build {
        /// Path to the Miri source file to build
        #[arg(required = true)]
        path: PathBuf,

        /// Output path for the build artifact
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Build in release mode: optimized code, as `--opt-level 3`, without
        /// the runtime checks (`MIRI_HEAP_GUARD`, `MIRI_LEAK_CHECK`). Use it
        /// for anything you time
        #[arg(long)]
        release: bool,

        /// Build for a profiler: release code, as `--release`, keeping a frame
        /// pointer in every function so a profiler that walks frame pointers
        /// sees every caller, and writing the line map `--emit lines` writes
        #[arg(long)]
        profile: bool,

        /// Optimization level (0-3): 0 does not optimize, 1-3 optimize for
        /// speed. Defaults to 3 with `--release` and 0 without
        #[arg(long, value_name = "LEVEL", value_parser = clap::value_parser!(u8).range(0..=3))]
        opt_level: Option<u8>,

        /// CPU backend to use for code generation
        #[arg(long, value_enum, default_value_t = CpuBackend::Cranelift)]
        cpu_backend: CpuBackend,

        /// Build target. `native` (default) emits an executable for the host
        /// platform. `web-gpu` emits a browser-runnable HTML bundle that
        /// dispatches `gpu fn` kernels through WebGPU/WGSL.
        #[arg(long, value_enum, default_value_t = BuildTarget::Native)]
        target: BuildTarget,

        /// Also write an intermediate form beside the executable, as
        /// `<out>.mir`, `<out>.clif` or `<out>.lines`, the source line each
        /// run of machine code came from; repeat for more than one
        #[arg(long, value_enum, value_name = "FORM")]
        emit: Vec<Listing>,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Check a Miri source file for errors (type-check only, no code generation)
    Check {
        /// Path to the Miri source file to check
        #[arg(required = true)]
        path: PathBuf,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Watch a file and re-check on changes
    Dev {
        /// Path to the Miri source file to watch
        #[arg(required = true)]
        path: PathBuf,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Run each program compiled and in the reference interpreter, and
    /// report every one whose output or ending differs
    ///
    /// The two engines run the same MIR, so a difference is a compiler bug;
    /// the interpreter checks every step, so it says which side is wrong.
    /// A path may name a program or a directory of them. A program the
    /// interpreter does not run yet, or that does not compile, is listed as
    /// not compared, with the reason. Exits 1 when any program diverges.
    Difftest {
        /// The programs, or directories of them, to run on both engines
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },

    /// Explain a diagnostic code or list all codes in the registry
    #[command(group = ArgGroup::new("explain_mode").required(true).multiple(false))]
    Explain {
        /// Diagnostic code to explain (e.g. MER_TYP_010)
        #[arg(group = "explain_mode")]
        code: Option<String>,

        /// List all diagnostic codes in the registry
        #[arg(long, action = ArgAction::SetTrue, group = "explain_mode")]
        list: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Run tests
    ///
    /// Discovers and executes all `@test` functions under the specified directory or file.
    /// Exit codes: 0 on success, 1 when a test fails and every discovered file ran,
    /// 2 when no test has a verdict — a file was rejected, or the walk discovered no
    /// `@test` at all and is refused under MER_BLD_025 rather than reported as a pass.
    /// A run that did not happen takes priority over one whose tests disagreed with
    /// their assertions. The JSON envelope's exitCode matches the process status.
    Test {
        /// File or directory to test. Defaults to the current directory.
        /// Mutually exclusive with --dir.
        #[arg(value_name = "PATH")]
        path: Option<PathBuf>,

        /// Filter tests by a substring in the path
        #[arg(long)]
        filter: Option<String>,

        /// Output format for test results
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,

        /// Directory to search for tests (mutually exclusive with positional PATH)
        #[arg(long, conflicts_with = "path")]
        dir: Option<PathBuf>,

        /// Seconds one test may run before it is stopped and reported as
        /// failed, so a test that never ends cannot stall the run. Defaults
        /// to 60; 0 lets every test run for as long as it takes.
        #[arg(long, value_name = "SECONDS", default_value_t = 60)]
        timeout: u64,
    },

    /// Serve JSON-RPC requests over stdin and stdout
    ///
    /// One compiler process answers many requests, so a tool driving the
    /// compiler pays the start-up cost once instead of once per invocation.
    /// This is plumbing for an integration that holds the compiler open — an
    /// editor, or an embedder with no shell. An agent with a shell runs the
    /// recommended loop on the command line instead (see `miri --help`).
    ///
    /// FRAMING. Messages are framed the way a language server frames them: a
    /// `Content-Length: N` header line, then `\r\n\r\n` — that is, a blank
    /// line — then exactly N bytes of UTF-8 JSON. Any other header is skipped.
    /// Line-delimited JSON is not read. A message that is not framed this
    /// way — no `Content-Length` header, input ending inside a message, a body
    /// shorter than it declared — is refused: the session reports it on stderr
    /// under MER_BLD_024 and ends with exit status 1, after answering every
    /// message framed before it. Closing stdin ends the session with exit
    /// status 0.
    ///
    /// HANDSHAKE. Send `{"jsonrpc":"2.0","id":1,"method":"initialize"}` first.
    /// Its reply is where the method list comes from: `capabilities.methods`
    /// names what this build serves, `capabilities.methodSchemas` gives each
    /// method's parameters, and `capabilities.reservedMethods` names what a
    /// later build will serve. A client reads the surface off the session
    /// rather than hard-coding it.
    ///
    /// RESULTS. Every method answers with the envelope its command-line
    /// equivalent prints. A program that fails to compile is a `result`
    /// carrying `ok: false`, not an `error`; the `error` member is for a
    /// request that could not be acted on at all.
    ///
    /// STREAMS. stdout carries nothing but response frames. Everything written
    /// for a person goes to stderr, so a client can read the stream unfiltered.
    ///
    /// EXECUTING A PROGRAM. This session type-checks, explains, repairs, reads
    /// and edits source. It does not run, build or test a program, and no
    /// method will: an integration that has to execute what it compiled shells
    /// out to `miri run`, `miri build`, `miri test` or `miri profile`.
    ///
    /// The whole protocol, with a worked example per method, is in
    /// docs/agent-protocol.md.
    Agent {},

    /// Apply the repairs the compiler recorded for a file
    ///
    /// Without `--apply` the repairs are listed and nothing is written. That
    /// listing is for a person reading before an apply: `miri check --format
    /// json` already carries each diagnostic's repair, edits included, so a
    /// tool reads the check and goes straight to `--apply --yes`.
    Fix {
        /// Path to the Miri source file to fix
        #[arg(required = true)]
        path: PathBuf,

        /// Apply repairs to the source file
        #[arg(long, action = ArgAction::SetTrue)]
        apply: bool,

        /// Confirm applying the repairs. Required by `--apply` when there is no
        /// terminal to confirm at.
        #[arg(long, action = ArgAction::SetTrue)]
        yes: bool,

        /// Allow applying repairs classified as risky (api-changing, target-changing,
        /// or requires-human-review). Without this flag, `--apply` refuses to apply
        /// such repairs.
        #[arg(long, action = ArgAction::SetTrue)]
        allow_risky: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Manage embedded skills for AI agents
    #[command(subcommand)]
    Skill(SkillCommand),

    /// Verify that build artifacts are byte-reproducible
    #[command(subcommand)]
    Determinism(DeterminismCommand),

    /// Read part of a Miri source file or module: one function, an outline,
    /// what can be called on a type, or the file's own bytes
    // Every mode is in one group so that asking for none of them is an error
    // rather than a silent default. The group admits more than one member
    // because `--raw` chooses how a read is rendered rather than what it
    // reads, and pairs with `--fn`; the four that do choose what is read
    // exclude one another directly.
    #[command(group = ArgGroup::new("view_mode").required(true).multiple(true))]
    View {
        /// Path to the Miri source file, or a module name such as
        /// `system.string`. Not needed with `--type` or `--stdlib-root`
        path: Option<String>,

        /// Show one function: its name, or `Class.method` for a method
        #[arg(
            long = "fn",
            value_name = "NAME",
            group = "view_mode",
            conflicts_with_all = ["outline", "type_name", "stdlib_root"]
        )]
        fn_name: Option<String>,

        /// List every declaration's signature, with no bodies
        #[arg(
            long,
            action = ArgAction::SetTrue,
            group = "view_mode",
            conflicts_with_all = ["type_name", "stdlib_root"]
        )]
        outline: bool,

        /// List what can be called on a type: its own members and those it
        /// inherits from a base class or a trait. Without a path, the type is
        /// looked up in the implicit prelude
        #[arg(
            long = "type",
            value_name = "NAME",
            group = "view_mode",
            conflicts_with_all = ["stdlib_root"]
        )]
        type_name: Option<String>,

        /// Print the roots a module name is searched in, highest priority
        /// first, and whether each is present
        #[arg(long, action = ArgAction::SetTrue, group = "view_mode")]
        stdlib_root: bool,

        /// With `--outline` or `--type`, list only the public surface: no
        /// `runtime` bindings and no `private` or `protected` members
        #[arg(long, action = ArgAction::SetTrue, conflicts_with = "fn_name")]
        public: bool,

        /// Narrow `--fn` to the innermost block containing this text
        #[arg(long, value_name = "TEXT", requires = "fn_name")]
        around: Option<String>,

        /// Return the file's own bytes rather than the canonical rendering,
        /// each line behind its source line number and a tab. Alone it reads
        /// the whole file; with `--fn` it reads that declaration
        #[arg(
            long,
            action = ArgAction::SetTrue,
            group = "view_mode",
            conflicts_with_all = ["outline", "type_name", "stdlib_root", "public"]
        )]
        raw: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Rewrite a file to its canonical form
    Fmt {
        /// Path to the Miri source file to format
        #[arg(required = true)]
        path: PathBuf,

        /// Write nothing; print the diff the rewrite would make and exit non-zero if there is one
        #[arg(long, action = ArgAction::SetTrue)]
        check: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Apply source edits with re-validation
    Patch {
        /// Path to the Miri source file
        #[arg(required = true)]
        path: PathBuf,

        /// Function to patch: its name, or `Class.method` for a method (repeatable)
        #[arg(long = "replace-in-fn", value_name = "NAME")]
        fn_name: Vec<String>,

        /// Text to find in the function (canonical form); pairs positionally with --new
        #[arg(long, value_name = "TEXT")]
        old: Vec<String>,

        /// Text to replace it with; pairs positionally with --old
        #[arg(long, value_name = "TEXT")]
        new: Vec<String>,

        /// Read multi-line --old text from a file or stdin (-); pairs positionally with --new-file
        #[arg(long, value_name = "PATH|-")]
        old_file: Vec<String>,

        /// Read multi-line --new text from a file or stdin (-); pairs positionally with --old-file
        #[arg(long, value_name = "PATH|-")]
        new_file: Vec<String>,

        /// Function whose body is replaced: its name, or `Class.method`; its --body-file holds the body alone, without the `fn` line
        #[arg(long, value_name = "NAME")]
        replace_fn: Vec<String>,

        /// Read the text from a file or stdin (-); pairs positionally with --replace-fn or --insert-fn, and holds what that flag says it holds
        #[arg(long, value_name = "PATH|-")]
        body_file: Vec<String>,

        /// Declaration to insert: its name, or `Class.method`; its --body-file holds the whole declaration, `fn` line and body
        #[arg(long, value_name = "NAME")]
        insert_fn: Vec<String>,

        /// Declaration the new one follows; optional, pairs positionally with --insert-fn
        #[arg(long, value_name = "DECL")]
        after: Vec<String>,

        /// Guard against stale state: require this SHA-256 hash
        #[arg(long, value_name = "HEX")]
        expect_sha: Option<String>,

        /// Validate without writing
        #[arg(long, action = ArgAction::SetTrue)]
        check_only: bool,

        /// Print the diff without writing
        #[arg(long, action = ArgAction::SetTrue)]
        dry_run: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },
}

#[derive(Subcommand, Debug)]
pub enum SkillCommand {
    /// List all available skills
    List {
        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Show a skill's content
    Show {
        /// Name of the skill to display
        #[arg(required = true)]
        name: String,

        /// Format for a failure. The skill itself is always written as the
        /// markdown it is, so the output can be redirected into place; this
        /// chooses how a name that is not in the catalogue is reported.
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },

    /// Install one or more skills to an agent's configuration directory
    Install {
        /// Names of skills to install (all skills if empty)
        #[arg()]
        names: Vec<String>,

        /// Agent configuration flavor
        #[arg(long, value_enum, default_value_t = AgentFlavor::Claude)]
        agent: AgentFlavor,

        /// Target root directory for installation
        #[arg(long, default_value = ".")]
        target: PathBuf,

        /// Overwrite locally-modified files without prompting
        #[arg(long, action = clap::ArgAction::SetTrue)]
        force: bool,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },
}

#[derive(Subcommand, Debug)]
pub enum DeterminismCommand {
    /// Check if an input builds deterministically
    Check {
        /// Path to the Miri source file to check
        #[arg(required = true)]
        path: PathBuf,

        /// Build in release mode: optimized code, as `--opt-level 3`, without
        /// the runtime checks (`MIRI_HEAP_GUARD`, `MIRI_LEAK_CHECK`). Use it
        /// for anything you time
        #[arg(long)]
        release: bool,

        /// Build for a profiler: release code, as `--release`, keeping a frame
        /// pointer in every function so a profiler that walks frame pointers
        /// sees every caller, and writing the line map `--emit lines` writes
        #[arg(long)]
        profile: bool,

        /// Optimization level (0-3): 0 does not optimize, 1-3 optimize for
        /// speed. Defaults to 3 with `--release` and 0 without
        #[arg(long, value_name = "LEVEL", value_parser = clap::value_parser!(u8).range(0..=3))]
        opt_level: Option<u8>,

        /// CPU backend to use for code generation
        #[arg(long, value_enum, default_value_t = CpuBackend::Cranelift)]
        cpu_backend: CpuBackend,

        /// Build target. `native` (default) emits an executable for the host
        /// platform. `web-gpu` emits a browser-runnable HTML bundle that
        /// dispatches `gpu fn` kernels through WebGPU/WGSL.
        #[arg(long, value_enum, default_value_t = BuildTarget::Native)]
        target: BuildTarget,

        /// Output format (pretty or JSON)
        #[arg(long, value_enum, default_value_t = Format::Pretty)]
        format: Format,
    },
}
