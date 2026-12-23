---
paths:
  - "src/mir/optimization/**"
  - "src/codegen/**"
  - "src/runtime/**"
  - "bench/**"
---
# Optimization placement
Performance work is where logic drifts into the wrong stage and where one decision gets made twice. `PRINCIPLES.md` §1.4 is binding for every optimization: before writing it, **name the stage that owns the decision and the one authority it reads from.** Facts a later stage consumes live in the IR, never in a `Body` side table keyed by position; one question has one authority (is-counted, intrinsic effects, header layout, element identity, drop plan); codegen executes plans and decides no semantics; the compiler learns what an intrinsic does from its declaration, not its name; a verifier shares only specification tables with the pass it checks; pass order is data; dead or unsound code is deleted when found.

A violation kept for performance is a **placement exception**: measured (hot time and peak RSS before→after), impossible to place in the owning stage, and marked at the site with a comment beginning `Placement exception:` that names the owning stage, the measured gain and the guard test. `make audit` lists every such comment. Every landed performance change reports, beside its numbers, **the stage that owns the fix** (a MIR pass, a backend setting or lowering, the runtime, the stdlib) and whether it added a placement exception.
