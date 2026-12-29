## Rule

A declaration reuses a name in a way shadowing does not allow. A `let` may shadow an earlier `let` in the same scope, but a `var` may not shadow anything in its scope, a `let` may not shadow a `var` in the same scope, and no declaration may shadow a constant or declare a constant over an existing name. No binding takes a constant's name, whether a `let`, a `var`, a parameter, a lambda's parameter, a loop variable or a name a pattern binds with `var`: inside it, the name would stop meaning the constant, and a match arm naming the constant compares with it. `miri fix` renames a local, a lambda's parameter or a loop variable, with every read of it. The variables one `for` loop binds (`for k, v in m`) each need their own name, and so do the parts one destructuring binding names (`let (a, b) = pair`). To change a variable's value, assign to it. A type parameter may not take the name of a type in scope either: inside its declaration the name would mean the parameter, so `fn big<T implements Comparable, Hashable>` declares a second parameter called `Hashable` rather than a second bound on `T`. Join several bounds with `and`: `T implements Comparable and Hashable`. A method's own type parameter may not take the name of one its class, trait or enum declares: in `class Box<T>`, `fn m<T>` would make `T` mean two types at once.

## Messages

- `Variable '{name}' is already defined in this scope. 'var' cannot shadow existing variables.`
- `Cannot shadow mutable variable '{name}' with an immutable one in the same scope.`
- `Cannot shadow constant '{name}'.`
- `Cannot shadow existing variable/constant '{name}' with a constant.`
- ``Loop variable '{name}' is named twice; each variable a `for` loop binds needs its own name.``
- `'{name}' is bound twice in one destructuring; each part needs its own name`
- `` type parameter `{name}` hides the {kind} `{name}` ``
- `` type parameter `{name}` hides the {owner}'s type parameter `{name}` ``

## Before

```miri
fn main()
    var total = 5
    var total = 10
    println(f"{total}")
```

## After

```miri
fn main()
    var total = 5
    total = 10
    println(f"{total}")
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
