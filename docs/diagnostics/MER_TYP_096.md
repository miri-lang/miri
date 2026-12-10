## Rule

A `const` is bound to a value the compiler does not know before the program runs. A `const` holds a number, a bool, a string, or an array or tuple literal whose every element is itself one of those (another `const` among them): `const MOVES = [(2, 1), (1, 2)]`. Each read of it is that value, as if the literal were written where it is read. A call, a constructor such as `List([1, 2])`, or a read of a parameter or a `var` has a value only once the program runs, and a module's top-level statements never run, so no `const` can hold one. The refusal lands on the declaration. A value computed while the program runs is returned from a function and read by calling it, or bound with `let` in the function that uses it.

## Messages

- `` '{name}' is a `const`, but its value is not known at compile time: a `const` holds a number, a bool, a string, or an array or tuple literal of them ``

## Help

- `` return the value from a function, `fn {fn_name}()`, and call it where '{name}' is read, or bind it with `let` in the function that uses it. ``

## Before

```miri
use system.io
use system.collections.list

const START = List([1, 2])

fn size() int
    START.length()

println(f"{size()}")
```

## After

```miri
use system.io

const START = [1, 2]

fn size() int
    START.length()

println(f"{size()}")
```

## Reference

[Type Checker](../reference/types.md)
