## Rule

A `for` loop's binding is the element it iterates. A loop by position over a list or an array held in a `var`, a parameter, a field or an element of one binds it to the element slot itself, so a method that writes its receiver, called on the binding, an assignment through it (`x = 5`, `x += 1`, `p.hp = 1`) or an `out` argument it is handed writes that element.

A loop over a value that is no place has no slot to bind to: each pass hands out a copy. That is the case for a call's result (`for row in make()`), a slot of a tuple, an `Indexed` class whose elements the loop reads through `element_at`, and a class walked through its iterator. A method, an assignment or an `out` argument that writes the binding there writes a copy nobody reads, so it is refused, and so is the same write through a nested loop whose outer loop walks such a value. The write is refused even when the pass goes on to read the binding: the element it was meant to change never changes.

Bind the value to a `var` first and loop over that, so the loop's binding is an element of the `var`; for an `Indexed` class or an iterator, iterate by index and write each element back through the collection's own setter.

## Messages

- `` '{call}' writes the loop binding '{binding}', but '{iterable}' is no place a write can reach, so the write would be lost when the pass ends ``
- `` '{call}' writes the loop binding '{binding}', but the loop reads each element of '{iterable}' through 'element_at', so the write would be lost when the pass ends ``
- `` '{call}' writes the loop binding '{binding}', but the loop takes each element of '{iterable}' from its iterator, so the write would be lost when the pass ends ``
- `` '{call}' writes the loop binding '{binding}' through its 'out' parameter, but '{iterable}' is no place a write can reach, so the write would be lost when the pass ends ``
- `` '{call}' writes the loop binding '{binding}' through its 'out' parameter, but the loop reads each element of '{iterable}' through 'element_at', so the write would be lost when the pass ends ``
- `` '{call}' writes the loop binding '{binding}' through its 'out' parameter, but the loop takes each element of '{iterable}' from its iterator, so the write would be lost when the pass ends ``

## Help

- `` bind it to a 'var' first: 'var items = {iterable}', then 'for {bindings} in items' ``
- `` iterate by index and write through the collection's own setter ``

## Before

```miri
use system.collections.list

fn make() [[int]]
    return List([List([3, 1]), List([2, 0])])

fn main()
    for row in make()
        row.sort()
```

## After

```miri
use system.collections.list

fn make() [[int]]
    return List([List([3, 1]), List([2, 0])])

fn main()
    var items = make()
    for row in items
        row.sort()
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
