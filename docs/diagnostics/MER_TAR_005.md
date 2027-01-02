## Rule

A parallel construct (such as `forall`) contains an invalid pattern. This code covers a family of violations: loop-carried accumulators that make iterations order-dependent, incorrect number of loop variables, or other restrictions on how `forall` may be structured. The `forall` keyword requires iterations to be independent. A `return` in a `forall` or `gpu frame` body ends that index's pass, as the end of the body does, so it carries no value: write `return` alone, and store a result in a buffer the body writes. A `break` or `continue` directly in such a body is refused on every target: the body is one index's pass, not a loop, and the passes run in no promised order. `return` ends this pass; to stop early, use `for`. In a `for` or `while` inside the body they control that loop. A `forall` range is a set of indices that runs upward and holds no negative index: a range the compiler sees running downward (`5..2`; write the same indices upward, `3..6`), holding a negative index (`-2..5`) or with no values (`0..0`) is refused, and one computed at run time that runs downward or holds a negative index stops the program instead (`MER_RT_023`).

A kernel's threads must not race: no element one thread writes may be read or written by another thread of the same launch. The compiler compares every write with itself and with every other access to its buffer over the launch's ranges. A write's index must spell each element once: it uses every thread coordinate whose range holds more than one value, and each coordinate's stride clears the elements the coordinates below it span, as `y * w + x` does with `x` in `0..w`. A cast keeps an index only where its type holds every value the index takes, since a narrowing cast wraps: `out[i as u8]` is refused over `0..512`, where threads 0 and 256 both reach element 0, and accepted over `0..256`; in a `gpu fn`, whose ranges are known only at a launch, a narrowing cast is judged at each launch, so `dst[kernel.global_idx.x as u8]` is accepted at a launch of 128 threads and refused at one of 512, and a guard compared through the cast pins only at a launch the cast holds over. Two accesses must not reach one element from two threads, so `out[i] = out[i + 1]` is refused while `out[i] = out[i] + 1` is not. Where the numbers are known, the refusal names two threads that meet. A `gpu fn` cannot see its launch, so its accesses are proven at each launch, over that launch's grid and block: a thread is told apart by its block (`kernel.block_idx`) and its place in the block (`kernel.thread_idx`), and `kernel.global_idx` is the two combined. A write to a `shared` array is checked across the threads of one workgroup, which share `kernel.block_idx` and its copy of the array, so `tile[kernel.thread_idx.x]` is one element per thread at any grid size and `tile[0]` written by every thread is refused. Each dimension an index leaves out must be a literal `1` at the launch: `dst[kernel.global_idx.x]` launches as `Dim3(n, 1, 1)` blocks of `Dim3(32, 1, 1)` threads, and `dst[kernel.thread_idx.x]` only as one block. A warp lane is no thread coordinate, since how many lanes a warp holds is the device's. A guard leaves an access to the threads that pass it: inside `if i == 0`, only thread 0 writes, so `out[0] = 7` is accepted. A guard pins each coordinate it compares by `==` with a value every thread shares, `and` joining the comparisons, on the path where the comparison holds: the `then` of `if i == 0`, the `else` of `if i != 0` (and of `if x != 0 or y != 0`), a `match` arm whose pattern is the literal `0` on `i`, an arm guard `if i == 0`, and the rest of a block after `if i != 0: return` (or `break`, `continue`). `or` of equalities, `and` of inequalities, ordering comparisons, `_` and binding arms, an arm of several patterns, and the code past the block of an early `return` pin nothing. In a 2-D pass `if x == 0` leaves a column, so `out[0]` is refused there and `out[y]` accepted. `kernel.global_idx.x == 0` leaves one thread of a launch one wide in y and z; `kernel.warp.lane_id == 0` and `kernel.thread_idx.x == 0` hold once in every warp or block. A write one thread makes is still compared with the other accesses: `if i == 0: out[5] = v` beside `out[i] = w` over `0..8` races with thread 5. The repairs: use the range's own bound as the stride; read from one `gpu var` buffer, write into a second one and exchange the two after the pass (`swap(out grid, out next)`, from `system.memory`); give each thread its own run of elements (`out[2 * i]` and `out[2 * i + 1]`); or, to combine values from many threads, use an atomic element (`Array<Atomic<T>, N>`) or `.reduce`.

## Messages

- `loop-carried accumulator '{name}' makes 'forall' iterations order-dependent; 'forall' requires independent iterations (reductions are not yet supported)`
- `forall: expected 1, 2, or 3 loop variables, got {count}`
- `2D forall requires two comma-separated ranges`
- `2D forall requires exactly two ranges`
- `3D forall requires three comma-separated ranges`
- `3D forall requires exactly three ranges`
- `forall dimension {dim}: range must be a bounded numeric range like '0..n'`
- `forall dimension {dim}: range start must be Int, got {type}`
- `forall dimension {dim}: range end must be Int, got {type}`
- `'gpu forall' requires a bounded numeric range like 'a..b' or 'a..=b'`
- `'gpu forall' range {dim} start must be Int, got {type}`
- `'gpu forall' range {dim} end must be Int, got {type}`
- `forall range {start}..{end} runs downward: a forall range runs upward`
- `forall range {start}..{end} holds a negative index {start}`
- `forall range starts at {start}: a forall index is never negative`
- `forall range ends at {end}, below zero: it runs downward or holds a negative index`
- `forall range {start}..{end} has no values, so the loop would run nothing`
- `'gpu forall' requires at least one gpu-resident buffer; none found (annotate data with 'gpu let')`
- `'{keyword}' in a '{construct}' body has no loop to control: a '{construct}' body is one index's pass, not a loop`
- `'return' in a '{construct}' body takes no value: it ends this index's pass, and a '{construct}' body produces no value`
- `gpu frame requires exactly 1 loop variable`
- `'gpu frame' requires a bounded numeric range like 'a..b' or 'a..=b'`
- `'gpu frame' requires Int-literal range start`
- `'gpu frame' range end must be Int, got {type}`
- `gpu frame block body must be a block statement`
- `'gpu frame' block must contain at least one 'gpu forall' pass`
- `'gpu frame' block may only contain 'gpu forall' passes, 'swap(out a, out b)' of two gpu buffers, or a literal-count 'for _ in 0..k' repeat around them`
- `'gpu frame' repeat body may only contain 'gpu forall' passes and 'swap(out a, out b)' of two gpu buffers`
- `` a 'gpu frame' exchanges device buffers only, and neither value exchanged here is a `gpu var` ``
- `'gpu frame' pass must write at least one gpu buffer`
- `'gpu forall' reads constant '{name}' of type '{type}', which a kernel cannot hold: a kernel reads a constant only as a number, a bool, an array of numbers or a tuple of numbers and bools.`
- `concurrent write to {storage} '{buffer}': the index of '{place}' is not provably unique per thread: {reason}`
- `concurrent access to gpu buffer '{buffer}': the write '{write}' and the {access} '{other}' may reach one element from two threads: {reason}`
- `the launch of '{kernel}' with grid '{grid}' and block '{block}' races: {message}`
- `plain store into '{place}', an element of the atomic buffer '{buffer}': it reads the element and writes it back in two steps, and another thread may write it in between`

## Before

```miri
use system.gpu

fn main()
    var sum = 0
    gpu forall i in 0..4
        sum = sum + i
```

## After

```miri
use system.gpu

fn main()
    gpu let arr = [0, 1, 2, 3]
    let sum = arr.reduce(0, fn(acc int, x int) int: acc + x)
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
