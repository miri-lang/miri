## Rule

A `for` loop whose body writes through its binding writes the elements of the collection it walks in place. While it does, the collection itself must stay as it is: a write that adds or removes an element, replaces the collection, hands it to an `out` parameter, or replaces or writes the value it is a field of would move the elements the loop is writing, so it is refused inside the loop's body.

A write is judged by the place it writes against the place the loop walks, step by step: two different fields are different places, and so are two different constant indexes (`grid[0]` and `grid[1]`), while any other two indexes may be equal. So while the loop walks `grid[k]`, `grid[j].push(x)` is refused, since `j` may be `k`, and so is `self.add()` while a method's loop walks `self.items`, since `add` writes `self`. A write to one element of the collection (`rows[j] = r`, `rows[j].sort()`) changes no other element and is accepted, and so is any write once the loop has ended. A body that only reads its binding may change the collection.

A method writes the value it is called on, so a method writing a value the walked collection lies in changes the collection: while a method's loop walks `self.a`, `self.note()` is refused when `note` writes `self`, reported as `Cannot change 'self' while the loop over 'self.a' writes its elements through 'x'`; call the method after the loop. Likewise a method writing the collection is a write to the collection, whichever element it reaches: `es.set(j, x)` is refused, while `es[j] = x`, a write to one element, is accepted.

Collect the changes in a list while the loop runs and apply them after it.

## Messages

- `` Cannot change '{place}' while the loop over '{iterated}' writes its elements through '{binding}' ``

## Help

- `` collect the changes in a list, then apply them after the loop ``

## Before

```miri
use system.collections.list

fn main()
    var rows = List([List([3, 1]), List([2, 0])])
    for row in rows
        row.sort()
        rows.push(List([0]))
```

## After

```miri
use system.collections.list

fn main()
    var rows = List([List([3, 1]), List([2, 0])])
    var added = List<[int]>()
    for row in rows
        row.sort()
        added.push(List([0]))
    for row in added
        rows.push(row)
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
