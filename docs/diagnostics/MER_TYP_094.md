## Rule

A call passes a constant to a parameter whose guard compares it with a constant, and the guard does not admit it. A guard is written after the parameter's type (`n int >= 0`, `d int not 0`) and is checked when the function is entered; when both the argument and the guard's value are known before the program runs, the compiler checks it at the call instead, so the program is refused rather than stopped. Pass a value the guard admits, or check the value before the call and take another path when the guard would not hold. A value computed at run time is still checked on entry, and stops the program with `MER_RT_004` when the guard refuses it.

## Messages

- `the argument {value} is refused by the guard of parameter '{name}': {name} {requirement} {bound}`

## Help

- `` pass a value the guard admits, or check the value before the call and take another path when `{guard}` does not hold ``

## Before

```miri
use system.io

fn half(n int > 0) int
    return n / 2

fn main()
    println(f"{half(0)}")
```

## After

```miri
use system.io

fn half(n int > 0) int
    return n / 2

fn main()
    println(f"{half(4)}")
```

## Reference

[Type Checker](../reference/types.md)
