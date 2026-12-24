## Rule

A binding at the top level of a module the program imports is never a resource. Only the entry program's top-level code runs, as `main`; a module's top-level statements belong to no scope that ends, so a resource bound there would have no point at which its `drop` hook runs, and no order among such hooks at exit to state. A `let` or `var` there whose type may reach a hook is refused where it is declared: a class or enum with a `drop` hook, and an optional, a tuple, a collection or a class holding one. Create the value inside `main` or the function that uses it, where its scope ends and releases it, and lend it to the functions that need it. A binding whose release runs no hook, such as a number or a class without a hook, is not refused by this rule, and neither is the top-level code of the program itself, which runs as `main`.

## Messages

- `` module-level binding '{name}' holds a resource: releasing its type '{ty}' may run a `drop` hook, and a module's top-level statements belong to no scope that ends, so a binding there is never a resource ``

## Help

- `` create '{name}' inside `main` or the function that uses it, and lend it to the functions that need it: there its scope ends and runs the hook in a known order. ``

## Before

```miri
// file: main.mi
use local.store

fn main()
    println(f"{port()}")

// file: store.mi
class Conn
    var port int
    fn drop(self)
        println("closed")

let conn = Conn(port: 80)

fn port() int
    return 80
```

## After

```miri
// file: main.mi
use local.store

fn main()
    let conn = Conn(port: 80)
    println(f"{port(conn)}")

// file: store.mi
class Conn
    var port int
    fn drop(self)
        println("closed")

fn port(conn Conn) int
    return conn.port
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
