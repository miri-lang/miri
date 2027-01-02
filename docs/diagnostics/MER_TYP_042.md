## Rule

An assignment was attempted to a variable or field declared as immutable. Variables declared with `let` cannot be reassigned; use `var` to create a mutable binding if reassignment is needed.

Writing a field or an element through a `let` binding (`p.x = 5`, `xs[0] = 9`) is the same mistake. `miri fix` rewrites the declaration's `let` as `var` through the `let-to-var` repair whether the binding itself is reassigned or something is written through it. A parameter its caller lends is declared `out` instead, through the `declare-out-parameter` repair. A constant has no `let` to rewrite and gets no repair.

A constant is built anew wherever it is read, so a write to one would land in a copy nobody reads. Assigning into a constant (`TABLE[0] = 1`) and calling a method that writes its receiver on a constant or on a path into one (`TABLE.sort()`, `GRID[0].reverse()`) are each refused once, naming the constant. Copy the constant into a `var` and write that: `var value = TABLE`, then `value.sort()`. Methods that only read a constant (`TABLE.length()`) are accepted.

A method that writes its receiver, called on a parameter the function was lent or on a place in one (`xs.push(1)`, `w.cells[0].clear()`), is refused at that call, and so is a runtime function whose `@writes` names that argument. Through a trait or a base class, a method writes when the body of any type implementing or extending it does. On a value of a type parameter (`fn go<T extends Agent>(a T) int: a.step()`) it is judged for each type the function is compiled for: `go(stone)` is accepted where `Stone.step` only reads, and `go(robot)` is refused at that call where `Robot.step` writes. Declare the parameter `out`, or, where a `var` copies it, copy it into a `var` and write the copy. An instance of a class is not copied by a `var`, which names the caller's instance too, so where the place is one or is reached through one, `out` is the only repair. `miri fix` writes the declaration, waiting for `--allow-risky` where other files may call the function, and a second run marks the calls. A method a trait, a base class or a subclass declares too is changed in each declaration by hand.

A field its class declares with `let` is fixed once the instance is built: only the class's own `init` sets it, on `self`. Assigning it anywhere else, through any binding and in a subclass too, is refused; declare the field with `var` if it must change.

Handing a place to an `out` parameter is a write too, so a field or an element of a `let` (`step(out grid[0])`) is refused the same way and gets the same repair. A place reached from a parameter the caller lends is repaired by declaring that parameter `out`, which writes the caller's value, or, where no class instance lies on the way, by copying it into a `var`, writing the copy and returning it.

A payload bound `Some(var cur)` is the payload of the optional the `match` reads, not a copy of it, so an assignment through `cur` (`cur.value = 2`, `cur = node`) or an `out` argument (`insert(out cur.left, v)`) writes that payload in place. That is how a tree grows by insertion: `insert(root out Node?, v int)` matches `root`, binds `Some(var cur)`, and hands `cur.left` or `cur.right` to itself, so every node is built once, where it stays, and nothing is copied. The same holds for an element of a tuple the payload holds, bound `Some((var a, b))`. The matched value must be writable: a `var`, an `out` parameter, a field of `self`, or the element a `for` loop's binding names, or a field or an element of one; a write through `cur` then writes that receiver or that element. Over a `let` it is refused naming the `let` and repaired by declaring it `var`; over a parameter the caller lends it is repaired by declaring the parameter `out`; over a constant or the binding of a loop over a value that is no place, copy the value into a `var` and match that. A structure changed through many places at once, rather than down one path, keeps its nodes in an arena and links them by handle.

A vector's leading read (`v.xy`, `v.xyz`) is a new, shorter vector, not a place, so an assignment through it (`v.xy = w`, `v.xyz.x = 1.0`) or an `out` argument of it is refused whatever binding it is read off: assign the components one at a time (`v.x = w.x`), or build a new vector and assign it whole (`v = Vec4(w, v.z, v.w)`).

A `for` loop's binding is the element it iterates, so an assignment (`x = 5`, `x += 1`, `p.hp = 1`, `row[0] = 9`) or an `out` argument through it writes that element when the loop walks a `var`, an `out` parameter, `self`, or a field or an element of one. Over a `let` it is refused naming the `let` and repaired by declaring it `var`, and over a parameter the caller lends it is repaired by declaring the parameter `out`. Over a constant it is refused as an assignment to an immutable binding; copy the constant into a `var` and loop over that. A map's key and a set's element are found by their hash, so neither is ever written through a loop binding, by an assignment or by a method that writes its receiver; a map's value binding is not assigned through either, so store the new value under its key (`m[k] = 7`).

## Messages

