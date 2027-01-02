## Rule

A call hands an argument to a parameter its callee declares `out`, and does not write `out` before it. The callee writes that argument, so the call says so where it is read: `partition(out arr, lo, hi)`, `step(out grid[i])`. The word stands at both ends, on the parameter and at the call, and a reader of either one sees the write.

The rule holds for every callee with an `out` parameter: a function, a method, a constructor whose `init` declares one, a function value, whose type says which parameters it writes (`step fn(out int)`, called `step(out k)`), and a `gpu fn` being launched (`fill(out dst).launch(grid, block)`). A parameter a function type leaves unnamed is given by its place in the list: `#1` is the first. A method that writes the value it is called on carries no mark, because that value already stands before the method's name.

A named argument carries the word after its name, on the place it marks: `partition(items: out arr, from: lo)`. The order the arguments are written in does not matter. Written before the name, `partition(out items: arr)`, it is a syntax error (`MER_PAR_001`).

What may follow `out` is the same as before: a `var`, an `out` parameter, a method's own `self`, or a path of fields and elements from one. `miri fix` writes the word for you.

An argument written in parentheses of its own, `bump((k))`, gets the message and no automatic repair, since `out (k)` reads as a call to a function named `out`. Drop the parentheses first.

## Messages

- `this call writes '{place}' and does not say so: '{func}' declares the parameter '{param}' 'out'`
- `this call writes '{place}' and does not say so: the function it calls declares the parameter '{param}' 'out'`

## Help

- `spell 'out' before the argument: 'out {place}'`
- `spell 'out' after the argument's name: '{param}: out {place}'`

## Before

```miri
fn bump(count out int)
    count += 1

fn main()
    var visits = 1
    bump(visits)
    println(f"{visits}")
```

## After

```miri
fn bump(count out int)
    count += 1

fn main()
    var visits = 1
    bump(out visits)
    println(f"{visits}")
```

## Reference

[Type Checker](../reference/types.md)
