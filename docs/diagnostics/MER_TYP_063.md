## Rule

A cast operation attempted to convert between incompatible types. Not all type pairs can be cast; certain conversions are forbidden (e.g., casting a class to an unrelated type, or casting to a type that does not support it).

`as` converts between numeric types, and between an enum without payloads and the position of its variant: `kind as int` is the position the variant is declared at, from `0`, and `n as Kind?` is the variant at position `n`, or `None` when no variant is there. A plain `n as Kind` is refused, since not every number is a position, and an enum whose variants carry payloads has no position to convert. An integer type that cannot hold the enum's last position is refused as a target: `kind as u8` on an enum of 300 variants would wrap position 299.

## Messages

- `` cannot cast from non-numeric type `{source}` to `{target}` ``
- `` cannot cast from `{source}` to non-numeric type `{target}` ``
- `` cannot cast `{source}` to `{target}`: an enum converts to its position, an integer ``
- `` cannot cast `{source}` to `{target}`: an enum is read back from its position, an integer ``
- `` cannot cast `{source}` to `{target}`: not every `{source}` is a `{target}` ``
- `` cannot cast `{source}` to `{target}`: the variants of `{enumeration}` carry payloads, so a value of it is more than a position ``
- `` `{source}` has {count} variants; position {last} does not fit in `{target}` ``

## Help

- `` read the number out of the text with `.to_int()` or `.to_float()`, which give `None` when it holds no number ``
- `` `as` converts between numeric types only; convert this value another way ``
- `` format the value as text with an f-string, e.g. `f"{x}"` ``
- `` `as` converts to numeric types only; build the value another way ``
- `` cast to an integer type and convert that: `({value} as int) as {target}` ``
- `` convert the value to an integer first ``
- `` write `{value} as {target}?`, which is `None` when the number is the position of no variant, and match the `None` case ``
- `` `as` converts only an enum whose variants carry no payload; match the value and give each variant its number ``
- `` cast to a wider integer such as `{wider}` or `int` ``
- `` cast to a wider integer such as `int` ``

## Before

```miri
fn main() i32:
  let x = "hello"
  let y = x as i32
  0
```

## After

```miri
fn main() i32:
  let x = "5"
  let y = x.to_int() ?? 0
  println(f"{y}")
  0
```

## Reference

[Type Checker](../reference/types.md)
