## Rule

`kernel.warp.shuffle_down(v, n)` reads the value of the lane `n` places further down the caller's subgroup. The offset must be a compile-time integer literal from 0 to 127: no device has a subgroup wider than 128 lanes, so a larger offset never finds its lane. A subgroup never spans two blocks, so the offset must also be below the number of threads in the block the kernel is launched with; in a block of `n` threads or fewer no lane is `n` places down from another, so the shuffle could serve no lane on any device.

## Messages

- `shuffle offset {offset} is outside the largest subgroup a device has: an offset runs from 0 to 127`
- `shuffle offset must be a compile-time literal`
- `` `{kernel}` shuffles a value {offset} lanes down, but it runs in blocks of {threads} threads and a subgroup never spans two blocks, so no lane is {offset} places down from another and the shuffle could serve no lane on any device ``

## Before

```miri
use system.collections.array

gpu fn shift(src Array<int, 32>, dst out Array<int, 32>)
    let lane = kernel.warp.lane_id
    dst[lane] = kernel.warp.shuffle_down(src[lane], 200)

fn main()
    gpu let src = Array<int, 32>()
    gpu var dst = Array<int, 32>()
    shift(src, out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
```

## After

```miri
use system.collections.array

gpu fn shift(src Array<int, 32>, dst out Array<int, 32>)
    let lane = kernel.warp.lane_id
    dst[kernel.thread_idx.x] = kernel.warp.shuffle_down(src[lane], 2)

fn main()
    gpu let src = Array<int, 32>()
    gpu var dst = Array<int, 32>()
    shift(src, out dst).launch(Dim3(1, 1, 1), Dim3(32, 1, 1))
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
