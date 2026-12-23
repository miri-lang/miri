---
paths:
  - "bench/**"
  - "tests/bench/site_identity.rs"
---
# Benchmark Results Sync: `bench/results/` ↔ the website

Run this work in the main checkout. A worktree under `.claude/worktrees/` cannot see `../miri-lang.org`: its gates skip with a log line and its generators have nothing to write to. CI has no website checkout either, so these gates run only where you run them.
The website's benchmark page shows `../miri-lang.org/_data/bench/` and the charts under `assets/bench/<version>/`, exported from the newest publication run committed under `bench/results/`. No number on it is typed by hand. **Whenever you commit a publication run, or change `bench/plot.py`, `bench/export_site.py` or the summary they read, regenerate the website copy in the same pass:**

```bash
python3 bench/export_site.py   # needs bench/requirements.txt
```

`tests/bench/site_identity.rs` is the gate: it fails when the site's copy differs from a fresh export, and skips with a log line when the sibling checkout or matplotlib is absent. Run it explicitly with `cargo test --test mod site_identity`.
