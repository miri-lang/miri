## Rule

Each attribute is valid only on certain declaration kinds (functions, enums, classes, etc.). When an attribute is placed on a declaration type it does not support, this error is raised. Consult the attribute documentation to learn which declaration kinds are valid. `@must_use` is valid on a function or a method only when it declares a return type: one that returns nothing has no result to read.

## Messages

- `Attribute @{attr} is not valid on {target}`
- `Attributes valid on {target}: {list}.`
- `Attribute @must_use is not valid on '{function}': it returns no result to read`

## Help

- `Attributes valid on {target}: {accepted}.`
- `No attribute is valid on {target}.`
- `remove the mark or declare a return type`

## Before

```miri
@non_exhaustive
fn foo()
    let x = 1
```

## After

```miri
@non_exhaustive
enum Status
    Ok
    Error
```

## Reference

[Type Checker](../reference/types.md)
