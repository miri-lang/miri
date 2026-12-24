## Rule

No check emits this code. It was assigned when reading the value of an assignment was refused only where the assignment stored a resource, since the value would have been a second holder of it. Reading the value of any assignment is now refused, whatever it stores, and reported as `MER_TYP_103` (Value of an Assignment Read).

Nothing in the compiler constructs this diagnosis any more. The number stays reserved so it is never handed to a different check: a tool that recorded it against an older compiler can still resolve what it once meant, and will not be misled by seeing it reused for something unrelated.

## Reference

[Ownership and Resource Management](../reference/ownership.md)
