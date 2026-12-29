## Rule

A match arm follows one that matches every value, so it never runs. An arm with no guard matches every value when one of its patterns is a name that binds the value, `_`, or a tuple of them; the arms are tried in order, and the first such arm takes every value the arms above it leave.

A name that names a `const` in scope compares the value with that constant rather than binding it, so an arm written with one matches only the constant's value, and the arms after it still run. Move the arm above the one that matches every value, or remove it.

## Messages

- `Unreachable arm: the arm above matches every value, so this arm never runs`

## Help

- `remove this arm, or move it above the arm that matches every value.`

## Before

```miri
fn size(piece int) int
    match piece
        n: n
        5: 50

fn main()
    println(f"{size(5)}")
```

## After

```miri
fn size(piece int) int
    match piece
        5: 50
        n: n

fn main()
    println(f"{size(5)}")
```

## Reference

[Type Checker](../reference/types.md)
