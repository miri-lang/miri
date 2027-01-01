# Miri Engineering Principles

This document is the **binding standard** for every change to the Miri compiler. It is referenced by `AGENTS.md`, the `miri-task` and `miri-audit` skills, and the `miri-reviewer` agent. If something in this file conflicts with a tutorial, a Stack Overflow answer, or your prior habit, this file wins.

The goal is not to recite Uncle Bob. The goal is to make the rules **operational**: every principle below has a *trigger* (when it applies), a *check* (how you verify it), and a *Miri-specific example*.

---

## 0. Reading guide

- **MUST / NEVER** — non-negotiable. A change violating these is rejected at review.
- **SHOULD** — strong default. Deviation requires a one-line justification in the PR description.
- **CONSIDER** — judgment call. Document the decision when the answer is non-obvious.

Every section ends with a **Self-check** block. The `miri-audit` skill grades a target against these.

---

## 0.1 Miri's promises (the direction every decision takes)

Miri's compiler is the harness: it exists to make a program that compiles a program that keeps working. Three promises follow, and every language, compiler, runtime and standard-library decision is judged against them.

1. **If the program compiles, it is as correct as the compiler can make it.** The compiler catches a bug at the earliest stage that can see it: a mistake it could have refused is never left to show up at run time.
2. **If the program compiles, there are no memory surprises.** No use after free, no double free, no leak, no out-of-bounds read or write, on any target.
3. **The standard library and the built-ins never cause a runtime error.** They do not panic or trap: an operation that can fail on some inputs says so in its type (`T?`, `Result<T, E>`), and the caller decides what failure means.

**On the GPU the promises hold without exception.** A kernel fault is the hardest bug a user can meet: it is silent, reported late or not at all, and far from the line that caused it. A compiler that catches these before the kernel ever runs is the reason to write kernels in Miri rather than elsewhere, so device code gets the strictest reading of every rule here: nothing is clamped, wrapped or ignored on the device that the host would refuse or report, and a failure the compiler can see in a kernel is refused before the kernel is built.

**How a decision follows from them (MUST):**
- Between two designs, prefer the one that moves a failure from run time to compile time, or removes it. A silent wrong answer is the worst outcome, a runtime error the next worst, a compile error with a repair the best.
- No implicit defaults that can be silently wrong: a behaviour that is right only sometimes (identity equality, an address hash, a guessed type) is not supplied by default; the program states it, or the compiler refuses with help that says what to write.
- Be pragmatic about how the strictness feels, not about whether it is there: a refusal carries help naming the fix, rules are the same on every target, and strictness that prevents no runtime issue is not added.
- When an existing behaviour breaks a promise, it is a bug to fix, not a precedent to copy: whatever the compiler could have refused but lets through to run time is a bug.

**Known violations** — bugs, not accepted behaviour; each is fixed by moving the failure into the type or to compile time: reading a missing map key with `m[k]` (the decided fix: the read compiles only where the key is proven present, and `m.get(k)` answers an optional), indexing a list or array out of range, integer overflow and division by zero, and stepping a `String` that is not one character (`MER_RT_019`). Two more fail silently, which is worse than stopping: `insert` at an index out of range does nothing, and indexing a `String` out of range gives an empty string.

**Self-check:**
- [ ] Could this failure be caught at compile time instead of run time? If so, it is.
- [ ] Does anything new in the stdlib or the runtime trap or panic on some input? If so, its type says it can fail instead.
- [ ] Does a default here ever give a silently wrong answer? If so, it is not a default.

---

## 1. Clean Architecture: the pipeline is the architecture

Miri's architecture is a *pipeline of pure transformations* with an inner core (semantics) and outer rings (text, machine code, OS). The **dependency rule** is non-negotiable: dependencies point inward.

```
  ┌──────────────────────────────────────────┐
  │ outer  ─►  text ↔ Lexer ↔ Parser         │
  │         ─►  AST                          │
  │   inner ►   Type Checker ◄─ stdlib (.mi) │
  │         ─►  MIR + optimization (RC insertion) │
  │         ─►  Codegen (Cranelift / LLVM)   │
  │ outer  ─►  Runtime FFI ↔ OS              │
  └──────────────────────────────────────────┘
```

### 1.1 Layer rules (MUST)

