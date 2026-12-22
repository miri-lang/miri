## Rule

A class attempts to inherit from a type that is not a valid parent class, or violates inheritance rules such as inheriting from multiple classes or from a final type. This code covers a family of inheritance constraint violations detected during class definition.

A method a class overrides takes the parameters its parent's takes, each of the same type: a call made through the parent's type may hand the override anything the parent accepts. A return may narrow to a class the parent's return class is extended by. The one parameter that may narrow is the parameter of the equality `equals`: where the parent's `equals` takes the parent or a class it extends and answers `bool`, a subclass may write `equals(other Self)`, or name its own class (and no other), because `==`, `x.equals(y)` and a set or map comparing two values first check that both are instances of one class, and only then run that class's `equals`. Every other method, `compare` and a method named `equals` with any other signature included, keeps its parent's parameter types. An override is checked against the nearest class above it that declares the method, so a class below one that narrowed `equals` to itself keeps that narrowed parameter, or narrows it again to its own class.

## Messages

- `Method '{method}' has incompatible return type: expected {expected}, got {got}`
- `Method '{method}' has incompatible parameter count: parent has {parent} parameters, child has {child}`
- `Method '{method}' has incompatible parameter type for '{param}' (position {position}): expected {expected}, got {got}`
- `Base class '{name}' is not defined`
- `Circular inheritance detected: class '{name}' eventually extends itself`

## Before

```miri
class Shape
    fn area() float
        return 0.0

class Square extends Shape
    var side float

    fn area() int
        return 1

fn main()
    let s = Square(side: 2.0)
    println(f"{s.area()}")
```

## After

```miri
class Shape
    fn area() float
        return 0.0

class Square extends Shape
    var side float

    fn area() float
        return self.side * self.side

fn main()
    let s = Square(side: 2.0)
    println(f"{s.area()}")
```

## Reference

[Type Checker](../reference/types.md)
