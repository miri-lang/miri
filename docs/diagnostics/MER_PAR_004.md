## Rule

The left-hand side of an assignment is not a valid lvalue. An assignment target must be an identifier, object member, or collection subscript that can receive a new value. Literals, function calls, or other expressions that do not refer to a storage location cannot be assigned to.

## Messages

- `Invalid Left-Hand Side Expression`

## Help

- `The expression on the left side of the assignment is not valid.`

## Before

```miri
fn main()
    5 = 10
    (x + y) = 20
    get_value() = 30
```

## After

```miri
fn get_value() int
    return 20

fn main()
    let x = 5
    let y = 10
    var z = get_value()
    z = x + y + z
    println(f"{z}")
```

## Reference

[Parser](../reference/parser.md)