- **Lexer** knows only bytes → tokens. It does not know about `Type`, `Mir`, or stdlib names.
- **Parser** knows only tokens → AST. It does not know about types, MIR, or codegen.
- **Type checker** knows AST + the user's stdlib `.mi` files. It does **not** import codegen, MIR optimization, or runtime symbols.
- **MIR** knows AST + types. It does **not** know about Cranelift `Value`, LLVM `IntPredicate`, or OS calls.
- **Codegen** knows MIR + a backend SDK. It does **not** mutate AST, modify the type table, or re-parse source.
- **Runtime** is an *independent crate*. It does not link the compiler. The compiler talks to it only through the FFI declared in stdlib `.mi` files with the `runtime` keyword.
- **Stdlib (`.mi` files)** is treated as user code. The compiler MUST NOT hardcode any stdlib type name, method name, or module path in branching logic. (Special-casing `List`, `Set`, `Option`, etc. is the most common architectural sin in this repo — flag and refuse.)

### 1.2 Cross-layer communication (MUST)

- Inter-layer types live in the inner layer and are *re-exported* outward. Not the other way around.
- A struct defined in `mir/` MUST NOT contain a field of a type defined in `codegen/`.
- Errors flow outward as `MiriError` (typed) — never as `String`, never as `panic!`, never as a Cranelift error leaked to the parser.

### 1.3 Self-check

- [ ] No `use crate::codegen::*` inside `src/type_checker/` or `src/mir/`.
- [ ] No stdlib type name appears as a string literal in compiler control flow (search: `"List"`, `"Set"`, `"Option"`, `"Map"`, `"String"` inside `src/` excluding `src/stdlib/`).
- [ ] No `panic!` / `unwrap` / `expect` in library code (`src/` excluding tests and `main.rs` argument parsing).
- [ ] Every new MIR variant is updated in **every** visitor (`rc_insertion.rs`, codegen, analysis passes) — no wildcard arm swallows it.
- [ ] No new field on `Body` keyed by block or statement index (§1.4).
- [ ] No new function answering a question another function already answers: is-counted, intrinsic effects, header layout, element identity, drop plan (§1.4).
- [ ] No `crate::ast::expression` import under `src/codegen/`; no `mir::optimization` import under `src/mir/verify/`; no `runtime_fns` import under `src/type_checker/` (`tools/check_layering.py` enforces these; its allow-list names the known debt and the reason each entry still exists).
- [ ] Every duplicate kept for performance carries a `Placement exception:` comment naming the owning stage, the measured gain and the guard test (§1.4).

### 1.4 Optimization placement (MUST)

An optimization changes *where* and *when* a decision is made, so it is the change most likely to put logic in the wrong stage or to make one decision twice. Placement is decided before the code is written: name the stage that owns the decision and the one authority it reads from.

- **Facts live in the IR.** A fact a later stage consumes (an index proven in bounds, a header a loop leaves unchanged, a call that touches no heap, a parameter a callee takes over) is encoded on the IR node it describes: a flag on a `Place`, `Rvalue`, `Statement` or `Terminator`. A `Body` side table keyed by block or statement index is forbidden: a later rewrite keeps the table and loses its meaning, and a backend that ignores the IR stays correct while one that ignores a table does not.
- **One question, one authority.** "Is this value counted", "what does this intrinsic do to its arguments", "where is this header word", "how does this container match its elements", "what does dropping this type release" each have exactly one function or table that answers them, and every stage reads it. A second function answering the same question is a defect even on the day it agrees.
- **Codegen executes plans; it does not decide semantics.** The backend reads MIR and `mir::type_facts`. It does not resolve fields, methods or traits from a `TypeDefinition`, run CFG analyses (dominance, reachability, loop nesting), or read AST expressions. A backend-local pass over the backend's own IR (inlining, slot promotion, block-parameter cleanup) is allowed only when it compensates for a property of that backend, and its module doc names the property.
- **The compiler learns what an intrinsic does from its declaration, never from its name.** A fast path that mirrors a runtime function body is a placement exception (below): it names the runtime function, takes every layout number from the shared layout authority, and has a differential test comparing the inline path with the runtime path.
- **A verifier shares nothing with the pass it checks except specification tables.** It is a second, cruder derivation, and ships a mutation test that injects the defect it guards. Every fact the backend trusts is verified on the bodies the backend receives, after the last MIR rewrite.
- **Pass order is data.** A pass declares what it requires and what it invalidates; the pipeline orchestrates and never transforms.
- **Dead or self-declared-unsound code is deleted in the change that finds it**, together with the IR variants only it produces.

**Placement exception — the only way to keep a violation.** A rule above may be broken only when the change is measured (hot time and peak RSS, before and after, on the benchmark workloads), no placement in the owning stage can deliver the gain, and the site carries a comment beginning `Placement exception:` that names the owning stage, the measured gain, and the test that guards the duplicate. `make audit` lists every such comment, and a reviewer reads them all. An exception without the comment is a violation; a comment without the measurement or the guard test is a violation.

