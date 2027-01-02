## Rule

A `const` is bound to a value the compiler does not know before the program runs. A `const` holds a number, a bool, a string, or an array or tuple literal whose every element is itself one of those (another `const` among them): `const MOVES = [(2, 1), (1, 2)]`. Each read of it is that value, as if the literal were written where it is read. A call, a constructor such as `List([1, 2])`, or a read of a parameter or a `var` has a value only once the program runs, and a module's top-level statements never run, so no `const` can hold one. An operator on constants whose result the program would never hold has no value either, and the refusal names it: a float operation that gives NaN, an integer result outside its type, an integer division by zero, a string repeated a negative number of times or past 1 MiB. A `const` computed from itself, alone or through others (`const A = B` beside `const B = A`), has no value either: the cycle is refused once, at the one written first, and names every constant on it. Where a file's constants are written decides nothing else: one may be computed from another written below it. There is no NaN constant: a value that may be missing is an optional, `float?`, which every reader has to handle. The refusal lands on the declaration. A value computed while the program runs is returned from a function and read by calling it, or bound with `let` in the function that uses it.

## Messages

- `` '{name}' is a `const`, but its value is not known at compile time: a `const` holds a number, a bool, a string, or an array or tuple literal of them ``
- `` '{name}' is a `const`, but its value is NaN: the `{op}` in its initializer gives NaN, which is no number and is not equal to itself, so no `const` holds one ``
- `` '{name}' is a `const`, but its value overflows: the `{op}` in its initializer gives {value}, which `{type}` cannot hold, and the program would stop on the overflow ``
- `` '{name}' is a `const`, but its value is a division by zero: the `{op}` in its initializer divides by zero, and the program would stop on it ``
- `` '{name}' is a `const`, but its value is a string repeated {count} times: a repetition count must be zero or more, and the program would stop on a negative one ``
- `` '{name}' is a `const`, but its value is a string of {length} bytes, longer than the 1 MiB the compiler builds a repeated string to ``
- `` the value of '{name}' is computed from itself, so it has none: {name} -> {other} -> {name} ``

## Help

- `` return the value from a function, `fn {fn_name}()`, and call it where '{name}' is read, or bind it with `let` in the function that uses it. ``
- `` a value that may be missing is an optional, which every reader has to handle: return `None` from a function, `fn {fn_name}() {type}?`, and call it where '{name}' is read ``
- `` declare the constants it computes from at a type wide enough for every step, or change the arithmetic so every step stays inside `{type}` ``
- `` change the divisor to a constant other than zero ``
- `` repeat the string zero or more times; zero times is the empty string ``
- `` give '{name}' a value that does not read '{name}', directly or through another constant ``
- `` build it while the program runs: return the value from a function, `fn {fn_name}()`, and call it where '{name}' is read, or bind it with `let` in the function that uses it. ``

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
