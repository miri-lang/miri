## Rule

`==` and `!=` on a class run its `equals`. A class instance is a value, so there is no identity to compare it by instead: a class with no `equals`, written or inherited, is refused wherever equality is used. Only an `equals` taking one value of the class itself, or of a class it extends, not `out`, with no type parameters of its own, and answering `bool` is the class's equality; a method named `equals` with any other signature is an ordinary method, and a class whose only `equals` is one has no equality. That is `==`, `!=`, `assert_eq`, `assert_ne`, `x in` a list, array, set or map, `contains`, a set element or a map key, a list, array, tuple, optional, struct or enum holding such a class, and a generic body comparing values of a type parameter, refused at the call that binds the parameter to the class. A value of a trait type is refused the same way unless the trait, or one it extends, declares `equals`.

The repair is `implements Equatable`. A class that implements it and writes no `equals` gets one that compares every field, its inherited fields included, each with `==`. A field `==` cannot compare, such as a function, refuses that generated `equals`, naming the field: the class writes its own `equals`, comparing the fields that make two of its values equal. A class may extend one whose `equals` is generated: it gets a generated `equals` of its own over every field, inherited ones included, and `==` on a value held at the base first compares the two runtime classes, so a subclass value is never equal to a base value.

`implements Hashable` beside a generated `equals` gives a generated `hash` over the same fields; a class with no `equals` at all has nothing for a hash to agree with, and is refused here when it implements `Hashable`.

## Messages

- `` '{type}' has no equality: `==` on it runs an `equals`, and '{type}' neither writes nor inherits one ``
- `` '{type}' implements Equatable with a generated `equals`, but its field '{field}' is a '{field_type}', which `==` cannot compare: {reason} ``
- `` '{type}' implements Hashable but has no `equals`: a hash places values `==` then matches ``

## Help

- `` add `implements Equatable` to '{type}', which gives it an `equals` comparing every field, or write `public fn equals(other Self) bool` on it ``
- `` write `public fn equals(other Self) bool` on '{type}', comparing the fields that make two of its values equal ``
- `` add Equatable to the traits '{type}' implements: its generated `equals` and `hash` compare and fold the same fields ``

## Before

```miri
use system.io

class Point
    var x int
    fn init(x int)
        self.x = x

fn main()
    println(f"{Point(1) == Point(1)}")
```

## After

```miri
use system.io

class Point implements Equatable
    var x int
    fn init(x int)
        self.x = x

fn main()
    println(f"{Point(1) == Point(1)}")
```

## Reference

[Type Checker](../reference/types.md)
