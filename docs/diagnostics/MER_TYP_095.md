## Rule

A function reads a `let` or `var` that a script's top-level code declares. A script — a file with no `main` — runs its top-level statements in order, as the body of the program's entry point, so a binding written there belongs to that code alone: no function the file declares can see it. A value every function in the file reads is written `const`, which holds a value known before the program runs and is visible everywhere in the file. A value computed while the program runs is passed to the function as an argument, and one the function assigns is declared `var` and lent to it with `out`. The report lands on the binding, with each read beside it, and `miri fix` rewrites a `let` holding a value known before the program runs as `const` through the `let-to-const` repair.

## Messages

- `{reader} {access} '{name}', but a binding the script's top-level code declares is visible to that code alone`

## Help

- `` declare '{name}' with `const`: a top-level `const` is visible to every function in the file. ``
- `` pass '{name}' to the function as an argument, or declare it with `const` when its value is known before the program runs. ``
- `` pass '{name}' to the function as an argument: a function sees its parameters, its own bindings and the file's `const` declarations, not the script's variables. ``
- `` declare '{name}' with `var` and lend it to the function as an `out` argument: a function assigns its own bindings and what its caller lends it with `out`, not the script's variables. ``

## Before

```miri
use system.io

let SIDE = 3

fn area() int
    SIDE * SIDE

println(f"{area()}")
```

## After

```miri
use system.io

const SIDE = 3

fn area() int
    SIDE * SIDE

println(f"{area()}")
```

## Reference

[Type Checker](../reference/types.md)
