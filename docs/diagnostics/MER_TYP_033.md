## Rule

This code covers a family of member-access failures. When a field or method name does not exist on a type, this error is raised.

Where the compiler can name a likely intent it does so in the help line. A member name borrowed from another language is matched against the names the receiver actually declares (`len` against `length`, `append` against `push`, `upper` against `to_upper`), and the argument count at the call site breaks ties between members that are otherwise equally close. When the receiver is iterable and the missing member is an accessor such as `keys`, the help points at a `for` loop instead of a member.

A vector's members are its components (`x`, `y`, `z`, `w`) and its leading reads (`xy`, `xyz`), so any other swizzle (`v.zyx`, `v.yz`, `v.rgb`) is refused here; the help names what the vector reads and builds the selection with a constructor instead (`Vec3(v.z, v.y, v.x)`), and no rename into a single component is offered.

## Messages

- `Type '{name}' has no field or method '{member}'`
- `Type '{name}' has no field '{member}'`
- `Type '{name}' does not have members`
- `` no bound of `{parameter}` declares `{member}`: `{parameter} {bounds}` ``

## Help

- `Did you mean '{suggestion}'?`
- `a {vector} reads its components {components}, and its leading components as one shorter vector, {reads}; any other selection is built with a constructor, such as '{example}'`

## Before

```miri
use system.collections.list

var l = List<int>()
l.push(1)
let n = l.len()
```

## After

```miri
use system.collections.list

var l = List<int>()
l.push(1)
let n = l.length()
```

## Reference

[Type Checker](../reference/types.md)