---

## 2. SOLID

Each principle below is interpreted *for compiler infrastructure*, not for hypothetical OOP business apps.

### 2.1 Single Responsibility (SRP) — MUST

A module, struct, or function has one reason to change. In a compiler:

- A `lower_*` function lowers one AST construct to MIR. It does not also type-check or emit code.
- A `check_*` function validates one type rule. It does not mutate the MIR.
- A struct holds the data for one concept (`StructDefinition`, `MirInstruction::Call`, `ReferenceCount`). If two unrelated bools live in the same struct only because they're "always together at the call site", split them.

**Trigger to split**: the function name contains *and*, or the file's table of contents reads like a grab-bag.

**Check**: open the file. Can you summarize its purpose in **one sentence** without "and"? If not, split it.

### 2.2 Open/Closed (OCP) — SHOULD

Pipeline stages are *open* for new AST/MIR/Type variants and *closed* against re-shaping the pipeline orchestrator (`src/pipeline.rs`).

- Adding a new MIR instruction adds a variant + visitor arms — the pipeline driver does not change.
- Adding a new backend (LLVM, future GPU) adds a module under `codegen/`. The codegen *trait* (or dispatcher) is the contract; the driver does not branch on backend identity.

**Anti-pattern**: `if backend == "cranelift" { … } else if backend == "llvm" { … }` inside generic logic. Push the branch into a trait method.

### 2.3 Liskov Substitution (LSP) — MUST (for traits) / informational (for class inheritance)

Trait implementors MUST honor the trait's contract. A `Visitor` impl MUST visit every node the trait promises to visit. A `MiriError` variant MUST preserve span information if the trait says it does.

