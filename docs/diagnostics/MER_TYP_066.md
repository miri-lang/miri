## Rule

An `out` parameter was used incorrectly. A call takes the place it hands to an `out` parameter, and takes each variable once: two `out` arguments may not start at the same variable, whether both name it whole or both name places inside it. `swap(out v[i], out v[j])` is refused because nothing proves `i` and `j` differ, and when they do not, both writes land in one element. The rule is per variable, not per place: `fill(out h.tags, out h.small)` is refused too, though its two fields are different places. Copy one of the two places into a `var`, pass that, and store it back after the call. An `out` argument beside an ordinary one that reads the same variable is accepted: `f(out v[i], v[j])` hands the second the value `v[j]` held before the call.

A call may not lend a value containing a place it writes. When an `out` argument is a field or an element, no other argument, and not the value a method is called on, may name the variable it starts at or a path toward it: `put(out h.tags, h)`, `h.swap_from(out h.conn)`, `put(out v[0].conn, v)` and `bump(out v[i], v)` are refused, and so is `put(out v[i].conn, v[j])`, since nothing proves `i` and `j` differ. The callee would read the place through that value while it writes the place. Copy the place into a `var`, pass that, and store it back after the call. A sibling that is not on the way to the place, `rename(out h.tags, h.name)`, is accepted. The place itself lent beside its `out` argument is refused the same way: `f(out x, x)`, `f(out p.n, p.n)` and `c.absorb(out c)`, since the callee would read a copy of a value it is writing. Pass the place once, and lend what the call reads from it as a value of its own, made before the call: `let before = x`, then `f(out x, before)`. Two elements of one collection are siblings rather than one place, so `f(out v[i], v[j])` is still accepted.

A method that writes its receiver takes the place it is called on the same way, so the same call may not lend a value containing that place. When `strike` assigns a field of `self`, `world.entities[0].strike(world)` is refused, since `strike` would read its own entity through `world` as it was before the call, and so are `self.entities[0].strike(self)`, `e.strike(world)` in a loop `for e in world.entities`, and `c.absorb(c)`. Pass the part the method reads, `world.entities[0].strike(world.gravity)`, or read the value before the call: `let before = world`, then `world.entities[0].strike(before)`. An `out` argument holding the receiver, `world.entities[0].absorb(out world)`, is refused the same way, and a copy of `world` would lose what the call writes there, so copy the receiver instead: `var value = world.entities[0]`, `value.absorb(out world)`, then `world.entities[0] = value`. A sibling, `p.left.absorb(p.right)`, a part of the receiver, `w.admit(w.entities[1])`, and another element of one collection, `v[i].absorb(v[j])`, are accepted, and so is any argument of a method that only reads.

A resource has one owner and no value from before the call, so a call may not lend one beside a write of its own that may release it, whoever makes the write. Three writes count: a method's to its receiver, `p.replace(p.held)` where `replace` assigns `self.held`; an `out` argument's, `read(out pool, pool.conn)` and `pool.conn.read(out pool)`; and one a closure written as an argument makes, `run(fn(): p.reset(1), p.held)`. A resource a closure captures is lent for the whole call too, so `run(fn(): p.show(), out p)` is refused. A closure bound to a name, stored or returned has taken over what it captured, so lending a part of that afterwards is a use of a moved value instead (`MER_OWN_003`). The call is accepted only when the two places are proven apart: they part at different fields, `p.replace(p.other)`, or at different constant indexes of a list or an array, `ps[0].swap_from(ps[1].held)`, where a constant is an integer literal or the name of a `const`. Any other two indexes may be equal, so `ps[i].swap_from(ps[j].held)` is refused, as is `a.swap_from(b.held)` for two loop bindings over one list. The message says how the two places meet: the write may release the resource, it is the same place, it may be, or it holds that place. Read what the call needs before it, and pass that: `let v = ps[j].held.val`, then `ps[i].reset(v)`. Elements that are not resources are not held to this: `v[i].absorb(v[j])` lends the value from before the call.

