## Rule

A Set places its elements, and a Map its keys, by their hash, and then matches them with `==`. Two values `==` calls equal must therefore hash alike. A type whose equality is derived — a scalar, a string, an optional, a struct or enum compared part by part — derives its hash from the same parts. A class whose `equals` is the one `implements Equatable` generates gets a generated `hash` over the same fields by implementing `Hashable` too; until it does, it is refused as a Set element or Map key. A type that writes its own `equals` decides alone which of its values are equal, so it must write a `hash` consistent with it: implement `Hashable`, returning the same value for any two values `equals` calls equal. The generated `hash` folds every field, which a written `equals` may not compare, so such a class writes `hash` itself. Until it does, it is refused as a Set element or Map key, and wherever its `hash()` is called. `hash_combine` folds the hashes of the parts `equals` compares into one.

A derived hash walks the parts `==` compares, so a type that holds itself through those parts — an enum with a variant carrying the enum, directly or through another enum, struct, tuple or optional — has no end to walk, and its `hash()` is refused the same way: write a `hash` of its own that agrees with its `==`. A list, array or map of such a type is still built, passed and read like any other; only hashing it, which hashes each element, is refused.

## Messages

- `` '{type}' defines its own 'equals' but no 'hash' consistent with it ``
- `` Recursive type `{type}` cannot derive a hash; implement `hash` method instead ``
- `` '{type}' has a generated 'equals' but does not implement 'Hashable' ``
- `` '{type}' defines its own 'equals' but no 'hash' consistent with it: the generated 'hash' folds every field, which its 'equals' may not compare ``

## Help

- `` implement 'Hashable' on '{type}' with a 'hash()' that returns the same value for any two values its 'equals' calls equal ``
- `` a type that holds itself has no end to hash member by member: define `fn hash() int` on '{type}', and `hash()` calls it; it must return the same value for any two values `==` calls equal ``
- `` add 'Hashable' to the traits '{type}' implements, which gives it a 'hash' over the fields its 'equals' compares ``
- `` write 'public fn hash() int' on '{type}', returning the same value for any two values its 'equals' calls equal ``

## Before

```miri
use system.io
use system.collections.set

class Point implements Equatable
    x int
    y int
    fn equals(other Point) bool
        return self.x == other.x and self.y == other.y

fn main()
    let points = Set<Point>()
    points.add(Point(x: 1, y: 2))
    println(f"{points.length()}")
```

## After

```miri
use system.io
use system.collections.set

class Point implements Equatable, Hashable
    x int
    y int
    fn equals(other Point) bool
        return self.x == other.x and self.y == other.y
    fn hash() int
        return hash_combine(self.x.hash(), self.y.hash())

fn main()
    let points = Set<Point>()
    points.add(Point(x: 1, y: 2))
    println(f"{points.length()}")
```

## Reference

[Type Checker](../reference/types.md)
