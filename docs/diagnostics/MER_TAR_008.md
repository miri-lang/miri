## Rule

A GPU function (`gpu fn`) has a signature that is not compatible with GPU execution. GPU functions must not have explicit return types (they implicitly return `void`), and all parameters must be GPU-compatible types (numeric primitives, booleans, vectors and buffers). Functions with incompatible names or signatures cannot be lowered to valid GPU shaders. A `gpu forall` body holds values by the same rule as a `gpu fn` body, and the message names which of the two the value is in.

A plain `fn` called from device code runs on the GPU too, so its signature is held to the same rule: every parameter, an `out` parameter included, takes a numeric primitive, a boolean, a vector of `f32`, `i32`, `u32`, `int` or `float`, or a struct, tuple or enum device code holds (below), and the function returns one or returns nothing. The same `fn bump(x out int)` runs on the host and on the device; on the device its argument is copied in and stored back at the call. A function that takes or returns an array, a list, a string or any other value device code cannot hold is refused at the call that pulls it onto the device, with one exception: a buffer the kernel binds may be passed to a parameter of its type, and the function is compiled once for each buffer it is passed, reading that buffer in place. The function only reads it: an `out` buffer parameter is refused, and the repair returns the value and writes the element where the kernel holds the buffer, `seen[i] = next(seen, i)`, which compiles when `next` reads only the element at the index it is handed, since the race check reads the function's reads of the buffer at the indexes the call passes. An array the kernel holds itself is no buffer and is refused as before.

The body of such a function is held to what device code holds: numbers, booleans, vectors of `f32`, `i32`, `u32`, `int` or `float`, fixed-size arrays of those, a `const` array included, and a program's own values made of them. A struct is a device value when every field is a number held in a 32-bit lane (every integer width but the 128-bit ones, `float` and `f32`), a boolean, such a vector, a fixed-size array of those, or another struct, tuple or enum of this kind; a tuple is one under the same rule for its elements; and an enum is one when no variant carries a payload, and device code holds it as its discriminant. A string, a struct or tuple holding a field none of these is (an `f64`, an `f16`, a string, a class instance), a class instance, an enum whose variant carries a payload, an optional, a 128-bit integer, a vector of `f64`, `i64` or `u64`, or an array of arrays is refused where the body writes or reads it, and a note names the calls leading to it from the kernel. Called only by the host, the same function keeps it.

## Messages

- `GPU functions must not have an explicit return type`
- `Variable '{var}' has type '{type}' which is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may be used inside {construct}`
- `Discarded value of type '{type}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may be produced inside {construct}`
- `GPU function name '{name}' {msg}, so it cannot be lowered to a valid GPU shader`
- `Parameter '{param}' has type '{type}' which is not GPU-compatible: only numeric primitives, booleans, and GPU types may appear in a 'gpu fn' signature`
- `Receiver of type '{type}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may appear as a member-access receiver inside {construct}`
- `Type '{type}' is not GPU-compatible: only numbers, booleans, vectors, GPU types and the structs, tuples and payload-free enums made of them may cross a call boundary inside {construct}`
- `Function '{func}' returns '{type}' which is not GPU-compatible`
- `Function '{func}' parameter '{param}' has type '{type}' which is not GPU-compatible`
- `'{func}' runs on the device and writes the buffer passed as its 'out' parameter '{param}': a function a kernel calls reads a buffer, and only the kernel holding the buffer writes its elements`
- `{function} runs on the device, which cannot hold this value of type '{type}'`
- `{function} runs on the device, where a function takes and returns numbers, bools, vectors and the structs, tuples and enums made of them, not a value of type '{type}'`
- `Function calls host-only intrinsic which is not GPU-compatible`
- `` a kernel cannot test membership in a `{range}`: its bounds are not values a kernel holds ``

## Before

```miri
use system.gpu

gpu fn my_kernel() i32
    return 42

gpu fn another(s String)
    let x = s
```

## After

```miri
use system.gpu

gpu fn my_kernel()
    let x = 42

gpu fn another(count i32)
    let x = count
```

## Reference

[Target-Specific Capabilities and Restrictions](../reference/targets.md)
