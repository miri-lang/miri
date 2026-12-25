# Ownership and Resource Management

Miri manages memory with reference counting and inferred borrowing over copy-on-write values. Every struct, tuple, collection and class instance is a value: a second binding shares it until either writes, and the writer copies storage that is still shared, so a write through one name is never seen through another. A class or enum with a `drop` hook is a resource: one owner, moved on assignment, its hook run exactly once. Nothing is a reference. A call lends its arguments, and `out`, declared on the parameter and spelled at the call, is the only way a callee assigns to a caller's value.

## What It Rejects

- Resource variables not consumed before scope exit (warning; the drop method still runs)
- Linear variables not consumed exactly once (error)
- Use-after-move: accessing a consumed variable (error)
- Calling `drop()` on a value the scope does not own — a parameter, `self`, a field, a loop or match binding, or a captured variable (error)
- A class or trait `drop` that takes arguments or is static (error): the name belongs to the drop hook
- Discarding values that must be used (types marked `@must_use`)
- A store that puts an object back into one of its own fields — the object itself, a closure capturing it, or a value holding it (error, `MER_TYP_081`): reference counting never frees a cycle
- A write to a value a closure or nested function captured (error, `MER_TYP_090`): a closure holds its own copy, so the write would be lost when the call ends
- A `clone`, `compare`, `equals` or `hash` a container calls on its elements that keeps a resource it is handed (error, `MER_OWN_006`): the container only lends its elements, so the method cannot become their owner
- A `drop` hook that keeps `self` — stores it, builds a value of it, captures it, or hands it to a callee that keeps it (error, `MER_OWN_007`): the instance is freed when its hook returns, so nothing may hold it after
- A resource read out of a place the code does not own whole — an `out` parameter, a receiver the method restores, an optional field or element, a list element, a loop's element, what a method hands back out of a place of its receiver (`l.element_at(i)`, a getter returning `self.items[i]`), a `match` payload of one of these, or a local bound to one — handed to a function, method, function value or trait slot that keeps it (error, `MER_OWN_008`): the value is only borrowed, so it is taken out first with `replace(c, new)`, `opt.take()` or `list.remove_at(i)`, or copied with `clone()` when its type implements `Cloneable`. A `match` on a value the scope owns hands its payload over instead, consuming the value matched
- A function passed to a method that keeps a resource the method lends it — returns it, stores it, captures it or hands it to a keeper (error, `MER_OWN_009`): a method lends its function parameter the arguments it hands it out of a place it still holds (an element of its receiver, a `for` binding), so `f` is lent each element and a function keeping it is refused. The standard library's `filter`, `map`, `any`, `all`, `count_where`, `flat_map` and `sorted_by` lend each element; `reduce` lends the element but not the accumulator
- A collection operation that copies elements — `clone`, `filter`, `resize`, `push_copy` and their kin — at a resource that does not implement `Cloneable`, or has no `clone` the collection can call (error, `MER_OWN_010`): the copy would be a second holder of one resource. A `Cloneable` element is copied by its own `clone()`; a plain value is shared
- A resource a `match` arm's pattern reads out of the matched value, used after the arm writes that value — assigns it or a place containing it, passes either `out`, or calls on either a method that writes its receiver — or handed to the call making that write (error, `MER_OWN_011`): the binding borrows the payload, and the write releases it. Use the binding before the write, or write the value after the match; a write to a sibling field is accepted, and a binding of a plain value keeps the old payload
- Reading the value of any assignment, plain or compound — `let y = (l[0] = a)`, `show(x = a)`, `p = q = a`, `return (x = a)` (error, `MER_TYP_103`): an assignment has no value, so a resource it stores is held by its target alone. Write the assignment on its own line, then read the target (`l[0] = a`, then `let y = l[0]`)
- A `let` or `var` at the top level of an imported module whose type may reach a `drop` hook (error, `MER_OWN_013`): a module's top-level statements belong to no scope that ends, so a binding there is never a resource. Create the value inside `main` or the function that uses it, and lend it to the functions that need it
- `self = ...` in a method of a class, or in an enum's `init`, `drop`, `clone`, `compare`, `equals` or `hash` (error, `MER_TYP_091`): only an enum method replaces its receiver, writing through to the caller's place, and those methods run on a value nobody gets back

## Key Concepts

- **Three kinds, decided by the type alone**: a value (structs, tuples, collections, strings, class instances without a hook), a resource (a class or enum whose release may run a `drop` hook, and anything containing one), and no reference. What must be reached from many places and changed through any of them is a handle into an arena one owner holds
- **Bitwise values**: A value with only fixed-size, bitwise fields is plain bytes, copied on assignment
- **A call lends**: The callee reads its arguments and the caller keeps them. Whole-program inference decides which callees keep an argument; only a resource argument the callee keeps is consumed by the call, and a call through a function value the compiler cannot see into counts as keeping it. The rule is the same at the top level of a file as inside a function, and the same for the calls an operator or a `for` loop makes: `a + b` consumes `b` exactly when `a.concat(b)` would, and `for x in c` consumes `c` when its `iterator()` keeps it
- **`out`**: Declared on the parameter (`fn bump(n out int)`) and spelled at the call (`bump(out n)`). It names a place rooted at a `var` (the variable, a field, an element, an optional payload bound `Some(var cur)` or an element of a tuple in it, `Some((var a, b))`), written through at most one `out` path per call; no other operand of the call may lend a value containing that place, and an operand naming a sibling sees the value from before the call. The place is taken for the call and restored on every exit
- **Methods**: A method may be called on any binding, `let` included. A method that writes its receiver, called on a lent parameter, writes the caller's value, which is taken for the call and restored after it
- **Loop bindings**: `for e in es` binds the element `es[i]`; assigning through `e` needs `es` writable, calling a method on `e` does not
- **Release**: A hook-free value is released at its last use; a resource where it is consumed, else at its owner's scope end in reverse declaration order. `List` elements are released in index order
- **Drop hook**: A class declares its hook as `fn drop(self)` (or `fn drop()`, since a class method's receiver is implicit), inherits one from its base class, or takes a default `drop` from a trait it implements. Only classes and enums have one: a struct is data only and declares no methods, so no drop hook
- **Calling drop**: `value.drop()` on a local the scope declared, or on a call result, runs the hook at that point and consumes the value; the hook does not run again when the scope ends
- **Linear variables**: Universally unique; cannot be duplicated or dropped without use
- **No cycles**: Nothing is a reference, so a write that would close a cycle writes a copy instead, and every value graph is acyclic

## Per-Code Detail

Use `miri explain MER_OWN_<code>` for detailed guidance on each ownership diagnostic code.
