## Rule

A value binding starts with a lower-case letter. That covers every name that holds a value: a function's, a method's or a lambda's parameter, a loop variable, a `let` or `var`, and a name a pattern binds, in a match arm, a destructuring `let (a, b)` or a `for (a, b)` loop. An upper-case name is a type or a constant, never a variable, so a match arm `CELL:` always compares with the constant `CELL` instead of binding a new name. Leading underscores are skipped and the first letter after them decides: `_`, `_unused` and `_count` are accepted, `_Count` is not. Only the first letter matters, so `cELL` is accepted too. The help names the new spelling, which `miri fix` writes for a local, a lambda's parameter or a loop variable, with every read of it: a name written all in capitals is lower-cased whole (`MAX_SIDE` becomes `max_side`), and any other has its first letter lowered (`Count` becomes `count`, `XPos` becomes `xPos`).

A binding named after a constant in scope is refused as shadowing (`MER_TYP_064`) instead, whatever its case.

## Messages

- `'{name}' binds a value, and a value's name starts with a lower-case letter; an upper-case name is a type or a constant`

## Help

- `rename '{name}' to '{renamed}'`

## Before

```miri
fn twice(Count int) int
    Count * 2

fn main()
    println(f"{twice(2)}")
```

## After

```miri
fn twice(count int) int
    count * 2

fn main()
    println(f"{twice(2)}")
```

## Reference

[Naming and Identifiers](../reference/naming.md)
