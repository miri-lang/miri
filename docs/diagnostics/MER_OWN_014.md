## Rule

`exit` ends the process without running a `drop` hook. A value whose release may run one, still owned by the calling frame at a call that may end the process, would never run its hook: a log that never flushes, a connection never closed in order. So such a call is refused, naming the value and the calls leading to the end of the process. A call may end the process when it may reach a `runtime` declaration marked `@diverges("exit")`: directly, through a helper that calls `exit`, through a trait or a class method some implementation of which may, through a method called on a value of a type parameter at each copy binding it to a type whose method may (the refusal names that copy), or through a function value: a function or lambda the call is handed, or a `let` binds, may when its body may; a field may when one of the functions or lambdas the program stores into it may; any other function value (a `var`, a parameter stored into a field, a computed value) is assumed to. A value is owned from the binding that holds it until it is handed to a keeper, moved into another binding, or released with `drop()`; a value released on some paths only is still owned on the others. A value a statement builds only to read (an argument or a receiver the call lends, such as `stop(Log(..))` where `stop` only reads its parameter, or a value read through, such as `Log(..).buf`) is a temporary the calling frame owns until the statement ends (bind it to a name to release it sooner); an argument the callee keeps is the callee's from the call on, and its own body is held to the rule. An operand an operator builds, such as `make()` in `make() == other`, is owned the same way until the operator answers, and released there. A closure the program keeps (bound to a name, stored in a field or a list, handed to a keeper) takes over each such value it captures and holds it until the closure is released: where the block of the binding holding it ends, or, stored anywhere else, where the function creating it returns. A closure has no `drop()`, so create and use it in a function that returns before the call, or pass it straight to the call that runs it, which lends it what it captures and leaves the value yours to release. A value read out of a place, a parameter the caller lends, and a value whose release runs no hook (a number, a string, a class without a hook) need nothing. Release the value first with `drop()`, or return the exit code from `main` (`fn main() int`, then `return code`), where every hook runs as the scopes end.

A method the runtime calls back on elements it holds (`clone`, `compare`, `equals`, `hash`) and a `drop` hook may not end the process at all, since the frame above them is the runtime's and the hooks of everything still live would never run: such a method is refused where it is declared. Such a method or hook of a generic class that may end the process only through a method of its type parameter is refused at the first instance whose type has a method that may, and the refusal names that instance. A trap, such as `panic` or an index out of range, is a failure rather than a path the program chose, and is not refused by this rule.

## Messages

- `` {subject} is live across a call that may end the process, and releasing its type '{ty}' runs a `drop` hook that would never run: it reaches {path}, which ends the process ``
- `` '{name}' is held by {closure} that captured it, live across a call that may end the process, and releasing its type '{ty}' runs a `drop` hook that would never run: it reaches {path}, which ends the process ``
- `` '{type}.{method}' may end the process: it reaches {path}, which ends the process. The runtime calls '{method}' back on elements it holds, and no hook of a value it or its callers hold would run ``
- `` the `drop` hook of '{type}' may end the process: it reaches {path}, which ends the process. A hook runs while a value is released, and the hooks of every value still live would never run ``

## Help

- `` release '{name}' before the call with `{name}.drop()`, or return the exit code from `main` (`fn main() int`, then `return code`) so its hook runs ``
- `` bind the value to a name and release it with `drop()` before the call, or return the exit code from `main` (`fn main() int`, then `return code`) so its hook runs ``
- `` create and use '{closure}' in a function that returns before the call, or pass the closure straight to the call that runs it and release '{name}' with `{name}.drop()` before this one, or return the exit code from `main` (`fn main() int`, then `return code`) so its hook runs ``
- `` create and use '{closure}' in a function that returns before the call, or return the exit code from `main` (`fn main() int`, then `return code`) so its hook runs ``
- `` create and use the closure in a function that returns before the call, or return the exit code from `main` (`fn main() int`, then `return code`) so its hook runs ``
- `` make '{method}' answer without ending the process, and end it, if it must, where the program reads the answer ``
- `` report the failure from the code that releases the value, and let the hook only release what the value holds ``

## Before

```miri
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn finish(code int)
    exit(code)

fn main()
    let log = Log(buf: "pending")
    println(log.buf)
    finish(0)
```

## After

```miri
use system.process

class Log
    var buf String
    fn drop(self)
        println(f"flushed {self.buf}")

fn finish(code int)
    exit(code)

fn main()
    let log = Log(buf: "pending")
    println(log.buf)
    log.drop()
    finish(0)
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
