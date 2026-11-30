## Rule

A resource (a class or enum with a `fn drop(self)` method, or a value holding one: an optional, a tuple, an array, a list, a set or a map of a resource) was declared in a scope but was never consumed before the scope exited. The drop method will still execute via reference counting, but the code pattern suggests the resource may have been forgotten. Explicitly consume the resource to silence the warning.

## Messages

- `resource '{var}' of type '{type}' was not consumed before scope exit`

## Help

- `pass the resource to a consuming function or call its drop method`
- `pass the resource to a consuming function`

## Before

```miri
class File
    fn drop(self)
        println("Closing file")

let f = File()
```

## After

```miri
class File
    fn drop(self)
        println("Closing file")

let f = File()
f.drop()
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
