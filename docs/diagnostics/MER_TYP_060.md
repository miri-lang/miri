## Rule

An `async` or `await` keyword was used in an invalid context. These keywords are reserved for asynchronous function definitions and expressions; `async` functions cannot be used where synchronous code is required, and `await` can only appear inside `async` functions. No function returns a `Future` a program can await, so the repair is to call the function directly.

## Messages

- `'await' can only be used in async functions or at the top level`

## Before

```miri
fn process() i32:
  let result = await async_operation()
  0
```

## After

```miri
fn operation() i32
    return 1

fn process() i32
    let result = operation()
    return result
```

## Reference

[Type Checker](../reference/types.md)
