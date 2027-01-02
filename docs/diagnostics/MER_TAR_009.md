## Rule

A number known at compile time is outside the range of the lane the device holds it in. A kernel holds `int` and `i64` in 32-bit signed lanes (`-2147483648` to `2147483647`) and `u64` in a 32-bit unsigned lane (`0` to `4294967295`). An element of a `gpu let` array, a constant a kernel captures, a constant argument of a `gpu fn` launch, the default of a `gpu fn` parameter, an integer literal or `const` in a kernel or in a function a kernel calls, and an element of a `const` array either of them reads must each fit its lane. So must the result of casting a constant: `(-5) as u32` keeps its bits and is `4294967291`, as it is on the host, while `(-5) as u64` needs 64 bits. The same function called only from the host keeps its 64-bit numbers. Keep the number within the range, or compute with it on the host and pass the kernel the values it needs.

## Messages

- `Array element {index} has value {value} which exceeds i32 range [{min}, {max}]; use Array<i32, N> for explicit 32-bit GPU storage`
- `'gpu forall' capture '{name}' has value {value} which exceeds {lane} range [{min}, {max}], the 32-bit lane it travels in on the device`
- `'gpu forall' reads constant '{name}', whose element {index} is {value}, which exceeds {lane} range [{min}, {max}], the 32-bit lane a kernel holds it in`
- `argument '{name}' of the launch has value {value} which exceeds {lane} range [{min}, {max}], the 32-bit lane it travels in on the device`
- `the default of parameter '{name}' has value {value} which exceeds {lane} range [{min}, {max}], the 32-bit lane it travels in on the device`
- `{function} runs on the device, where {value} exceeds {lane} range [{min}, {max}], the 32-bit lane the device holds it in`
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
    gpu let data = [2000000000, 100, 200]
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
