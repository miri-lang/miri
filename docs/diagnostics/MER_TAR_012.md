## Rule

A `gpu frame` reads what its last run left in one buffer and writes the new values to another, the two are named `x_a` and `x_b`, and the frame never exchanges them. No pair of buffers is found by its names, so the next frame reads the same old values again and the picture stands still. The frame says where it exchanges two buffers, with `swap` from `system.memory`: `swap(out x_a, out x_b)` makes each name denote the other's buffer from there on, in this frame and in the ones after it, and copies nothing. It may stand after any pass, or inside a `for _ in 0..k` repeat of passes, and it takes effect in order.

This is a warning, never an error: the frame is a valid program, and two buffers may have such names for another reason. It is reported only for `gpu var` buffers of one type and size, when the frame reads one of them before writing it and writes the other one last, and when no `swap` in the frame names either. A frame that brings the values back to the buffer it reads first (`x_a` to `x_b` and then `x_b` to `x_a`) needs no `swap` and is quiet.

`miri fix --allow-risky` writes the `swap` after the frame's last pass and imports it (`swap-frame-buffers`), since it changes what the following frames compute. A frame written as `gpu frame i in 0..n` has no block to hold it, so it is rewritten by hand.

## Messages

- `this frame reads what the last one left in one buffer and writes the new values to the other, and never exchanges the two: {pairs}; the names '_a' and '_b' exchange nothing, so the next frame does not read what this one wrote`

## Help

- `` end the frame with {swaps}, from `system.memory`; rename a buffer that is no half of a pair ``
- `` write the frame as a `gpu frame` block holding the pass as a `forall`, and end it with {swaps}, from `system.memory`; rename a buffer that is no half of a pair ``

## Before

```miri
use system.collections.array

gpu var level_a = Array<f32, 4>()
gpu var level_b = Array<f32, 4>()

gpu frame
    forall i in 0..4
        level_b[i] = level_a[i] + 1.0
```

## After

```miri
use system.collections.array
use system.memory.{swap}

gpu var level_a = Array<f32, 4>()
gpu var level_b = Array<f32, 4>()

gpu frame
    forall i in 0..4
        level_b[i] = level_a[i] + 1.0
    swap(out level_a, out level_b)
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
