## Rule

The compiler enforces type compatibility at assignment, return, and function-call sites. When the type of a value does not match the declared or inferred type expected at that location, a type mismatch error is raised.

The same code covers operands an operator cannot combine. `+` never converts between types, so joining text to a number is a mismatch rather than a conversion; an f-string is what renders a value into text. An optional is likewise not a number: it must be given a default with `??` or matched on before it takes part in arithmetic. An unsigned type holds no negative number, so `-` on an unsigned value, or on a vector of unsigned components, is refused: the help names `wrapping_sub(0, w)` from `system.math` for the two's-complement negation and a cast to a signed type for the negation; a negated literal is judged by its range instead. A Set matches its elements, and a Map its keys, by `==`, so neither may be instantiated at a type `==` cannot compare — a function value, or a type holding one — whether the type is written at the construction or bound to a type parameter the construction is written with.

A function value is called as its type declares, so two function types agree only when each parameter is `out` in both or in neither: `fn(out int)` and `fn(int)` are different types. Declare the place holding the function with the `out` (`step fn(out int)`), declare the function's own parameter `out`, or pass a function that takes the value and returns the new one.

## Messages

- `Type mismatch: cannot add {left} and {right} (both must be the same type)`
- `` `{type}` cannot be a Set element, which is matched by `==`: {reason} ``
- `` `{type}` cannot be a Map key, which is matched by `==`: {reason} ``
- `Type mismatch: cannot {op} a float to an integer`
- `Type mismatch: cannot multiply {left} by {right} (right operand must be an integer)`
- `Type mismatch: {left} and {right} are not compatible for arithmetic operation`
- `Invalid types for arithmetic operation: {left} and {right}`
- `Type '{type}' is not numeric: {function} only accepts int or float arguments`
- `Type mismatch in {context}: expected {expected}, got {actual}`
- `Type mismatch for argument '{name}': expected {expected}, got {actual}`
- `Type mismatch for field '{name}': expected {expected}, got {actual}`
- `Type mismatch for variable '{name}': expected {expected}, got {actual}`
- `Type mismatch in assignment: cannot assign {actual} to {expected}`
- `{construct} condition must be a boolean, got {type}`
- `` Type mismatch for loop variable '{name}': the loop yields `{expected}`, but it is declared `{actual}` ``
- `Invalid return type: expected {expected}, got {actual}`
- `Match branch types mismatch: expected {expected}, got {actual}`
- `Conditional branches must have the same type: expected {expected}, got {actual}`
- `Type mismatch for default value: expected {expected}, got {actual}`
- `Type mismatch: guard must be boolean, got {type}`
- `` a `for` loop iterates over a range or a collection, but this is `{type}` ``
- `` Cannot negate an unsigned value: `{operand}` is `{type}`, which holds no negative number ``
- `two device buffers are exchanged only at one type and size: expected {expected}, got {actual}`

## Help

- `'+' does not convert between types — build the text with an f-string, e.g. f"n={n}".`
- `` declare '{name}' with the type and size of the other: `gpu var {name} = {type}()` ``

## Before

```miri
var n = 5
let msg = "n=" + n
println(f"{msg}")
```

## After

```miri
var n = 5
let msg = f"n={n}"
println(f"{msg}")
```

## Reference

[Type Checker](../reference/types.md)
