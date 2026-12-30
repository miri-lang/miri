## Rule

A type cannot be GPU-resident. Only device-storable numbers, vectors, structs whose every field is accelerable, and classes marked `Accelerable` may be stored in `gpu let` buffers. A struct needs no marker: it is data, so whether it can live on the GPU is decided by its fields. A type that contains a non-accelerable field is not allowed on the GPU.

Passing this check only makes the binding gpu-resident. What a kernel does with the value is a separate rule: a kernel and every function it calls hold a struct by value, as a local, a parameter or a result, when every field is a number held in a 32-bit lane, a boolean, a vector of `f32`, `i32`, `u32`, `int` or `float`, a fixed-size array of those, or another such struct, tuple or payload-free enum (see `MER_TAR_008`). A buffer of structs (`gpu var bolts = Array<Bolt, 1024>()`, or a list literal of them) is held as the host lays the struct out, the storage-buffer layout, and copied to and from the device as its bytes, so a kernel reads and writes `bolts[i].x` in place. That needs every field to be an `i32`, `u32` or `f32`, a vector of one, a `bool`, an enum without payloads, or a struct of those: a field of any other type (an `int` or a `float` the host keeps in 64 bits, an `f64`, a string, a class instance) is refused where the buffer is declared, naming the field and the type to declare it at (`count i32`). An enum with a `drop` hook or an equality of its own is held by reference on the host, so a struct holding one is refused there as well. A struct larger than the host holds inline (128 bytes) is refused there too.

## Messages

- `'{type}' does not implement 'Accelerable' and cannot be gpu-resident.`
- `'{type}' implements 'Accelerable' but field '{field}' has type '{fieldType}', which is not accelerable; every field of an 'Accelerable' type must itself be accelerable.`
- `'{type}' is a struct whose field '{field}' has type '{fieldType}', which is not accelerable; a struct is gpu-resident when every field is accelerable.`
- `'{type}' is a struct whose field '{field}' has type '{fieldType}', which a gpu buffer cannot hold: a buffer holds a struct as its bytes, so every field must be an i32, u32 or f32, a vector of one, a bool, an enum without payloads, or a struct of those.`
- `'{type}' is a struct whose field '{field}' has type '{fieldType}', which a gpu buffer cannot hold: the enum has a drop hook or an equality of its own, so the host holds it by reference, and a buffer holds a struct as its bytes.`
- `'{type}' spans more than {size} bytes, so the host holds it behind a reference and a gpu buffer cannot hold it as its bytes.`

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
