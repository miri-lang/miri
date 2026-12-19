## Rule

Every effect of a kernel — each buffer write, each atomic operation, each write through an `out` argument, each warp operation or barrier — sits under a guard that pins a thread coordinate with `==`, so the threads along that coordinate that the guard leaves out do nothing. The launch still starts them. Inside `if i == 0`, a pass over `0..4` launches four threads and one of them works.

This is a warning, never an error, and the compiler does not change the launch by itself: it names the narrowed launch, which gives the same result. For a `gpu forall` that is the range the guard leaves, `0..1` for `if i == 0` and `3..4` for `if i == 3`, with every coordinate the guard does not pin left as written. For a `gpu fn` it is the launch one wide in each pinned dimension, reported at the launch, since the kernel's body cannot see how wide it is launched; that is offered only when the guard pins each coordinate at zero, the one value a one-wide dimension runs, and the kernel does not read the size it narrows (`kernel.block_dim`, `kernel.grid_dim`). The guard then holds for every thread, so it may stay or go. Where a range is no number the compiler knows, the warning names the coordinates instead of counting threads, and the narrowed launch runs as the wide one does only when the wide range holds the value the guard pins.

Nothing is reported when the other threads contribute something: a write, an atomic operation, or a write to a value from outside the kernel outside the guard. A warp operation or a barrier anywhere keeps the launch quiet, since what it gives one thread depends on the others. An ordering guard pins nothing, so a stencil that skips its edges (`if i > 0 and i < n - 1`) and a bounds check over a launch rounded up to whole blocks (`if kernel.global_idx.x < n`) are quiet.

## Messages

- `idle threads: every effect of the pass sits under a guard pinning {pins}, so of the {launched} threads launched, {working} {verb} work`
- `idle threads: every effect of the pass sits under a guard pinning {pins}, so every thread with another {names} does nothing`
- `the launch of '{kernel}' with grid '{grid}' and block '{block}' leaves threads idle: every effect of '{kernel}' sits under a guard pinning {pins}, so of the {launched} threads launched, {working} {verb} work`
- `the launch of '{kernel}' with grid '{grid}' and block '{block}' leaves threads idle: every effect of '{kernel}' sits under a guard pinning {pins}, so every thread with another {names} does nothing`

## Help

- `launch only the threads that work, and the guard then holds for every one: {narrowed}`
- `launch only the threads that work, and the guard then holds for every one: {narrowed}, run only when the range holds the value the guard pins`

## Before

```miri
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..4
        if i == 0
            out[0] = 7
    let host = out
    println(f"{host[0]}")
```

## After

```miri
fn main()
    gpu var out = [0, 0, 0, 0]
    gpu forall i in 0..1
        out[0] = 7
    let host = out
    println(f"{host[0]}")
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
