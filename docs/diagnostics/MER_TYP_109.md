## Rule

A call writes `out` before an argument whose parameter the callee does not declare `out`. The callee only reads that argument, so the mark promises a write that never happens. Drop the word at the call. If the function is meant to write the argument, declare the parameter `out` instead (`count out int`), and keep the word at every call. A named argument is held to the same rule: `show(count: out visits)` is refused, and `show(count: visits)` is the repair.

A constructor of a struct, an enum variant or a built-in collection takes its arguments to keep, and writes none of them, so none of its arguments is marked. The same holds for a parameter of a `gpu fn` that the kernel only reads.

## Messages

- `this call marks '{place}' 'out', but the parameter '{param}' of '{func}' is not declared 'out', so the call does not write it`
- `this call marks '{place}' 'out', but the parameter '{param}' is not declared 'out', so the call does not write it`
- `this call marks '{place}' 'out', but {callee} declares no 'out' parameter there, so the call does not write it`

## Help

- `drop 'out' here, or declare the parameter 'out' ('{param} out {type}') if the function is to write it`
- `drop 'out' here: an argument is marked 'out' only where the parameter it is handed to is declared 'out'`

## Before

```miri
fn show(count int)
    println(f"{count}")

fn main()
    var visits = 1
    visits += 1
    show(out visits)
```

## After

```miri
fn show(count int)
    println(f"{count}")

fn main()
    var visits = 1
    visits += 1
    show(visits)
```

## Reference

[Type Checker](../reference/types.md)
