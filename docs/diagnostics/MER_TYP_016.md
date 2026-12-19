## Rule

Regex literals use Miri's regex syntax. This error is raised when a regex literal contains an invalid pattern (such as mismatched parentheses, invalid escape sequences, or invalid flags).

## Messages

- `Invalid regex literal: {error}`

## Before

```miri
fn main()
    let pattern = re"[invalid("
    println(f"{pattern}")
```

## After

```miri
fn main()
    let pattern = re"[a-z]+"
    if pattern.matches("hello")
        println("matched")
```

## Reference

[Type Checker](../reference/types.md)
