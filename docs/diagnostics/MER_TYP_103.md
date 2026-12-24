## Rule

An assignment writes its target and has no value. Reading the value of one, plain or compound, is refused at the assignment: as an initializer (`let y = (x += 2)`), an argument, an operand, a returned value, the right side of a chained assignment (`p = q = 3`), a condition (`if done = true`), the last expression of a function or a lambda that returns a value, or the end of a branch or an arm whose value is read. The rule is the same whatever the target is: a variable, a field, an element, a map entry or an appended string.

Write the assignment on its own line, then read the target: `x += 2`, then `let y = x`; `q = 3`, then `p = q`. A branch or an arm read as a value ends, after the assignment, on the value it should yield. A condition written with one `=` was most often meant as the comparison `==`.

An assignment standing as a statement is accepted, and so is one that ends a branch, an arm or a lambda whose value nobody reads. A function that declares no return type and ends on an assignment returns nothing.

## Messages

- `` the value of the assignment to `{target}` is read, but an assignment has no value: it only writes `{target}` ``

## Help

- `` write the assignment to `{target}` on its own line, then read `{target}` ``
- `` write the assignment to `{target}` on its own line, then end the branch on the value it should yield, such as `{target}` ``
- `` to compare `{target}`, write `==`; to assign it, write the assignment on its own line, then read `{target}` ``

## Before

```miri
fn main()
    var total = 5
    let after = (total += 2)
    println(f"{after}")
```

## After

```miri
fn main()
    var total = 5
    total += 2
    let after = total
    println(f"{after}")
```

## Reference

[Type Checker](../reference/types.md)
