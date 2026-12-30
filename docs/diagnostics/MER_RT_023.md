## Rule

A `forall` range computed while the program ran cannot be covered, so the program stopped before the loop's first pass, or before its launch on a GPU. A `forall` covers its range as a set of indices, one per pass or thread, and two rules hold for that set. The range runs upward: its start is at most its end, and a start equal to the end of `start..end` covers nothing and runs no pass (`0..n` with `n` zero is a loop that does nothing). And no index is negative: a range that covers any index starts at zero or above. A range the compiler can see breaking either rule, its bounds literals, `const`s or arithmetic on them, is refused when the program is compiled instead (`MER_TAR_005`); this is the check for bounds computed at run time. Check computed bounds before the loop, or loop over the values with `for`, which counts down when its start is past its end and counts through negative numbers.

## Messages

- `Invalid Forall Range`
- `forall range {start}..{end} runs downward; a forall range runs upward`
- `forall range {start}..{end} holds a negative index {start}`

## Before

```miri
use system.io

fn first_row(height int) int
    return height - 3

fn main()
    let start = first_row(1)
    forall i in start..4
        println(f"{i}")
```

## After

```miri
use system.io

fn first_row(height int) int
    return height - 3

fn main()
    let start = first_row(1)
    if start >= 0
        forall i in start..4
            println(f"{i}")
    else
        for i in start..4
            println(f"{i}")
```

A range whose start may come out past its end is checked the same way: cover `end..start` upward when the start is past the end, or loop with `for`, which runs down.

## Reference

[Runtime Errors and Traps](../reference/runtime.md)
