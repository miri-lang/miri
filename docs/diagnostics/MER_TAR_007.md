## Rule

A type cannot be GPU-resident. Only device-storable numbers, vectors, structs whose every field is accelerable, and classes marked `Accelerable` may be stored in `gpu let` buffers. A struct needs no marker: it is data, so whether it can live on the GPU is decided by its fields. A type that contains a non-accelerable field is not allowed on the GPU.

Passing this check only makes the binding gpu-resident. What a kernel does with the value is a separate rule: a kernel and every function it calls hold a struct by value, as a local, a parameter or a result, when every field is a number held in a 32-bit lane, a boolean, a vector of `f32`, `i32`, `u32`, `int` or `float`, a fixed-size array of those, or another such struct, tuple or payload-free enum (see `MER_TAR_008`). A kernel does not yet read a struct out of a buffer: a buffer a kernel reads holds numbers or vectors.

## Messages

- `'{type}' does not implement 'Accelerable' and cannot be gpu-resident.`
- `'{type}' implements 'Accelerable' but field '{field}' has type '{fieldType}', which is not accelerable; every field of an 'Accelerable' type must itself be accelerable.`
- `'{type}' is a struct whose field '{field}' has type '{fieldType}', which is not accelerable; a struct is gpu-resident when every field is accelerable.`

## Before

```miri
use system.gpu

class Point
    x f32
    name String

fn main()
    gpu let points = [Point(x: 1.0, name: "A")]
```

## After

```miri
use system.gpu

struct Point
    x f32
    y f32

fn main()
    gpu let points = [Point(x: 1.0, y: 2.0)]
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
