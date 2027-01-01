# Miri: agent guide

Miri is a GPU-first programming language. This repository holds its compiler (Rust), its runtimes and its standard library (Miri). `SPEC.md` defines the language, `README.md` reports status, and `PRINCIPLES.md` is the engineering standard every change is graded against. Every decision follows Miri's promises (`PRINCIPLES.md` §0.1): when two designs are possible, prefer the one that turns a runtime failure into a compile error with a repair.

This file holds what the code cannot tell you. It stays under 200 lines, and `make audit` checks that. A rule that applies to one part of the tree lives in `.claude/rules/` and is listed under Route.

## Route

| You are working on | Read first |
|---|---|
| Writing Miri: tests, the standard library, examples | `skills/miri-lang/SKILL.md`, `skills/miri-gpu/SKILL.md`, `skills/miri-testing/SKILL.md` |
| The type checker, MIR, code generation, a runtime, the standard library | `.claude/rules/memory-model.md` |
| A performance change | `.claude/rules/optimization-placement.md` |
| `examples/gpu/web/` or `assets/web/` | `.claude/rules/gpu-web-demos.md` |
| `skills/`, `examples/agents/`, the diagnostics schema or the code registry | `.claude/rules/agent-guide-sync.md` |
| `bench/` | `.claude/rules/bench-site-sync.md` |
| A change to which programs the compiler accepts | `.claude/rules/website-examples.md` |
| Layer rules, function size, naming, error handling | the section of `PRINCIPLES.md` your change touches |

Claude Code loads a `.claude/rules/` file when you open a path it names. Any other agent opens the matching row before editing.

## Commands

- Build: `make build`. It also rebuilds the release runtimes, which are the ones the compiler links.
- One test or a group: `cargo test --test integration <name filter>` for a test under `tests/integration/`, `cargo test --test mod <name filter>` for any other.
- The same with the MIR verifiers on: `MIRI_VERIFY_MIR=1 cargo test --test integration <name filter>`.
- The same with every program also run in the reference interpreter and compared, as CI runs it: `MIRI_DIFFTEST=1 cargo test --test integration <name filter>`. It needs the library `make runtimes` builds. A program that differs has a defect in one of the two engines: fix it there. Only a program the interpreter stops in at a gap `tests/interpreter_comparison/pending.rs` already names is listed, under that gap, with `LISTED` raised.
- Format: `make format`. Lint: `make lint`. Mechanical sweep of the principles: `make audit`.
- Full suite: `make test`, both binaries. A pull request's CI runs `mod` alone; the merge queue runs both before anything reaches main (§4).

## 0.1 Planning lives outside this repository

The roadmap is kept in the maintainer's task tracker. Nothing here plans work, and there is no roadmap, plan or TODO file to create. Where the tracker lives is part of the maintainer's local setup.

1. **Find the task before you start.** Work is done against a task. If none exists for what you are about to do, create one first.
2. **Keep the task true.** It is in progress, with the pull request's link, from the first push. Mark it done when the pull request merges, and record what shipped, including every place it differs from what the task asked for.
3. **A follow-up is a new task, never a paragraph under a finished one.** It carries the repro, the key files and acceptance criteria, and the code gets a TODO comment that says what is missing and why.
4. **Look for siblings before filing a defect.** Search the tracker for the same symptom at another position or syntactic form. If two exist, do not file a third: file one task for the shared mechanism and list the instances as its fixtures.
5. **Route a follow-up by the tracker's routing rule.** A defect found while landing a task does not join the milestone you are working in by default.
6. **A decision is the maintainer's.** When the work needs a choice that `SPEC.md` does not already state (what a program means, what is accepted or refused, a spelling, a representation, a public name or diagnostic code), stop. Put the options and a recommendation on the task and wait. Do not pick one and build on it, and do not let a test or a diagnostic settle it by accident.

## 1.1 Finding code

When the `code-review-graph` tools are connected, use them before Grep, Glob or Read: `semantic_search_nodes` and `query_graph` to locate code, `get_impact_radius` and `get_affected_flows` for the blast radius before editing, `query_graph` with `tests_for` to find the tests that cover a definition.

## 3. Conventions the code does not state

- **Parser and AST factory names are nouns.** A function in `src/parser/` or `src/ast/factory/` is named after the grammar non-terminal or node it produces (`fn identifier()`, `fn expr(...)`). Never `parse_*`, `make_*` or `build_*`.
- **The compiler never names a standard-library type.** No library name in compiler dispatch; reach types through the type table and treat the library as user code.
- **No `unwrap()` or `expect()` in library code.** Errors propagate as `Result<T, MiriError>`.
- **Exhaustive `match` on Miri's own enums.** No `_ =>` arm over a domain enum. A new MIR instruction or `Place` variant updates every visitor and backend in the same change.
- **A runtime intrinsic is three edits in one change:** exported in `src/runtime/`, declared in the standard library with the `runtime` keyword, and the runtime rebuilt.
- **Copyright headers** on new files.

`make audit` enforces the mechanical part: layer imports, planning vocabulary, and ratchets on `unwrap`/`expect`, broad `_ =>` arms and functions over 80 lines. Fix new hits; never raise `tools/audit_baseline.json`.

## 3.5 No planning references in tracked files

