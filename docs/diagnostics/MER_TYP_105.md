## Rule

A finite float literal is written into an `f32` that cannot hold it: the number is past the largest `f32`, `3.4028235e38`, by more than half its last place, so stored as an `f32` it would be infinity. A number written in the source never asks for that, so the literal is refused, as an integer literal past its type is (`MER_TYP_068`). The width is the one the literal is finally stored at: a declared binding, a parameter, a return type, a field or a collection element, and for a literal in a `match` arm the place it is matched at, so `1.0e300:` over an `f32` is refused too.

An untyped `const` or `let` bound to such a number does not take the `f32` width either, so storing it into an `f32` is a type mismatch (`MER_TYP_002`), and an arm comparing an `f32` with it is refused (`MER_TYP_062`).

Infinity written on purpose is accepted: `INF` and `-INF` from `system.math`, and an explicit narrowing such as `1.0e300 as f32`, which gives infinity as the conversion does at run time. In device code every float is held in 32 bits, so a float constant past `f32` is refused there whatever width the source names (`MER_TAR_009`).

## Messages

- `Float literal {value} is out of range for f32 (largest 3.4028235e38): stored as an f32 it would be infinity`

## Help

- `` declare the value `float`, which holds it; if infinity is meant, write `INF` or narrow it explicitly with `as f32` ``

## Before

```miri
fn main()
    let b f32 = 1.0e300
    println(f"{b}")
```

## After

```miri
fn main()
    let b float = 1.0e300
    println(f"{b}")
```

## Reference

[Type Checker](../reference/types.md)
