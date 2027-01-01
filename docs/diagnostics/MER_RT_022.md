## Rule

A warp shuffle ran in a subgroup where no lane is the offset away from another, so the program stopped. `kernel.warp.shuffle_down(v, n)` hands each lane the value of the lane `n` places further down its subgroup, or the lane's own value when that lane is past the end of the subgroup or not running. A subgroup with no more running lanes than `n` serves no lane at all: every lane would get its own value back, which is never what a reduction means. How many lanes a subgroup runs is the device's choice (4 to 128, and a block whose size is not a multiple of it leaves its last subgroup partly filled), so the kernel checks it where the shuffle runs and the host stops the program at its next look at device data. Launch blocks whose thread count is a multiple of the subgroup the shuffle needs, or shuffle by smaller offsets.

## Messages

- `Shuffle Past Subgroup`

## Before

```miri
use system.gpu
use system.collections.array

gpu fn reduce(dst out Array<int, 48>)
    var v = (kernel.warp.lane_id + 1) as int
    v = v + kernel.warp.shuffle_down(v, 16)
    dst[kernel.thread_idx.x] = v

fn main()
    gpu var dst = Array<int, 48>()
    reduce(out dst).launch(Dim3(1, 1, 1), Dim3(48, 1, 1))
    let result = dst
    println(f"{result[0]}")
```

## After

```miri
use system.gpu
use system.collections.array

gpu fn reduce(dst out Array<int, 64>)
    var v = (kernel.warp.lane_id + 1) as int
    v = v + kernel.warp.shuffle_down(v, 16)
    dst[kernel.thread_idx.x] = v

fn main()
    gpu var dst = Array<int, 64>()
    reduce(out dst).launch(Dim3(1, 1, 1), Dim3(64, 1, 1))
    let result = dst
    println(f"{result[0]}")
```

## Reference

[Runtime Errors and Traps](../reference/runtime.md)
