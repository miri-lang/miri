## Rule

A class hierarchy has one order. The class that implements `Comparable`, by naming it or a trait that extends it, such as `Steppable`, writes the `compare` that every class below it orders through. A class below it that declares its own `compare` is refused, at that declaration, whether it replaces the base's body or fills in one an abstract base leaves open.

With two `compare` bodies in one hierarchy, which one runs would depend on which value is on the left: `x < y` could hold together with `y < x`, and a sort, `min`, `max` or a search would see both. With one, `x < y`, `x.compare(y)` and every container's element order agree, and the order is symmetric by construction.

To order a subclass's values differently, write the order once in the base over a method the subclasses override, called on both values: `return self.key() - other.key()`, with `key()` overridden below.

## Messages

- `'{type}' declares its own 'compare', but '{ancestor}' implements Comparable: a class hierarchy has one order, written once in '{ancestor}'`

## Help

- `` remove 'compare' from '{type}' and write the order once in '{ancestor}': to order values of '{type}' differently, have the 'compare' of '{ancestor}' call a method '{type}' overrides on both values, as in `return self.key() - other.key()` ``

## Before

```miri
use system.io

class Score implements Comparable
    var points int
    fn init(points int)
        self.points = points
    public fn compare(other Score) int
        return self.points - other.points

class Penalty extends Score
    fn init(points int)
        super.init(points)
    public fn compare(other Score) int
        return other.points - self.points

fn main()
    let a Score = Penalty(1)
    let b Score = Score(2)
    println(f"{a < b} {b < a}")
```

## After

```miri
use system.io

class Score implements Comparable
    var points int
    fn init(points int)
        self.points = points
    public fn key() int
        return self.points
    public fn compare(other Score) int
        return self.key() - other.key()

class Penalty extends Score
    fn init(points int)
        super.init(points)
    public fn key() int
        return 0 - self.points

fn main()
    let a Score = Penalty(1)
    let b Score = Score(2)
    println(f"{a < b} {b < a}")
```

## Reference

[Type Checker](../reference/types.md)
