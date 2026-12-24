## Rule

A function or a method marked `@must_use` returns something its caller is meant to read: a `bool` that says whether a write happened, a count, a fresh value. A call to one whose result nobody reads is warned about, naming the function. The call still runs, and the program still compiles. The mark on a function or method with no return type is refused (`MER_TYP_013`): there is no result to read.

The result is read when the call is tested (`if put(3)`), bound (`let ok = put(3)`, `let _ = put(3)`), passed, returned, or ends a function that returns it. It is ignored when the call stands as a statement, ends a branch or an arm of an `if` or a `match` whose value nobody reads, or ends a lambda that returns nothing.

The mark is found through the declaration the call reaches. A method carries it from every declaration it overrides: a method a base class declares, or a trait method it implements. A call whose result has a type marked `@must_use`, such as a `Result`, is refused as `MER_OWN_004` instead, with no warning beside it.

## Messages

- `` the result of `{function}` is ignored, but `{function}` is marked `@must_use` ``

## Help

- `` read the result of `{function}`: test it with `if`, bind it with `let`, or return it ``

## Before

```miri
@must_use
fn reserve(seats int) bool
    return seats <= 4

fn main()
    reserve(3)
    println("done")
```

## After

```miri
@must_use
fn reserve(seats int) bool
    return seats <= 4

fn main()
    if reserve(3)
        println("reserved")
```

## Reference

[Type Checker](../reference/types.md)
