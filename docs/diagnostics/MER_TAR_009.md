## Rule

A number known at compile time is outside the range of the lane the device holds it in. A kernel holds `int` and `i64` in 32-bit signed lanes (`-2147483648` to `2147483647`) and `u64` in a 32-bit unsigned lane (`0` to `4294967295`). An element of a `gpu let` array, a constant a kernel captures, an integer literal in a kernel, and an element of a `const` array read by a kernel or by a function a kernel calls must each fit its lane. Keep the number within the range, or compute with it on the host and pass the kernel the values it needs.

## Messages

- `Array element {index} has value {value} which exceeds i32 range [{min}, {max}]; use Array<i32, N> for explicit 32-bit GPU storage`
- `'gpu forall' capture '{name}' has value {value} which exceeds {lane} range [{min}, {max}], the 32-bit lane it travels in on the device`
- `'gpu forall' reads constant '{name}', whose element {index} is {value}, which exceeds {lane} range [{min}, {max}], the 32-bit lane a kernel holds it in`
- `{function} runs on the device, where element {index} of the constant table it reads is {value}, which exceeds {lane} range [{min}, {max}], the 32-bit lane the device holds it in`

## Before

```miri
use system.gpu

fn main()
    gpu let data = [9223372036854775807, 100, 200]
```

## After

```miri
use system.gpu

fn main()
    gpu let data = [i32(2000000000), i32(100), i32(200)]
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
