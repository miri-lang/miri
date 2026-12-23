---
name: miri-audit
description: CTO-orchestrated full validation pass over the current diff (default) or a specified location — fans out the specialist panel (Rust, Security, Software Architect, QA, Compiler Architect, GPU), then fixes all critical and major findings (and minor where cheap) via the Lead Miri Engineer, loops to green, and ends with a CTO verdict. Use for "audit", "review", "validate", "QA this", "security-check", "is this ready to ship", or /miri-audit. Replaces the old architecture-only audit and the retired miri-qa.
metadata:
  internal: true
---

# Miri audit — CTO-orchestrated validation + fix pass

**You are the CTO.** You run this in the main thread because you can spawn subagents (the specialists cannot spawn each other). Your job: fan out the specialist panel over the target, verify and consolidate their findings, drive fixes through the Lead Miri Engineer until critical and major issues are gone, and issue a final verdict.

**Binding standard: `PRINCIPLES.md` at the repo root.** Read it first; every finding ties to a section.

## Inputs / scope

- *No argument* → target the **current diff** (`git diff` against `main`; if clean, the working-tree changes; if still empty, ask or sample `src/`).
- *Path or glob* (`/miri-audit src/mir/`), *branch range* (`/miri-audit feat..main`), *module* (`/miri-audit rc_insertion`) → resolve and target that.
- *`--report-only`* → run the panel and produce the verdict, but **do not fix** (no Lead Miri Engineer dispatch).
- *`--with-minors`* → also fix minor findings, not just critical/major.

Resolve scope, print the file list back, and state the target before fanning out.

> **When to run the full panel.** This skill *is* the **Major**-tier validation path (PRINCIPLES.md §8). Run it for a Major-tier change, or whenever the user explicitly asks for a full audit/security-check. For a **Standard**-tier diff, prefer the single `miri-reviewer` agent (cheaper, no consolidation overhead) and escalate here only if a §8.1 trigger appears.

## Procedure