An override must also declare `out` on the same parameters as the method it overrides.

## Messages

- `same variable passed twice as 'out': '{name}' appears more than once`
- `same variable passed twice as 'out': '{first}' and '{second}' are both places in '{name}', and a call takes a variable once`
- `'out' parameter '{param}' is handed '{place}', and the call also lends '{value}', a value holding that place: a call may not lend a value containing a place it writes`
- `'out' parameter '{param}' is handed '{place}', and the call is made on '{value}', a value holding that place: a call may not lend a value containing a place it writes`
- `'out' parameter '{param}' is handed '{place}', and the call also lends '{value}', the same place: a call may not lend a value containing a place it writes`
- `'out' parameter '{param}' is handed '{place}', and the call is made on '{value}', the same place: a call may not lend a value containing a place it writes`
- `'{method}' writes '{receiver}', and the call also lends '{value}', a value holding that place: a call may not lend a value containing a place it writes, since '{method}' would read '{receiver}' through '{value}' as it was before the call`
- `'{method}' writes '{receiver}', and the call also lends '{value}', the same place: a call may not lend a value containing a place it writes, since '{method}' would read '{receiver}' through its argument as it was before the call`
- `'{method}' writes '{place}', and the call also lends '{value}', {relation}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read`
- `'{function}' writes '{place}' through an 'out' parameter, and the call also lends '{value}', {relation}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read`
- `'{function}' writes '{place}' through an 'out' parameter, and the call is made on '{value}', {relation}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read`
- `'{function}' writes '{place}' through an 'out' parameter, and a closure the call is handed captures '{value}', {relation}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read`
- `a closure handed to '{function}' writes '{place}', and the call also lends '{value}', {relation}: a call may not lend a resource its own write may release, since a resource has no value from before the call to read`
- `Method '{method}' has incompatible 'out' modifier for parameter '{param}' (position {position}): parent declares {parent}, child declares {child}`

## Help

- `pass a different 'var' to each 'out' parameter`
- `a call takes each variable once, whichever places in it the arguments name; copy '{place}' into a 'var' ('var value = {place}'), pass 'out value', then store it back ('{place} = value')`
- `copy it into a 'var', pass that and store it back: 'var value = {place}', pass 'out value', then '{place} = value'`
- `pass 'out {place}' once, and read what the other argument needs from it before the call: for a value, 'let before = {place}', then pass 'before' where '{place}' is lent`
- `pass the part of '{value}' that '{method}' reads, or read it before the call: 'let before = {value}', then pass 'before'`
- `read it before the call: 'let before = {value}', then pass 'before'`
- `call '{method}' on a copy and store it back: 'var value = {receiver}', call '{method}' on 'value', then '{receiver} = value'`
- `declare the 'out' parameter of '{method}' for the part of '{value}' it writes, and pass that part; '{receiver}' is a resource, so it cannot be copied out of '{value}' for the call`
- `read what '{method}' needs from '{value}' before the call and pass that; '{value}' is a resource, so no second name keeps its old value`
- `read what '{function}' needs from '{value}' before the call and pass that`
- `read what '{function}' needs from '{value}' before the call, and pass that to a function that takes 'out {place}' alone`
- `read what the closure needs from '{value}' before the call, and capture that`
- `write '{place}' once '{function}' has returned: have the closure answer what to change, or collect it in a value of its own`

## Before

```miri
use system.collections.list

fn swap(a out int, b out int)
    let t = a
    a = b
    b = t

fn main()
    var v = List([1, 2, 3])
    let i = 0
    let j = 2
    swap(out v[i], out v[j])
```

## After

```miri
use system.io
use system.collections.list

fn swap(a out int, b out int)
    let t = a
    a = b
    b = t

fn main()
    var v = List([1, 2, 3])
    let i = 0
    let j = 2
    var value = v[j]
    swap(out v[i], out value)
    v[j] = value
    println(f"{v[0]} {v[1]} {v[2]}")
```

## Reference

[Type Checker](../reference/types.md)
