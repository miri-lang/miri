## Rule

A GPU operation requires GPU-resident buffers but none are present. GPU kernels launched with `gpu forall` need at least one buffer allocated with `gpu let` to operate on. Without GPU-resident data, there is no reason to launch a GPU kernel.

A kernel reads and writes a buffer in place, one element at a time. It cannot copy a whole buffer into a local of its own, and it cannot assign a whole array to a buffer: write `g[i] = a[i]` instead of `g = a`.

`swap(out a, out b)` of two `gpu var` arrays of one type and size exchanges which buffer each name denotes and moves no element, so it is the one host call that takes a device buffer. A device scalar, a struct and a field of one have no buffer with a name of its own, and a device buffer is never exchanged with a host value, which would have to copy the elements both ways: each is refused. A buffer handed to a function that exchanges its parameters is refused at the call like any other, so write the `swap` where the buffers are declared.

A `gpu fn` runs on the device, so host code calls it only to launch it: `fill(out dst).launch(grid, block)`, a grid of blocks and the threads of each block. A call host code makes as a statement, as an argument, or inside another value, in a function, a method or a lambda, is refused where it is written: the host has no body of a `gpu fn` to run. A `gpu fn` called from device code is held to the device's rules instead (`MER_TAR_008`).

## Messages

- `'gpu forall' requires at least one gpu-resident buffer; none found (annotate data with 'gpu let')`
- `'gpu forall' capture '{name}' must be gpu-resident.`
- `Annotate the binding with 'gpu let', or copy explicitly: 'gpu let {name}_gpu = {expr}'.`
- `cannot read element of gpu-resident '{name}' from host context; a per-element read would require a readback`
- `cannot call method '{method}' on gpu-resident '{name}' from host context; a buffer-touching method would require a readback`
- `cannot pass gpu-resident '{name}' to host function '{func}'`
- `cannot pass gpu-resident '{name}' to host-only function '{func}' (buffer-touching or host-forcing operations)`
- `passing gpu-resident '{name}' to function '{func}' that indexes, calls methods on, forwards, or returns the array is not yet supported (requires device-handle argument passing)`
- `parameter '{param}' is explicitly marked 'host' but received gpu-resident '{name}'`
- `a kernel cannot copy the buffer '{buffer}' into {local}: a buffer lives in device storage, and a kernel reads and writes it in place`
- `a kernel cannot assign a whole array to the buffer '{buffer}': a buffer lives in device storage, and a kernel reads and writes it in place`
- `` `{call}` is not launched: the gpu fn `{kernel}` runs on the device, and host code runs it only through `.launch(grid, block)` ``
- `'{name}' is not a device buffer with a name of its own, so its value cannot be exchanged with another's on the device`
- `'{buffer}' is a device buffer and the value it is exchanged with is held by the host: an exchange moves no element between the two`

## Help

- `` launch it where it is called, with the grid's blocks and then each block's threads: `{call}.launch(Dim3(1, 1, 1), Dim3(1, 1, 1))` ``
- `` only two `gpu var` arrays are exchanged on the device: declare each value as one, e.g. `gpu var next = Array<f32, 4>()` ``
- `` exchange '{buffer}' with another `gpu var` of type `{type}`, or copy one way with an assignment: `{buffer} = values` writes the device buffer, `values = {buffer}` reads it back ``

## Before

```miri
use system.collections.array

gpu fn fill(dst out Array<i32, 4>)
    dst[kernel.thread_idx.x] = 1

fn main()
    gpu var values = Array<i32, 4>()
    fill(out values)
```

## After

```miri
use system.collections.array

gpu fn fill(dst out Array<i32, 4>)
    dst[kernel.thread_idx.x] = 1

fn main()
    gpu var values = Array<i32, 4>()
    fill(out values).launch(Dim3(1, 1, 1), Dim3(4, 1, 1))
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