For Miri language class inheritance: see [Memory: class method dispatch](#) — codegen does not yet resolve inherited methods correctly. Document inherited-method limitations rather than papering over them.

### 2.4 Interface Segregation (ISP) — SHOULD

A consumer should not depend on methods it does not use.

- A type checker analysis that only needs `class_definitions` should not take the whole `TypeContext` by mutable reference. Pass the slice it needs.
- A MIR pass that only reads MIR should accept `&Body`, not `&mut Body`.

### 2.5 Dependency Inversion (DIP) — SHOULD

High-level modules (`pipeline.rs`, `Compiler`) depend on **abstractions** (traits, enums of backends, `Reporter` trait for diagnostics), not concrete implementations.

- Diagnostics: pipeline emits via a trait so tests can swap in an in-memory collector.
- Filesystem: the loader is a trait so a fixture-driven test can feed virtual files.

**Trigger**: a unit test that needs to mock something *cannot* mock it because the dependency is hard-wired. Refactor toward DIP.

### 2.6 Self-check

- [ ] Each function has one verb in its name (`lower_call`, not `lower_and_check_call`).
- [ ] No new `if backend ==` in the pipeline driver.
- [ ] No public function takes `&mut Everything` when it only mutates one field.
- [ ] Tests can construct subjects without booting the full pipeline.

---

## 3. Clean Code

### 3.1 Functions (MUST)

- **Small**. Default ceiling: **40 lines** body. Hard ceiling: **80 lines**. Above 80 → split or justify in the PR.
- **One level of abstraction per function.** Don't mix iterating bytes and emitting MIR in the same function.
- **Argument count ≤ 4.** Above → bundle into a struct (e.g. `CallSiteCtx`).
- **No flag arguments.** A `bool` argument that changes behavior is two functions.
- **No output arguments** other than the explicit Miri `out` parameter convention (which is an *intentional* language feature, not a code smell).
- **Return early.** Guard clauses over nested `if let Some`.

### 3.2 Naming (MUST)

- Functions are **verbs**: `parse_expression`, `lower_call`, `infer_type`, `emit_drop`.
  - **Exception (intentional)**: recursive-descent parser rules in `src/parser/` and AST node constructors in `src/ast/factory.rs` are named after the **grammar non-terminal / AST node they produce** (e.g. `fn identifier()`, `fn expression()`, `fn expr(...)`, `fn class_statement(...)`). The function name *is* the produced noun. Do not rename these to `parse_*` / `make_*` / `build_*` — the convention is a deliberate readability choice that mirrors the grammar. New parser/factory functions follow the same noun convention.
- Types and traits are **nouns**: `MirInstruction`, `Place`, `Visitor`.
- Booleans are **predicates**: `is_resource`, `has_drop`, `needs_out_pointer`.
- Constants are **SCREAMING_SNAKE_CASE**.
- **No abbreviations** unless they're the term of art (`mir`, `rc`, `ast`, `ffi`). Avoid `cfg`, `ctx`, `dst`, `src` when the full word fits — but if the surrounding code uses the abbreviation consistently, follow it.
- **No mental mapping**. `t` is allowed for a single-line closure. It is not allowed for a function-scope variable.

### 3.3 Comments (MUST)

- Default: **no comment**. Code should explain itself.
- Allowed: a comment explaining a *non-obvious* invariant, a workaround for an upstream bug, a Cranelift quirk, or an RC insertion subtlety.
- **NEVER** write a comment that:
  - Restates what the code does (`// increment x`).
  - References a planning document or internal tracking label.
  - Marks ownership (`// added by …`).
  - Is a section banner (`// ── parsing helpers ──`). If a file needs banners, split it.
- Doc-comments (`///`) on public items: yes, when the contract is not obvious from the signature.

### 3.4 Error handling (MUST)

- **NEVER** `unwrap()` or `expect()` in `src/` (library code). Allowed in `tests/`, allowed in `main.rs` for unrecoverable startup failures with a user-friendly message.
- All compiler errors flow as `MiriError` (or the module-local error type that converts into `MiriError`).
- A `?` is the only acceptable shortcut. `let Ok(x) = … else { unreachable!() }` is a panic with extra steps — refuse.
- Runtime intrinsics that can fail return a `MiriResult` or `Option` to Miri code. They never `abort()` silently.

### 3.5 Matching (MUST)

- **Exhaustive `match`** is mandatory for any enum the compiler defines.
- **NEVER** use `_ =>` to cover domain-critical enums (`MirInstruction`, `TypeKind`, `Place::Projection`). The compiler must fail to build when a new variant is added.
- `_ =>` is acceptable only for *open* enums imported from external crates (e.g. `cranelift_codegen::ir::Opcode`) where exhaustiveness is impossible.

### 3.6 Classes & data (SHOULD)

- **Data classes are data.** No methods that reach into another module's state.
- **Behavior lives in traits or free functions.** A `MirInstruction` doesn't lower itself; a `Lowerer` lowers it. (Exception: small data-local helpers like `Place::is_managed()`.)
- **No God objects.** A struct with > 10 fields needs a justification or a split.

### 3.7 Self-check

- [ ] No function in the diff is > 80 lines.
- [ ] No new `unwrap()` / `expect()` in `src/`.
- [ ] No new `_ =>` arm for a Miri-defined enum.
- [ ] No new comment restates code, references a plan, or labels a section.
- [ ] No new file imports a stdlib type name as a string literal.

---

## 4. TDD: Red-Green-Refactor is mandatory

Tests are not a deliverable bolted on after the work. They are the **specification of the work**.

### 4.1 The cycle (MUST)

For every behavior change:

1. **RED** — write a test that captures the new behavior. Run it. Confirm it fails for the *right* reason (not for a typo, not because the test infrastructure broke). Capture the failure message.
2. **GREEN** — write the *minimum* code that makes the test pass. No speculative generality. No "while I'm here" refactors.
3. **REFACTOR** — with tests green, clean up names, extract functions, collapse duplication. Re-run tests after every refactor step.
4. **REPEAT** — next subtask.

The `miri-task` skill gates this cycle. A task is **not done** until each acceptance criterion went through all three phases.

### 4.2 What counts as a test (MUST)

- **Integration tests** under `tests/integration/` are the primary suite. Use the helpers (`assert_runs`, `assert_runs_with_output`, `assert_compiler_error`, `assert_runtime_error`, `assert_runtime_crash`).
- **Unit tests** under `#[cfg(test)] mod tests` are appropriate for pure-function logic (`Place::projection` checks, error formatting, etc.).
- A change *only verified by manual `cargo run`* is **not tested**. Add the test before declaring done.

### 4.3 Test discipline (MUST)

- Every new public function and every changed branch has at least one test covering it.
- Every error path is tested via `assert_compiler_error` or `assert_runtime_error`. "Happy path only" is rejected.
- Test names describe the behavior, not the implementation: `test_list_push_extends_length`, not `test_list_lower_call_intercept`.
- Test files mirror `src/`. Where stdlib lives, tests mirror the same directory structure (`tests/stdlib/collections/list.mi` for `src/stdlib/collections/list.mi`).
- **NEVER** call `panic(...)` inside `src/stdlib/**/*.mi`. Failure must surface via `T?` or `Result<T, E>`.

### 4.4 Test pyramid for Miri

- **Base**: small `.mi` snippets exercising one feature, asserted via the helpers.
- **Middle**: cross-feature interaction tests (generics + collections, RC insertion + nested moves).
- **Top**: end-to-end programs in `tests/integration/programs/` that compile + run and assert stdout.

Skewed pyramids (mostly E2E, no unit) make regressions hard to localize.

### 4.5 Self-check

- [ ] Every changed file has either a corresponding test file or a justification.
- [ ] Every new public function is covered by ≥ 1 test.
- [ ] Every error path is covered.
- [ ] No `panic(...)` inside `src/stdlib/**`.

---

## 5. Miri-specific invariants

These are repeat offenders. They are *not optional* even when the rest of the change is clean.

### 5.1 Reference counting

- A `Copy` of a managed `Place` gets an `IncRef`, whether the projection is empty or not — `place_is_counted` (rc_insertion.rs) walks `Field`/`Index` projections to resolve the projected type (Option, Tuple, custom struct/class fields, closure captures). Enum-variant fields cannot be resolved statically; for those RC insertion falls back to checking whether the *destination* local is managed. The IncRef is balanced by the destination temp's `StorageDead` DecRef. Lowering-emitted temp drops in method intercepts must still guard `emit_temp_drop` with `projection.is_empty()` so an unmanaged field lift never gets a spurious DecRef.
- A new temporary holding a managed value gets a `StorageDead` that translates to `DecRef`.
- Method-dispatch intercepts in `src/mir/lowering/control_flow.rs` MUST follow the established pattern (`length`, `element_at`, `push`, `set`, `insert`).
- Use-after-move checking has one rule in every scope: a call lends, and only a resource argument the callee keeps (its escape summary says so, or the callee cannot be seen into) is consumed. No other type is ever consumed by a call, and no repair suggests a copy.

### 5.2 Runtime / stdlib alignment

- A new intrinsic requires three coordinated edits:
  1. Rust function exported in `src/runtime/core/`.
  2. `runtime "core" fn` declaration in the right `src/stdlib/**/*.mi` file.
  3. Rebuild: `cd src/runtime/core && cargo build --release`.
- The Rust signature MUST match the Cranelift ABI for the parameter types declared in the `.mi` file.
- `out` parameters: scalars use copy-in/copy-out via a caller stack slot; managed types are pointers and need no ABI change.

### 5.3 Stdlib independence

The compiler treats `system.collections.List` exactly the same as a user struct `MyThing`. No paths in `src/` may check for the string `"List"` or `"Set"` or `"Option"` in dispatch logic. This is the single highest-priority architectural rule.

### 5.4 Exhaustive matching across visitors

Adding a `MirInstruction` variant changes the contract of every visitor. Use `grep -rn "MirInstruction::"` to enumerate every site. Any `_ =>` you find that handles `MirInstruction` is a bug — convert it to an exhaustive match.

### 5.5 Self-check

- [ ] All RC insertion-touching changes pass the projection-guard pattern.
- [ ] Runtime rebuilt after any `src/runtime/core/` change.
- [ ] `grep -rn '"List"\|"Set"\|"Option"\|"Map"\|"String"' src/ | grep -v 'src/stdlib'` returns no dispatch-logic hits.
- [ ] No `_ =>` arms over `MirInstruction`, `TypeKind`, or `PlaceElem`.

---

## 6. Smells & antipatterns

Auto-flag in audit if seen:

| Smell | Why it's bad | Fix |
|------|--------------|-----|
| Function > 80 lines | Hides a missing abstraction. | Extract by section. |
| `fn foo_and_bar()` | SRP violation. | Split into `foo()` + `bar()`. |
| `unwrap()` / `expect()` in `src/` | Production panic. | Propagate via `MiriError`. |
| `_ =>` over a Miri enum | Silences future contracts. | Exhaustive match. |
| `if backend == "..."` outside the dispatcher | OCP violation. | Push into trait method. |
| `"List".to_string()` in compiler code | Stdlib coupling. | Reach the type via the type table. |
| `// per §X.Y` / `// task N` | Comment rot. | Delete; trust the PR description. |
| `// ── topic ──` banner | File too big / SRP violation. | Split file. |
| `let x = …; let y = x.clone();` for a managed type, with no RC insertion consideration | UAF or double-free risk. | Audit IncRef/DecRef paths. |
| A test that only calls `assert_runs(...)` with no output assertion | Confirms compilation, not behavior. | Add output / state assertion. |
| Public function with no test | Untested contract. | Add test before merge. |
| `_var` rename to silence unused warnings | Hides dead code. | Delete the binding (or the parameter, if safe). |
| Section comment "removed X" left in source | Comment rot. | Delete it. |
| `Body.<fact>: Vec<…>` keyed by block or statement index | The fact outlives the rewrite that moves it (§1.4). | A flag on the IR node it describes. |
| A second `fn is_*_managed` / `fn *_counted`, or `matches!(name, rt::…)` outside the one effect table | Two authorities drift (§1.4). | Route through the one authority. |
| Codegen resolving a field, method or trait, or walking the CFG | Semantics decided in the backend (§1.4). | Compute the plan in MIR; codegen executes it. |
| An inline mirror of a runtime body with no `Placement exception:` comment | Undocumented, unguarded duplicate (§1.4). | Add the record and the differential test, or call the runtime. |
| A verifier importing the pass it verifies | Cannot catch the pass's own bug (§1.4). | A separate, cruder derivation plus a mutation test. |

---

## 7. Self-audit checklist (used by `miri-audit`)

Score each dimension **A / B / C / F**:

1. **Architecture**: layer boundaries, dependency direction, stdlib independence.
2. **SOLID**: SRP, OCP, LSP, ISP, DIP.
3. **Clean Code**: function size, naming, comments, error handling, exhaustiveness.
4. **TDD**: test-first, coverage of new branches, error-path tests.
5. **Miri invariants**: RC insertion, runtime/stdlib alignment, exhaustive visitors.
6. **Smells**: count and severity.

An overall grade lower than **B** in any dimension requires a fix list before the change ships.

---

## 8. Change-risk tiers (how much review a change earns)

Not every change earns the full specialist panel. The `miri-task` and `miri-audit` skills classify the change **first**, then spend review effort proportional to risk. The CTO assigns the tier by the trigger checklist below — by triggers, not by feeling.

### 8.1 Major-risk triggers (ANY one → **Major** tier → full specialist panel)

- A new or changed `MirInstruction` / `Place` / `PlaceElem` / terminator variant (touches every visitor and codegen path).
- A new or changed runtime intrinsic / FFI signature / Cranelift ABI.
- Any `unsafe` block, `transmute`, raw-pointer arithmetic, manual `Layout`/`alloc`.
- Any RC insertion / reference-counting path (`rc_insertion.rs`, `emit_temp_drop`, managed-temp lifetime).
- Any GPU surface (WGSL emitter, `src/runtime/gpu/`, residency, `gpu for|fn|let|var`).
- A cross-layer dependency change, a new public trait/contract, or a change to `src/pipeline.rs` orchestration.

### 8.2 Tier definitions

| Tier | What it is | Review it earns |
|------|------------|-----------------|
| **Trivial** | Typo, comment, rename, doc, format-only; ≤ 2 files; **no logic change**; and **no file under `src/mir/`, `rc_insertion.rs`, `src/codegen/`, or `src/runtime/`** (those paths carry MIR snapshot call-order / RC insertion / ABI invariants that a "behavior-preserving" edit can silently break — they are **Standard** minimum). | `make audit` + `miri-test-runner`. No reviewer agent, no panel. |
| **Standard** | Single-stage feature or fix; **no Major trigger** fires. | `lead-miri-engineer` TDD → **`miri-reviewer` alone** + `miri-test-runner`. |
| **Major** | Any change affecting MIR, runtime, RC insertion, unsafe code, or GPU surface. | Full specialist panel (architecture, compiler, security, Rust, QA, GPU, CTO), consolidation, fix loop. |

When unsure between two tiers, pick the higher one. Record the chosen tier and the trigger that set it.

---

## 9. Review ownership matrix (one axis, one owner)

Redundant review is the main source of conflicting findings and adjudication overhead. **Each axis has exactly one owner.** A reviewer checks only its owned axes; it does **not** re-raise another owner's axis. Mechanical checks belong to `make audit` and are **not** re-grepped by any agent.

| Axis | Sole owner |
|------|-----------|
| `unwrap()`/`expect()`/`panic!` in `src/`, stdlib-name string leaks, `_ =>` over Miri enums, function > 80 lines, `// ── banner ──`, comment rot, cross-layer imports (`tools/check_layering.py`), the ratchet counts (`tools/check_audit_ratchet.py`), the list of `Placement exception:` comments | **`make audit`** (mechanical sweep — agents trust its output, do not re-grep) |
| Layer boundaries, SOLID *judgment*, DRY (including the same question answered in two stages), God-objects, altitude | **Lead Software Architect** |
| IR/`Place`/terminator design, visitor-contract completeness, monomorphization, residency/effect model, lowering-seam placement, **optimization placement** (§1.4: facts in the IR, one authority per question, codegen executes plans, verifier independence, pass order as data) and the verdict on every `Placement exception:` | **Lead Compiler Architect** |
| reference-count correctness (UAF/double-free), runtime/FFI ABI match, bounds/overflow, `unsafe` soundness, user-input panics | **Lead Security Engineer** |
| Ownership/borrow ergonomics, clone/alloc hygiene, iterator-vs-loop, perf, error-handling *shape* | **Lead Rust Engineer** |
| Test coverage, error-path tests, green-washing, duplicate/misnamed tests, edge cases | **Lead QA Engineer** |
| WGSL correctness, GPU memory hierarchy, coalescing, occupancy, scalar-width portability, upload/readback bounds | **Lead GPU Engineer** |
| Cross-specialist synthesis, severity adjudication, practical-sense, go/no-go | **CTO** (`lead-cto`) |

Genuine cross-owner conflict (e.g. Rust wants a clone removed, Security says it guards a UAF) is **expected and valuable** — surface it to the CTO with evidence. Re-raising another owner's axis at a different severity is **not** a conflict; it is noise — don't.

---

## 10. Severity rubric (canonical — every agent cites this)

All reviewers and the CTO use this single scale. Do not invent local definitions. Severity decides whether a finding blocks: **critical + major block; minor may defer with a recorded follow-up.**

| Severity | Definition | Examples |
|----------|------------|----------|
| **critical** | Unsound, unsafe, or data-corrupting. Ships a wrong compiler. | reference-count UAF/double-free; FFI/ABI memory corruption; OOB read/write; stdlib-independence violation; cross-layer dependency leak; user-input-reachable panic; broken visitor contract; GPU buffer overrun; compiler wrongly accepts/rejects a program. |
| **major** | Real defect or debt that must be fixed before ship, but not unsound. | `unwrap()`/`expect()` in `src/`; function > 80 lines; OCP violation in dispatcher; real DRY duplication; missing error-path test; green-washed `assert_runs`; untested new public fn; unchecked size arithmetic; missed coalescing/redundant upload in a hot path; design that blocks the next backend. |
| **minor** | Style, idiom, or defense-in-depth. Defer freely with a follow-up. | naming nit; avoidable temp/clone (non-hot); comment rot; banner; long arg list; occupancy tuning; theoretical (no-trigger) hardening. |

A finding the owner cannot reproduce at a cited `file:line` is **not a finding** — drop it. The CTO spot-checks **criticals and any finding two specialists ranked differently**; uncontested majors with a cited line are trusted, not re-verified.

---

## 11. How this document is enforced

- **Workflow**: `miri-task` skill classifies the change into Trivial/Standard/Major tiers, drives Red-Green-Refactor cycle, and runs `make audit` at the end.
- **Review**: `miri-reviewer` agent is the sole reviewer for **Standard**-tier changes; it validates Clean Architecture, SOLID, and Clean Code principles against canonical severities.
- **On-demand audit**: `miri-audit` skill runs the **Major**-tier specialist panel (architecture, compiler, security, Rust, QA, GPU, CTO) against any path/branch, proposing diffs.
- **Mechanical**: `make audit` enforces mechanical rules via `clippy.toml` and `Cargo.toml` `[lints.clippy]` (function size, argument count, complexity, `unwrap_used` in `src/`). `make lint` is part of every verification gate. `make audit` runs in CI on every push and pull request; it fails on a cross-layer import outside the allow-list in `tools/check_layering.py`, on planning vocabulary, and when a count in `tools/audit_baseline.json` grows (`tools/check_audit_ratchet.py`): a change may lower a baseline count, never raise one.
- **Memory**: `MEMORY.md` references this file so future sessions inherit the standard.

When in doubt, optimize for the next reader. The next reader is often you.

---

## 12. Standard library design (BINDING)

These rules govern every `.mi` file under `src/stdlib/`. The stdlib is the one API surface users cannot route around; a mistake here becomes a compatibility promise. Rules R1–R10. The existing trait algebra (`Iterable` → `Queryable`/`Foldable`/`Transformable`/`Sequenced`, everything derived from `iterator()`, and for a collection read by position from `Indexed`'s `length()` + `element_at()`) is the house style — new code extends it, never parallels it.

### 12.1 R1 — Receiver rule (MUST)

Every operation has exactly one home:

- **Operation on a value of type `T`** → method on `T` (`s.trim()`, `list.sort()`).
- **Operation against the external world** (filesystem, clock, network, environment, process) → method on a **capability class** (`fs.read_file(path)`, `clock.now()`).
- **Pure function with no natural receiver** → free function (`sin(x)`, `hash_u32(seed)`). In practice: math only.

**NEVER** add a free function that touches the world. *Sanctioned exception*: the stdio print family (`print`, `println`, `eprint`, `eprintln`) remains available as prelude free functions — scripting ergonomics outweigh strictness for terminal output. The exception is closed: it does not extend to reading stdin, files, env, time, or network.

**Check**: does the function's behavior depend on anything outside its arguments? Then it needs a receiver that *is* that dependency.

### 12.2 R2 — Capability classes (MUST)

External-world access lives on capability classes (`Fs`, `Env`, `Args`, `Clock`, …). Today a handle comes from the class constructor (`let fs = Fs()`); when the runtime-supplied `World` entry-point handle ships, it comes from a `World` field instead. **Call sites never change** — only handle acquisition does. This is why the rule exists: API shape is decided once, at birth.

- Capability classes carry no user-visible state beyond identity; they are cheap to construct and pass.
- A function that needs a capability takes it as a parameter. Signatures document reach: a function whose parameters include no capability cannot touch the world (modulo the stdio exception).

### 12.3 R3 — Error ladder (MUST)

- **Total** operation → return `T`.
- **One obvious absence, not a failure** → `T?` (`map.get`, `first`, `index_of`).
- **External-world failure or multiple distinguishable causes** → `Result<T, E>` with a structured error type. **NEVER** `Result<T, String>`.

Sentinel returns (`-1`, empty string, `0` meaning "missing") are **NEVER** acceptable in new API.

### 12.4 R4 — Error types must be evolvable (MUST)

Miri mandates exhaustive `match`. A public error enum under that mandate freezes the day it ships: every added variant breaks every user `match`. Therefore:

- Every public stdlib error enum MUST be declared `@non_exhaustive`. Matching a `@non_exhaustive` enum outside its defining module requires an `else` arm; adding a variant is then non-breaking.
- Shipping a public error enum without `@non_exhaustive` is rejected at review. If the attribute is not yet implemented in the language, the error enum waits for it — do not ship frozen.

### 12.5 R5 — Trait algebra first (MUST)

- A new collection implements `Iterable<T>` (`iterator`), or `Indexed<T>` (`length`, `element_at`) when its order is real, and inherits the derived surface (`is_empty`, `first`, `last`, `contains`, `index_of`, folds). No re-implementing derived methods per type.
- An unordered collection **NEVER** exposes a position: no `element_at`, no index, no value read by a counter. It is walked with `for` and read by its key.
- Adapter collections (queues, stacks) use **composition** over an existing backing collection held in a private field. The backing collection is never exposed.
- Trait abstract surfaces are frozen small. A new capability is a new trait, not a widened abstract surface on an existing one.

### 12.6 R6 — Mutation naming (MUST)

- In-place mutation = imperative verb, returns nothing: `sort()`, `reverse()`, `push(x)`.
- Copying transform = `to_*` / participle / noun, returns the new value: `to_lower()`, `sorted()`, `trimmed()`.
- A method **NEVER** both mutates the receiver and returns it.

### 12.7 R7 — FFI is private ABI (MUST)

- `runtime "…" fn miri_rt_*` declarations are **never** `public` and are declared adjacent to their sole consumer (inside the class or module that wraps them).
- One `.mi` API owns each intrinsic family; no two modules declare the same `miri_rt_*` name.
- Intrinsic names are write-once, like diagnostic codes: renaming one is an ABI break across the runtime staticlib boundary.

### 12.8 R8 — Module template (MUST)

Every stdlib `.mi` file, in order: SPDX header → module doc comment → `use` block → error type (if any) → runtime declarations → one primary type or trait → free functions last. One primary type per file. Every `public` symbol carries a doc comment with an `Example:` block — examples become doctests once the test runner discovers them.

### 12.9 R9 — Additive evolution (MUST)

Once a module ships in a released version:

- Adding methods/types: allowed.
- Changing a signature, return type, or semantics: deprecation alias + machine-applicable fix packet + removal two minor versions later, recorded at the deprecation site.
- Removing without the deprecation window: **NEVER**.

### 12.10 R10 — Stdlib independence (restates §5.3)

The compiler MUST NOT gain knowledge of any new stdlib module. json, regex, fs, http get zero MIR special-casing. Where a language feature must touch a stdlib type (formatting hooks, iteration protocol), it routes through the type's own trait/hook — never through name matching.

### 12.11 Self-check

- [ ] No new free function whose behavior depends on the external world (stdio print family excepted).
- [ ] No new sentinel return (`-1`, magic empty value) — `T?` or `Result` instead.
- [ ] No `Result<T, String>` in any public signature.
- [ ] Every public error enum is `@non_exhaustive`.
- [ ] No `public` `runtime` fn declaration; no intrinsic declared in two modules.
- [ ] New collection types derive their query/fold surface from the trait algebra.
- [ ] In-place methods return nothing; copying methods are named as copies.
- [ ] Every public symbol has a doc comment with an example.
