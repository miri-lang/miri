## Rule

A GPU operation requires GPU-resident buffers but none are present. GPU kernels launched with `gpu forall` need at least one buffer allocated with `gpu let` to operate on. Without GPU-resident data, there is no reason to launch a GPU kernel.

An atomic operation runs on the GPU only, so its buffer must be gpu-resident wherever it runs. A function whose `forall` runs an atomic on one of its parameters runs on the GPU when it is called with a gpu-resident buffer; called with a host buffer, or taken as a value, it is refused where the call is written, and a function that host code never calls is not compiled for the host.

A kernel reads and writes a buffer in place, one element at a time. It cannot copy a whole buffer into a local of its own, and it cannot assign a whole array to a buffer: write `g[i] = a[i]` instead of `g = a`.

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
- `` `{builtin}` runs on the GPU only, but `{name}` is a host buffer ``
- `` `{builtin}` runs on the GPU only, but its buffer is a host value ``
- `` `{function}` runs `{builtin}` on its parameter `{param}`, and atomics run on the GPU only, so `{function}` cannot run on a host buffer ``
- `a kernel cannot copy the buffer '{buffer}' into {local}: a buffer lives in device storage, and a kernel reads and writes it in place`
- `a kernel cannot assign a whole array to the buffer '{buffer}': a buffer lives in device storage, and a kernel reads and writes it in place`

## Before

```miri
use system.gpu

fn main()
    let data = [1, 2, 3, 4]
    gpu forall i in 0..4
        let x = i + 1
```

## After

```miri
use system.gpu

fn main()
    gpu var data = [1, 2, 3, 4]
    gpu forall i in 0..4
        data[i] = data[i] + 1
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
