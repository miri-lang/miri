## Rule

A constant expression was evaluated at compile time and resulted in an invalid arithmetic operation. This includes division by zero, overflow in integer arithmetic, or other errors that prevent evaluation of constant expressions.

An integer `+`, `-`, `*`, `/`, `%` or negation whose operands are known at compile time — literals, constants, `let` bindings of them, and casts that keep their value — is computed at the type the operation computes at, as the program would compute it. A result that type cannot hold would stop the program, so it is refused where the operation is written. Each operation is judged on its own: `(A + B) / 2` with `A` and `B` both `u32` is refused at the sum, although the half would fit. A remainder is computed by the division, so `MIN % -1` is refused as `MIN / -1` is, and so is `-MIN`; the negation of an unsigned value is refused whatever the value, as `MER_TYP_002`, and a negated literal is a number written with its sign, judged by the literal's range. In kernel code `int` is judged at the device's 32 bits.

## Messages

- `Division by zero`
- `integer overflow: {left} {op} {right} is {value}, outside {type} ({min} to {max})`
- `integer overflow: -({operand}) is {value}, outside {type} ({min} to {max})`
- `integer overflow: {left} % {right} divides {left} by {right}, and the quotient {value} is outside {type} ({min} to {max})`

## Before

```miri
const SIZE = 10 / 0

fn main() i32:
  0
```

## After

```miri
const SIZE = 10 / 2

fn main() i32:
  0
```

## Reference

[Type Checker](../reference/types.md)
