---
paths:
  - "src/lexer/**"
  - "src/parser/**"
  - "src/type_checker/**"
  - "tests/cli/website_examples.rs"
---
# Website Example Programs Compile

In a worktree and in CI this gate skips, because neither has `../miri-lang.org`. After a change that alters which programs compile has merged, run `cargo test --test mod website_examples` in the main checkout.
The guides on the website include their programs from `../miri-lang.org/_includes/examples/*.mi`, written there by hand. **A change that makes the compiler refuse one of them fixes the example in the same pass** — in the example itself and, where the page explains it, in the aggregate page (`docs/getting-started/index.html`, `docs/gpu/index.html`), then `python3 tools/split_docs.py` to regenerate the topic pages. `tests/cli/website_examples.rs` is the gate: it type-checks every example except the multi-file fragments it lists, and skips with a log line when the sibling checkout is absent. Run it explicitly with `cargo test --test mod website_examples`.