- `Cannot assign to immutable variable '{var}'`
- `Cannot assign to field of immutable variable`
- `Cannot assign to element of immutable variable`
- `Cannot assign to field '{field}': its class declares it with 'let'`
- `Cannot assign to '{place}': '{const}' is a constant, built anew wherever it is read, so the write would never be seen`
- `'{call}' writes the constant '{const}', which is built anew wherever it is read, so the write would never be seen`
- `'{callee}' writes '{place}'{through}, a parameter its caller lends: only a parameter declared 'out' is written for the caller`
- `'{callee}' writes '{place}'{through}, a place in '{name}', a parameter its caller lends: only a parameter declared 'out' is written for the caller`
- `'{instance}' calls '{method}', which writes '{place}'{through}, a parameter its caller lends: only a parameter declared 'out' is written for the caller`
- `'{instance}' calls '{method}', which writes '{place}'{through}, a place in '{name}', a parameter its caller lends: only a parameter declared 'out' is written for the caller`
- `'{instance}' reaches '{function}', whose call of '{method}' writes '{place}'{through}, a parameter its caller lends: only a parameter declared 'out' is written for the caller`
- `Invalid assignment target`
- `Cannot assign to '{place}': it reads {components} of '{vector}' into a new {shorter}, which no write lands in`
- `'out' parameter '{param}' is handed '{place}': it reads {components} of '{vector}' into a new {shorter}, which no write lands in`
- `'out' parameter '{param}' is handed '{place}', but '{var}' is immutable: it is declared with 'let', and a call writes only a place rooted at a 'var', an 'out' parameter or 'self'`
- `'out' parameter '{param}' is handed '{place}', but '{var}' is immutable: it is a parameter its caller lends, and a call writes only a place rooted at a 'var', an 'out' parameter or 'self'`
- `'out' parameter '{param}' is handed '{place}', but '{var}' is immutable: it is a constant, and a call writes only a place rooted at a 'var', an 'out' parameter or 'self'`
- `'out' parameter '{param}' is handed '{place}', but '{var}' is immutable: it is the binding of a 'for' loop, and a call writes only a place rooted at a 'var', an 'out' parameter or 'self'`
- `'out' parameter '{param}' is handed '{place}', a path through the field '{field}', which its class declares with 'let'`
- `'{pattern}' names the payload of '{matched}' as a place, but '{root}' is immutable: {what}, and a write lands only in a place rooted at a 'var', an 'out' parameter or 'self'`
- `'{pattern}' names the payload of '{matched}' as a place, a path through the field '{field}', which its class declares with 'let'`
- `Cannot write '{place}': the loop binding '{binding}' is {what} of '{root}', which is declared with 'let'`
- `Cannot write '{place}': the loop binding '{binding}' is {what} of '{root}', a parameter its caller lends`
- `Cannot write '{place}': the loop binding '{binding}' is a key of the map the loop walks, and a map finds each entry by the hash of its key, so a key is never written in place`
- `Cannot write '{place}': the loop binding '{binding}' is an element of the set the loop walks, and a set finds each element by its hash, so an element is never written in place`

## Help

- `declare '{root}' with 'var' ('var {root} = …'), then match '{matched}'`
- `declare the parameter '{root}' 'out' ('{root} out{declared}') to write the caller's value`
- `declare the parameter '{name}' 'out' ('{name} out{declared}') to write the caller's value, or copy it into a 'var' ('var copy = {name}') and write the copy`
- `declare the parameter '{name}' 'out' ('{name} out{declared}') to write the caller's value`
- `declare the parameter '{name}' of '{function}' 'out' ('{name} out {declared}') to write the caller's value, or use '{called}' at a type whose '{method}' only reads`
- `declare the parameter '{name}' in '{function}' 'out' ('{name} out {declared}') to write the caller's value, or use '{called}' at a type whose '{method}' only reads`
- `copy it into a 'var' ('var value = {matched}') and match 'value'`
- `declare the field '{field}' with 'var' in its class`
- `assign the components one at a time ({assignments}), or build a new vector and assign it whole ('{holder} = {type}(…{kept})')`

## Before

```miri
struct Node
    value int
    left Node?
    right Node?

fn insert(root Node?, v int)
    match root
        Some(var cur)
            if v < cur.value
                insert(cur.left, v)
            else
                insert(cur.right, v)
        None
            root = Node(value: v, left: None, right: None)

fn main()
    var root Node? = None
    insert(root, 5)
```

## After

```miri
struct Node
    value int
    left Node?
    right Node?

fn insert(root out Node?, v int)
    match root
        Some(var cur)
            if v < cur.value
                insert(out cur.left, v)
            else
                insert(out cur.right, v)
        None
            root = Node(value: v, left: None, right: None)

fn main()
    var root Node? = None
    insert(out root, 5)
    insert(out root, 3)
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
