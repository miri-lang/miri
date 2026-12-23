# Miri: GPU-first programming language

<p align="center">
  <img src="banner.png"/>
</p>

**Miri is a statically typed, natively compiled language with first-class GPU programming: mark data `gpu`, launch with `forall`, no CUDA toolchain.**

It is built for a world where most code is written, repaired and shipped by agents. The compiler refuses the mistakes agents make most, explains each refusal, and hands back the repair as data. Every design decision is judged against three promises:

1. **If it compiles, it is as correct as the compiler can make it.** A mistake the compiler can see is never left for run time.
2. **No memory surprises.** No use after free, no double free, no leak, on any target, and no lifetime annotations either.
3. **The standard library never crashes.** An operation that can fail says so in its type (`T?`, `Result<T, E>`).

## GPU, from the language up

Every animation below is a plain Miri program: `forall` loops over `gpu` buffers, compiled to WGSL and run on the GPU.

<p align="center">
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/blackhole.gif" width="49%" alt="Black hole: photon geodesics and gravitational lensing"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/mandelbrot.gif" width="49%" alt="Mandelbrot set"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/raymarch.gif" width="49%" alt="Ray-marched signed-distance scene"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/life.gif" width="49%" alt="Conway's Game of Life"/></a>
</p>

<p align="center"><b><a href="https://miri-lang.org/gpu-demos/">▶ Run all eight demos live in your browser →</a></b></p>

A kernel is a loop. Host values are captured, and the only boundary crossing is an assignment:

```miri
gpu let x = [1.0, 2.0, 3.0, 4.0]
gpu let y = [5.0, 6.0, 7.0, 8.0]
gpu var dst = [0.0, 0.0, 0.0, 0.0]

let a = 2.0
forall i in 0..x.length()
    dst[i] = a * x[i] + y[i]

let host = dst                // readback
println(f"{host[0]} {host[1]} {host[2]} {host[3]}")   // 7.0 10.0 13.0 16.0
```

One function serves both sides. Where the data lives decides where it runs:

```miri
fn scale(a out Array<int, 4>)
    forall i in 0..a.length()
        a[i] = a[i] * 2

fn main()
    var cpu = [1, 2, 3, 4]
    gpu var dev = [1, 2, 3, 4]
    scale(cpu)                // runs on the CPU
    scale(dev)                // runs on the GPU
```

A data race is a compile error, not a corrupted frame:

```miri
forall i in 0..4
    dst[0] = a[i]
```

```text
error[MER_TAR_005]: Invalid GPU Parallel Construct
 5 |     dst[0] = a[i]
   |     ^^^^^^ concurrent write to gpu buffer 'dst': the index of 'dst[0]' is not provably
   |            unique per thread: threads (i = 1) and (i = 0) both write element 0
   = help: index by every thread coordinate, each scaled past the ones below it ('y * W + x'
           with 'x' in '0..W'); to combine values from many threads into one element, use an
           atomic element ('Array<Atomic<T>, N>') or '.reduce'
```

→ [GPU guide](https://miri-lang.org/docs/gpu/gpu-intro/)

## Memory without ceremony

Values behave like values. Assignment is a logical copy, sharing is copy-on-write, and the only memory keyword is `out`:

```miri
use system.collections.list

let a = List([1, 2, 3])
var b = a                     // shared, no copy yet
b.push(4)                     // b gets its own buffer; a is untouched
println(f"{a.length()} {b.length()}")   // 3 4
```

A type that owns a resource (it defines `fn drop(self)`) has one owner, and the compiler tells you where it went:

```text
error[MER_OWN_003]: Use of Moved Value
 18 |     println(f"{c.id}")
    |                ^ 'c' was consumed by 'archive' and cannot be used again
  fix: use 'c' before the call that keeps it, or pass it to a function that only reads it
  = note: consumed because archive → returns its argument
      --> move.mi:13:5
```

→ [Memory model](https://miri-lang.org/docs/getting-started/memory-model/)

## The compiler talks to agents

Every diagnostic has a stable code and an explanation page. Every command answers in JSON, and a diagnostic that knows its fix carries it as an edit:

```console
$ miri check app.mi --format json      # trimmed
{ "code": "MER_TYP_042", "message": "Cannot assign to immutable variable 'total'",
  "repair": { "id": "let-to-var", "edits": [{ "start": 29, "end": 32, "replacement": "var" }] } }

$ miri fix app.mi --apply --yes      # the compiler applies its own repair
```

- `miri explain MER_TYP_042` prints what a code means and how to fix it.
- `miri view` and `miri patch` read and edit one function at a time, re-checking the file in the same step.
- `miri agent` serves the same surface over JSON-RPC.
- Skill packs ship inside the compiler: `miri skill install --agent claude`. Every code block in them is compiled in CI.

→ [Miri for agents](https://miri-lang.org/docs/agents/overview/)

## And the rest of a modern language

Classes with inheritance, traits with default methods, generics, closures, enums with data, pattern matching, tuples, modules, a test runner, and a standard library for files, JSON, regex, time and math. Integer overflow stops the program rather than wrapping, on the CPU and inside kernels. Builds are byte-for-byte reproducible.

**→ Language tour, GPU guide and API docs at [miri-lang.org](https://miri-lang.org).**

## Status

Miri is in beta (**v0.7.0-beta.5**). The CPU backend is Cranelift, and WGSL/WebGPU is the first GPU backend, chosen because it runs everywhere, the browser included. The compiler's GPU layer is being made backend-neutral, so native backends can plug in behind the same `forall` and `gpu fn` surface without changes to your source.

## Getting started

Miri builds from source with a stable Rust toolchain ([installation guide](https://miri-lang.org/docs/getting-started/installation/)):

```bash
make release      # → target/release/miri
target/release/miri run examples/hello.mi
```

The language is defined in [SPEC.md](SPEC.md); the compiler internals are documented under [docs/reference/](docs/reference/).

## Contributing

Contributions are welcome. Start with the [Contributing Guide](CONTRIBUTING.md) and [PRINCIPLES.md](PRINCIPLES.md).

Maintainer: Viacheslav Shynkarenko aka Slavik Shynkarenko.

## License

[Apache-2.0](LICENSE)