Comments, docstrings, error messages, test names and documentation describe the code on its own terms. No task, phase or section numbers, no internal document names, no feature codes, no section-banner comments, and no "not finished yet" without saying what is missing and why. `make audit` runs `tools/check_planning_vocabulary.py` over every tracked file.

## 3.6 Which skill to run

Pick the cheapest that fits.

- `miri-task`: the default for a feature or a fix. One agent implements with tests first, reviews its own work, and opens the pull request.
- `miri-panel-task`: only for high-risk work (`PRINCIPLES.md` §8.1) or when the maintainer asks for the panel.
- `miri-audit`: a validation pass over an existing diff or module.
- `miri-reviewer` (agent): one independent review of a diff against its task. Ask it for gaps that affect correctness and tell it to skip style.

If you disagree with a principle, say so in the pull request. Do not silently deviate.

## 4. Verification

Red, green, refactor: a failing test first, the least code that passes it, then cleanup with the tests green. Three tiers, cheapest first:

1. **While iterating:** the smallest tests that cover the change, by name filter.
2. **Before opening the pull request:** `make format`, `make lint`, `make audit`, and the filtered tests for every area you touched. For a memory or MIR change run them with `MIRI_VERIFY_MIR=1`.
3. **CI runs the `mod` binary on the pull request, and the merge queue runs the full suite on the commit it lands.** A change to the programs the compiler builds is checked by `integration`, so run its filtered tests yourself before pushing. Run `make test` yourself only when the change is wide: a default flipped, a layout or ABI change, a visitor contract.

Report the commands you ran and their output, not a summary of them. If a subagent calls a failure pre-existing, re-run that test yourself.

**Done** means the pull request is merged with CI green and the task says what shipped.

## 4.1 Root cause first, for every bug fix

The expensive failure here is the shallow fix: the first plausible symptom is patched, the test goes green, and the real mismatch surfaces a round later.

1. **Reproduce it as a failing test first.** The smallest `.mi` snippet or unit test that fails with the reported symptom.
2. **Check for siblings (§0.1 rule 4).** The same symptom at other positions means the fix belongs in the mechanism they share, not at this position.
3. **Trace the whole path** (lexer, parser, type checker, MIR, code generation, runtime, library) to the first place behaviour diverges from intent. Do not stop at the first stage that looks wrong.
4. **State the cause and the evidence before editing:** "the bug is X at `file:line`, proven by Y". If more than one cause is plausible, disprove the others.
5. **Fix at that layer.** A fix that moves the symptom is a second bug in waiting.

## 5. Workflow

1. **Blast radius first.** Before flipping a default or removing a load-bearing import, list every dependent test, fixture and call site and update them in the same pass.
2. **One stage at a time.** Finish one stage with passing tests before the next. Split a large refactor into chunks of about five files, building and testing after each.
3. **After a mechanical transform** (a `sed`, a mass rename, an import sweep), re-read the affected files and build.
4. **`SPEC.md` and the stage READMEs are where branches collide.** Touch them only when what they state changes, and keep the edit to the sentence that changed. Detail about one pass or one verifier rule belongs in that module's docs.
5. **Temporary files** go in `/tmp/`.
6. Reply in unified diff form. No file rewrites unless asked. No trailing summary.

### Landing: one task, one branch, one pull request

- **Start in a worktree.** `claude -w <task-slug>` creates `.claude/worktrees/<task-slug>/` on a new branch from `origin/main`. Never commit on `main`.
- **Commit early on the branch.** A committed tree cannot be wiped. Stage the files you touched by name.
- **Commit message:** an emoji and a conventional prefix on the subject (`🐛 fix:`, `📋 docs:`), and a body that says why the change is right. Close with the `Claude-Session:` trailer when the session provides one.
- **When tier 2 is green:** `git push -u origin HEAD`, then `gh pr create` with the template filled in. A pull request that makes no decision (§0.1, rule 6) may be set to merge when CI passes: `gh pr merge --squash --auto` puts it in the merge queue. One that lists a decision waits for the maintainer's review. If auto-merge is not enabled for the repository, leave the pull request open and report its link.
- **A red CI run is yours.** Fix it on the branch. When the branch falls behind, rebase on `origin/main`.
- **Local files that git ignores** reach a worktree only if `.worktreeinclude` lists them. Anything else that is ignored exists in the main checkout alone: read it there and never edit a copy.
- **Website work runs in the main checkout**, on a branch made with `git switch -c`. The `.claude/rules/` files for it say why.

`.claude/settings.json` enforces three rules, so they are not yours to weigh: `git stash` is blocked (popping it can pop the maintainer's own stash), `git add -A` and `git add .` are blocked, and a subagent may run only read-only git commands. Subagents have wiped uncommitted work by reverting their way out of a compile error; after one finishes, check `git status --short` against the files you expected. The same file formats a Rust file after each edit.

## 6. Roadblocks

- **Linker errors after adding an intrinsic:** it is not exported in `src/runtime/core`, or not declared with `runtime` in the library.
- **A runtime change that seems to have no effect:** the compiler links the release runtime. `make build` and `make test` rebuild it; a bare `cargo build` does not.
- **The type checker loops:** inference needs a termination condition, especially through generics.
- **A test fails for you but not in CI, or the reverse:** suspect the environment first (`TMPDIR`, a GPU adapter, link order).
- **A website gate that "passed" in a worktree or in CI** skipped. It only runs where `../miri-lang.org` exists.
