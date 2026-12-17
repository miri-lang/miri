## Rule

A class or a struct has one field of each name. An instance holds one value under a name, whichever class declares it, so a second declaration adds nothing: at another type it would read the first one's value as something it is not, and at the same type its starting value would never be used. A class declares each field once, and never a field a class it extends declares, even a private one. A struct extends nothing, and declares each field once too.

A subclass that wants an inherited `var` field to start at another value assigns it in `init`; a `let` field is set by the class declaring it alone. A field meant to be separate takes another name.

## Messages

- `` '{class}' already has the field '{field}', inherited from '{parent}' ``
- `` '{type}' declares the field '{field}' twice ``

## Help

- `` remove this declaration, and write `self.{field} = ...` in 'init' to start the inherited field at another value; or give the field another name ``
- `` remove this declaration to use the inherited field, which only '{parent}' sets since it is a `let`; or give the field another name ``
- `` give the field another name: the one '{parent}' declares is private to it, and every '{class}' holds that one too ``
- `` a {kind} declares each field once: remove this declaration, or give the field another name ``

## Before

```miri
use system.io

class Shape
    var name = "shape"

class Circle extends Shape
    var name = "circle"

fn main()
    let circle = Circle()
    println(circle.name)
```

## After

```miri
use system.io

class Shape
    var name = "shape"

class Circle extends Shape
    fn init()
        self.name = "circle"

fn main()
    let circle = Circle()
    println(circle.name)
```

## Reference

[Type Checker](../reference/types.md)
