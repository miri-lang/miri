## Rule

The name `gpu` (lowercase) is deprecated and will be removed in a future release. Use `kernel` instead. Both refer to GPU kernel code context, but the new name aligns with Miri's terminology.

## Messages

- `` `{old}` is deprecated; use `{new}` instead ``

## Help

- `` Rename `{deprecated}` to `{replacement}`. The alias is removed one release after this. ``

## Before

```miri
gpu fn process()
    let result = gpu_context.thread_idx.x
    return
```

## After

```miri
gpu fn process()
    let result = kernel.thread_idx.x
    return
```

## Reference

[Naming and Identifiers](../reference/naming.md)
