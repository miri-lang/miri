## Rule

An attribute is being applied to a declaration type that does not support attributes. Attributes (marked with `@`) can only precede enum, trait, function, or class declarations. Applying an attribute to a variable, statement, or other construct causes this error.

## Messages

- `Unsupported Attribute Target`

## Help

- `Attributes may only precede an enum, trait, function, or class declaration.`

## Before

```miri
@deprecated
let old_value = 42

@must_use
var mutable_flag = true
```

## After

```miri
let old_value = 42

@deprecated("read old_value instead")
fn mutable_flag() bool
    return true
```

## Reference

[Parser](../reference/parser.md)
