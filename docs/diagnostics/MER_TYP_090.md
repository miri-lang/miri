## Rule

A closure holds a copy of each value it captures, made when the closure is created, and every call starts over from that copy. A write to a captured value would be gone when the call ends, so it is refused where it is written: an assignment or compound assignment to a captured binding, a write to an element or field of a captured value, a call of a method that writes its receiver on a captured value, and passing a captured value as an `out` argument. The same goes for a function declared inside another function, and for a capture reached through a nested closure.

A class instance and a value held through a trait are references: a write through one persists, so it is allowed, and it is where state that must outlive a call belongs. A closure's own parameters and locals are its own to write, including one that shadows a captured name.

State a closure changes is passed to it: declare a parameter `out` (`fn(n out int)`) and hand it the variable at each call (`f(out n)`). The write is part of the closure's type, so a parameter, a field or a return type that holds it is written `fn(out int)`.

## Messages

- `` a write to '{name}' would be lost when the call ends: the closure holds its own copy, made when it was created ``

## Help

- `` pass the state as an `out` parameter of the closure, or hold the state in a class: a closure that captures an instance shares it, so a write through it persists ``

## Before

```miri
use system.io

fn make_counter() fn() int
    var n = 0
    return fn() int:
        n += 1
        return n

fn main()
    let counter = make_counter()
    println(f"{counter()}")
```

## After

```miri
use system.io

fn make_counter() fn(out int) int
    return fn(n out int) int:
        n += 1
        return n

fn main()
    let counter = make_counter()
    var n = 0
    println(f"{counter(out n)} {counter(out n)}")
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
