## Rule

A value argument — the `3` in `Buf<T, 3>`, the `Size + K` in `Buf<T, Size + K>` — selects which instantiation of a generic class a program builds, and every instantiation is compiled before the program runs. So each operand of a value argument must be known then: an integer literal, a `const`, or a generic parameter of the enclosing declaration, which the instantiation it runs at binds to a value. A `let` is not one, whatever it is bound to: `let n = 4` then `Array<int, n>` is refused, and declaring `const n = 4` is the repair. A `var`, a parameter, a call, or a field read has no value until the program runs, and an argument built from one names no instantiation. An array's size is a value argument and follows the same rule. The program is refused where the argument is written.

## Messages

- `` `{operand}` is not a compile-time constant, so the value argument of `{class}` names no instantiation ``

## Help

- `` build a value argument from integer literals, `const`s and the value parameters in scope; keep a value known only while the program runs in a field instead of in the type ``
- `` a value argument reads integer literals, `const`s and the value parameters in scope, never a `let`; declare `{operand}` with `const` instead of `let` ``

## Before

```miri
use system.io

fn seven() int
    return 7

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let m = seven()
    let b = Buf<String, 2 + m>("a" + "b")
    println(b.get())
```

## After

```miri
use system.io

const M = 7

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let b = Buf<String, 2 + M>("a" + "b")
    println(b.get())
```

## Reference

[Type Checker](../reference/types.md)
