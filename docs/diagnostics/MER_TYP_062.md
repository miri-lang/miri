## Rule

A pattern in a match expression is invalid or malformed. This code covers multiple family members: unreachable patterns, missing required patterns in a guard, type mismatches in pattern bindings, or structural incompatibilities between the matched value and the pattern. A destructuring binding, `let (a, b) = pair` or `for (a, b), i in pairs`, is refused under this code too when its value is not a tuple with one element per name it lists.

A name written `var` in a pattern names a slot of the matched value rather than a copy: the payload of `Some` (`Some(var cur)`) or an element of a tuple that payload holds (`Some((var a, b))`). In the payload of any other variant (`Shape.Circle(var r)`, `Some(Shape.Circle(var r))`) it is not supported yet and is refused; bind a copy (`Shape.Circle(r)`) and write the whole value back. `var` outside every payload, on its own (`var whole`) or as an element of a matched tuple, names no slot and is refused; write the name without `var` to bind a copy. So is `var` in an arm of several patterns, where each pattern would name a slot of its own: give the pattern an arm of its own. The slots are places only when the matched value is one a write can land in: a binding, a field or an element. The value of a call or any other expression is held by no binding, so a write through the payload would be lost; bind it to a `var` first and match that. A payload inside a map entry, a tuple slot or a gpu-resident binding is refused too, as is, for now, the payload of an optional reached from `self` or from a loop binding: match it in a function that takes the optional `out`.

## Messages

- `Pattern type mismatch: expected {expected}, got {got}`
- `Tuple pattern length mismatch: expected {expected}, got {got}`
- `Expected tuple type for tuple pattern, got {type}`
- `Regex pattern requires string subject, got {type}`
- `` `{target}` destructures a tuple, but the value it binds is {type} ``
- `` `{target}` destructures a tuple of {count} values, but the value it binds is a tuple of {count}: {type} ``
- `'var {name}' names a place only inside the payload of 'Some', as in 'Some(var {name})'`
- `'{pattern}' names a payload slot of a variant of '{enum}' with 'var {name}', which is not yet supported: 'var' names a slot only in the payload of 'Some' and in the elements of a tuple that payload holds`
- `'{pattern}' names a payload slot with 'var {name}' in an arm of several patterns, where each pattern would name a slot of its own`
- `'{pattern}' names the payload of the value '{matched}' as a place, but no binding holds that value, so a write through '{name}' would be lost`
- `'{pattern}' names the payload of '{matched}' as a place, but it lies in an entry of a map, which a map reaches only through its key, so no write lands in it in place`
- `'{pattern}' names the payload of '{matched}' as a place, but it lies in a slot of a tuple, whose elements are fixed when it is built`
- `'{pattern}' names the payload of '{matched}' as a place, but it lies in the gpu-resident '{root}', which the host writes only whole`
- `'{pattern}' names the payload of '{matched}' as a place, but a payload binding writes only through a place rooted at a 'var' or an 'out' parameter, and '{matched}' is reached from '{root}'`

## Before

```miri
fn main()
    let code = 5
    match code
        "five": println("five")
        _: println("other")
```

## After

```miri
fn main()
    let code = 5
    match code
        5: println("five")
        _: println("other")
```

## Reference

[Type Checker](../reference/types.md)
