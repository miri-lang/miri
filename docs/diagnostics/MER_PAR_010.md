## Rule

A pattern in a `match` expression has already been covered by a previous branch. Each pattern must be unique; duplicate patterns are unreachable and indicate a logic error. Check for repeated literal values, identical identifiers, or overlapping wildcard patterns.

Two spellings of one pattern repeat each other too. A constant in a pattern matches the value it holds, so `CELL:` after `1:` repeats it when `CELL` holds 1, and so does a second constant holding the same value. Floats are compared at the width of the place they are matched at, so over an `f32` two numbers that round to one `f32` repeat each other, and `0.0` and `-0.0` are one value at every width. A value matched where an optional is held matches `Some` of it, so over an `int?` the arm `5:` repeats `Some(5):`, as an alternative, a tuple element or a variant's payload does. The report points at the repeat and, in a note, at the arm it repeats. A guarded arm repeats nothing, and nothing repeats it, because its guard can fail.

## Messages

- `Duplicate Match Pattern`
- `this arm repeats '{pattern}', so it never runs`
- `this alternative repeats '{pattern}', so it never matches`

## Help

- `This pattern is already covered in a previous branch.`
- `remove the repeated pattern: a constant in a pattern matches the value it holds, and a value matched where an optional is held matches 'Some' of it`

## Before

```miri
fn main()
    match 1
        1: println("one")
        1: println("one again")
```

## After

```miri
fn main()
    match 1
        1: println("one")
        2: println("two")
        _: println("other")
```

## Reference

[Parser](../reference/parser.md)