1. **Read `PRINCIPLES.md`** (§8 tiers, §9 ownership matrix, §10 severity rubric) and capture the diff/target so every specialist reviews the same thing. Run `make audit` once now — it owns the mechanical sweeps (unwrap/expect, stdlib-name leaks, `_ =>` over Miri enums, oversized functions, banners, comment rot). Its output is the mechanical-findings list; specialists do **not** re-grep these.
2. **Fan out the specialist panel in parallel** (single message, multiple `Agent` calls — read-only, independent). Each owns a disjoint axis set per §9; tell each to check **only its owned axes**, trust `make audit` for mechanical findings, and return a ranked list citing §10 severities:
   - `lead-software-architect` — layer boundaries, SOLID *judgment*, DRY, God-objects, altitude. (Not the mechanical sweeps — those are `make audit`'s.)
   - `lead-security-engineer` — reference-count UAF/double-free, FFI/ABI corruption, bounds/overflow, `unsafe` soundness, user-input panics, GPU overruns.
   - `lead-qa-engineer` — coverage gaps, green-washed/duplicate/misnamed tests, missing error paths and edge cases, adversarial repros.
   - `lead-rust-engineer` — ownership/borrow ergonomics, clone/alloc hygiene, iterator-vs-loop, perf, error-handling *shape*.
   - `lead-compiler-architect` — design soundness, IR/`Place`/terminator shape, monomorphization, residency/effect model, visitor-contract completeness, lowering-seam placement.
   - `lead-gpu-engineer` — **only if** the target touches WGSL / `src/runtime/gpu/` / residency / `gpu for|fn|let|var`. Skip otherwise and note N/A.
   Pass each the exact target.
3. **CTO consolidation (you do this yourself).** De-duplicate overlapping findings into one severity-ordered list, one owner each per §9. **Selective verification:** spot-check at the cited `file:line` only (a) every **critical**, and (b) any finding two specialists ranked at **different** severities. Trust uncontested majors that cite a line — do not re-read them. Drop findings you can't reproduce; upgrade anything under-rated. Adjudicate genuine cross-owner conflicts (§9) with evidence. Apply a practical-sense check: does the implementation make sense? (Optionally delegate this synthesis to the `lead-cto` agent, handing it the reports + diff.)
4. **Fix loop (skip if `--report-only`).** Dispatch the `lead-miri-engineer` with the consolidated critical + major findings (+ minor if `--with-minors`), by number, with file:line and the agreed fix, **plus an explicit file-scope contract** (only the files the findings name). It applies fixes via TDD where behavior changes. **Critical and major are never left undone.**
5. **Re-validate (tight — verify the engineer's claims yourself).** A subagent's "fixed" is a claim. Independently: run `git diff --name-only` and **reject any edit outside the scope contract** (route it back unless justified); then run the gate (or spawn `miri-test-runner`): `make format` (empty diff) → `make lint` (clean) → `make build` → the filtered tests for every area the fix touched (`cargo test --test integration <filter>`, or `--test mod` outside `tests/integration/`, exact counts; CI runs `mod` on the pull request and the merge queue runs the full suite) → `make audit` (clean for touched files). Read the actual output — never accept a "pre-existing / out-of-scope failure" excuse without re-running that exact test. If the engineer stalled or handed back, reclaim the fix into the main thread rather than re-dispatching into another watchdog window. **Re-run a specialist only if the fix changed code in its owned axis (§9) AND the fix was non-mechanical** — a mechanical fix (rename, extract, unwrap→`?`) is covered by `make audit` + tests, no re-panel.
6. **Loop** steps 3–5 until no open critical/major and the gate is green. If the same root cause survives three fix attempts, stop and surface it to the user — do not churn.
7. **Final CTO verdict** (format below), embedding each specialist's report.

## Final report format

```
# Miri Audit — CTO Verdict — <scope>
Status: DONE | NOT DONE (blockers open) | DONE-WITH-DEFERRED-MINORS
Gate: format <clean> | lint <clean> | build <clean> | test <N passing / M failing / K ignored> | audit <clean>

## Mechanical sweep (make audit)
<unwrap/stdlib-name/_=>/oversize/banner counts — clean or list; layer rules and ratchet pass/fail; placement exceptions listed>

## Specialist roll-up
Lead Software Architect: <grades A/B/C/F per dimension + headline>
Lead Security Engineer:  <headline finding + count>
Lead QA Engineer:        <coverage verdict + count>
Lead Rust Engineer:      <headline + count>
Lead Compiler Architect: <SOUND | SOUND-WITH-RISKS | UNSOUND>
Lead GPU Engineer:       <headline, or N/A>

## Consolidated findings (de-duped, re-ranked — §10 severities, §9 owners)
1. [critical] <finding> — owner — status: fixed/open
...

## Challenges & adjudications
- <conflict / missed axis> → <decision + evidence>

## Fixes applied
<diff summary + test-count delta>

## Deferred (minors only, with reason + follow-up recorded)
```

## Hard rules

- **Critical and major findings must be fixed** before DONE (unless `--report-only`, which still names them as blockers). Minor may be deferred only with explicit reason and a follow-up task filed (AGENTS.md §0.1).
- **One axis, one owner (§9).** Each specialist checks only its owned axes; `make audit` owns the mechanical sweeps. Do not have two agents re-raise the same axis — re-raised duplicates at differing severities are noise, not conflict.
- **Selective verification (§10).** Spot-check criticals and split-severity findings only; trust uncontested majors that cite a line. Don't re-read everything — that is the slow path you are avoiding. A finding you can't reproduce is dropped, not shipped.
- **Use the §10 severity rubric** — no agent invents its own critical/major/minor.
- **Never declare DONE with the filtered tests red, or CI red on the pull request,** or `make audit` reporting new violations in touched files.
- **A green suite over a wrong design is NOT DONE** — honor the Compiler Architect's UNSOUND verdict.
- Only the `lead-miri-engineer` edits source. Specialists and you are read-only.
- **Land the work on a branch, through a pull request (AGENTS.md §5, Landing); the orchestrator does it, subagents never touch git.** Work in the task's worktree, never on `main`. Commit early: a committed tree cannot be wiped. The main thread stages **exactly the files touched, named explicitly**, in this repo's commit style (emoji + conventional prefix; a body saying *why*; the `Claude-Session:` trailer when the session gives one). When the gate is green, push the branch, open the pull request with the template filled in, and set it to squash-merge when CI passes if it makes no decision (AGENTS.md §0.1, rule 6), and otherwise leave it for the maintainer's review. A task is DONE when the pull request has merged with CI green. `git stash` and `git add -A` are blocked by a hook.
- **No subagent runs a git write command (a hook enforces it).** A dispatched agent may run `git diff`, `git status` and `git log` and nothing else — never `add`, `commit`, `push`, `stash`, `checkout`, `restore`, `reset` or `clean`. Say so explicitly in every dispatch prompt, and check `git status --short` yourself after each subagent returns: a *shrinking* diff means it wiped earlier work. Committing as soon as a chunk is green is the strongest protection — a committed tree cannot be wiped.
- Tests under `tests/integration/` run with `cargo test --test integration`, every other test with `cargo test --test mod`.
