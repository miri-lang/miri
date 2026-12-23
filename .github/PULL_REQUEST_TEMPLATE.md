## What and why

<!-- What changed and the problem it solves. For a bug fix: the cause, in one sentence, with the file and line. -->

## Verification

<!-- The exact commands you ran and their output. CI runs the full suite; this is what you ran before pushing. -->

```sh

```

## Checklist

- [ ] A regression test fails without this change (for a bug fix).
- [ ] `make format`, `make lint` and `make audit` pass, and so do the filtered tests for every area touched.
- [ ] Every other position or form with the same symptom is fixed here, or the shared mechanism has its own task.
- [ ] `SPEC.md` and the stage READMEs are touched only where what they state changed.
- [ ] No local paths, secrets or generated files in the diff.
