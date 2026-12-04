## Rule

A pattern in a match expression is invalid or malformed. This code covers multiple family members: unreachable patterns, missing required patterns in a guard, type mismatches in pattern bindings, or structural incompatibilities between the matched value and the pattern. A destructuring binding, `let (a, b) = pair` or `for (a, b), i in pairs`, is refused under this code too when its value is not a tuple with one element per name it lists.

## Messages

- `Pattern type mismatch: expected {expected}, got {got}`
- `Tuple pattern length mismatch: expected {expected}, got {got}`
- `Expected tuple type for tuple pattern, got {type}`
- `Regex pattern requires string subject, got {type}`
- `` `{target}` destructures a tuple, but the value it binds is {type} ``
- `` `{target}` destructures a tuple of {count} values, but the value it binds is a tuple of {count}: {type} ``

## Before

```miri
fn main()
    let code = 5
    match code
        "five": println("five")
        _: println("other")
```

## After

```miri
fn main()
    let code = 5
    match code
        5: println("five")
        _: println("other")
```

## Reference

[Type Checker](../reference/types.md)
