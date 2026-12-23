## What and why

<!-- What changed and the problem it solves. For a bug fix: the cause, in one sentence, with the file and line. -->

## Decisions

<!-- Every choice this change makes that SPEC.md did not already state: what a program means, what is accepted or refused, a spelling, a representation, a public name or diagnostic code. Say where the maintainer settled each one. Write "None" when there are none; only then may the pull request merge without review. -->

## Verification

<!-- The exact commands you ran and their output. CI runs the full suite; this is what you ran before pushing. -->

```sh

```

## Checklist

- [ ] A regression test fails without this change (for a bug fix).
- [ ] `make format`, `make lint` and `make audit` pass, and so do the filtered tests for every area touched.
- [ ] Every other position or form with the same symptom is fixed here, or the shared mechanism has its own task.
- [ ] `SPEC.md` and the stage READMEs are touched only where what they state changed.
- [ ] The Decisions section is complete: nothing here was chosen for the maintainer.
- [ ] No local paths, secrets or generated files in the diff.
