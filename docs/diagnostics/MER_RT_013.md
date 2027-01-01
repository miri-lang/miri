## Rule

A GPU kernel launch, or a copy between a `gpu` binding and the host, was refused, so the program stopped rather than run on with stale values. The runtime prints the reason first: no GPU adapter or device to run on, a grid wider than the device allows (a dimension past `u32::MAX` counts as too wide rather than wrapping to a smaller grid), a captured value or buffer element that does not fit its 32-bit device lane, a kernel the device would not compile, or a device buffer the device could not hand back. Size the launch to the data, and keep values that travel through a narrowed lane inside its range.

## Messages

- `GPU Launch Failed`

## Before

```miri
use system.gpu
use system.collections.array

gpu fn fill(c out Array<f32, 4>)
    c[kernel.global_idx.x] = 1.0

fn main()
    gpu var c = Array<f32, 4>()
    fill(out c).launch(Dim3(100000, 1, 1), Dim3(1, 1, 1))
```

## After

```miri
use system.gpu
use system.collections.array

gpu fn fill(c out Array<f32, 4>)
    c[kernel.global_idx.x] = 1.0

fn main()
    gpu var c = Array<f32, 4>()
    fill(out c).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
```

## Reference

[Runtime Errors and Traps](../reference/runtime.md)
