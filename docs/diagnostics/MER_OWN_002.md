## Rule

A value of type `Linear<T>` must be consumed exactly once. Reading a linear binding consumes it: passing it to a call, returning it or binding it to another name. A linear binding declared in a block (a function or lambda body, a branch, a loop body, a match arm) must be consumed before the block ends; the refusal points at where the binding is declared. A linear value reached by the branches of an `if` or the arms of a `match` must be consumed on every branch or on none; the refusal points at the condition or the subject. A loop's body and condition may run no times or many, and the right operand of `and`, `or` and `??` may not run, so a linear value from outside that one of them consumes is refused the same way, at the loop's condition or range (at the loop itself when it writes neither), or at the left operand.

## Messages

- `Linear variable '{name}' must be consumed exactly once`
- `Linear variable '{name}' is consumed in one branch but not the other. Linear variables must be consistently consumed.`

## Before

```miri
fn keep(p Linear<int>) int
    let held = p
    return 0
```

## After

```miri
fn keep(p Linear<int>) Linear<int>
    let held = p
    return held
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
