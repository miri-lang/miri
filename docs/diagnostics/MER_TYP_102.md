## Rule

A class names a trait once in its whole lineage. A trait a class implements, by naming it in its `implements` clause or by naming a trait that extends it, is implemented by every class that extends it, directly or through other classes: the trait's methods already answer through that ancestor. A subclass that names the trait again is refused, at the trait in its `implements` clause, and so is a subclass that names it at other type arguments, which would ask one class to implement one trait twice.

A subclass may name any trait no ancestor implements. A class may list a trait beside one that extends it in its own clause.

To change how a subclass answers a trait its ancestor implements, override the trait's method in the subclass.

## Messages

- `'{type}' names '{trait}', which '{ancestor}' already implements`
- `'{type}' names '{trait}', which '{ancestor}' already implements through '{implemented}'`
- `'{type}' names '{trait}', but '{ancestor}' already implements '{implemented}'`

## Help

- `remove '{trait}' from the implements clause of '{type}'; '{type}' implements it through '{ancestor}'`
- `a class implements a trait once, at the type arguments its ancestor chose; remove '{trait}' from the implements clause of '{type}'`

## Before

```miri
use system.io

trait Shape
    fn area() int

class Square implements Shape
    var side int
    fn init(side int)
        self.side = side
    public fn area() int
        return self.side * self.side

class Tile extends Square implements Shape
    fn init(side int)
        super.init(side)

fn main()
    println(f"{Tile(3).area()}")
```

## After

```miri
use system.io

trait Shape
    fn area() int

class Square implements Shape
    var side int
    fn init(side int)
        self.side = side
    public fn area() int
        return self.side * self.side

class Tile extends Square
    fn init(side int)
        super.init(side)

fn main()
    println(f"{Tile(3).area()}")
```

## Reference

[Type Checker](../reference/types.md)
