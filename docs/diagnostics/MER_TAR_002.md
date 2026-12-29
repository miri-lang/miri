## Rule

An operation is not supported in GPU code. This code covers a family of GPU restrictions: functions cannot be recursive, return values cannot be optional, static methods cannot be GPU kernels, a kernel launched with a block of more than one axis cannot read a lane's index in its subgroup (`kernel.warp.lane_id`, which every `kernel.warp.shuffle_down` reads too), and device code cannot call a function a body declares that reads a binding of that body, itself or through another function a body declares that it calls: pass the value as a parameter instead. These constraints exist because the GPU execution model does not support certain Miri features.

## Messages

- `recursion is not allowed in GPU code`
- `'{function}' reads '{binding}' from the body declaring it, and device code cannot call a function that captures a binding: the bindings of that body are not on the device`
- `'{function}' uses '{callee}', which reads '{binding}' from the body declaring it, and device code cannot call a function that captures a binding: the bindings of that body are not on the device`
- `Static methods cannot be GPU kernels`
- `{target} returns an optional value, which cannot be represented in device code`
- `` `{kernel}` reads `kernel.warp.lane_id`, but it runs in blocks of {x} by {y} by {z} threads, and a lane has no index in its subgroup in a block with more than one axis ``
- `reduce fold must be a function literal` (and the other `reduce fold …` forms): `reduce` over device data runs a fold written in place, `fn(x T, y T) T: x + y` or `x * y`

## Before

```miri
use system.gpu

gpu fn recursive_kernel(n i32)
    if n > 0
        recursive_kernel(n - 1)
```

## After

```miri
use system.gpu

gpu fn loop_kernel()
    var n = 5
    while n > 0
        n = n - 1
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
