# Miri: GPU-first programming language

<p align="center">
  <img src="banner.png"/>
</p>

**Miri is a general-purpose compiled language with GPU programming built in.** Website and documentation: [miri-lang.org](https://miri-lang.org).

Miri is statically typed. CPU code and GPU code live in one source and are checked by one compiler. The compiler copies data between them where the source assigns it, refuses the mistakes it can prove, and reports every error in a form a coding agent can act on.

- **GPU programming, built in.** Mark data `gpu` and loop over it with `forall`. No shader files, no FFI, no vendor toolchain. [More below](#gpu-programming-built-in).
- **Mistakes refused before the program runs.** An unchecked optional, a `match` that misses a case, GPU threads writing the same element. [See them refused](#refused-at-compile-time).
- **Memory safe, with nothing to annotate.** No garbage collector and no lifetime annotations; the only ownership word you write is `out`. [More below](#memory-without-ceremony).
- **Built for coding agents to write.** `miri check --format json` reports, `miri fix --apply --yes` repairs, `miri skill install` teaches the language. [More below](#the-compiler-talks-to-agents).

CPU code and GPU code in one file. The CPU part compiles to a native executable:

```miri
fn grade(points int) String
    "pass" if points >= 50 else "fail"

gpu let exam = [40, 35, 20, 10]
gpu let homework = [30, 10, 25, 45]
gpu var total = [0, 0, 0, 0]

forall i in 0..4                  // one GPU thread per student
    total[i] = exam[i] + homework[i]

let result = total                // copied back to the CPU
for points in result
    println(f"{points} {grade(points)}")   // 70 pass, 45 fail, 45 fail, 55 pass
```

## Refused at compile time

Three small programs and what `miri check` prints for each. None of them builds, so none of them runs.

A value that may be absent, used unchecked:

```miri
use system.collections.list

let scores = List([90, 75])
let best = scores.first()
println(f"{best + 10}")
```

```text
error[MER_TYP_002]: Type Mismatch
--> optional.mi:5:12
   |
 5 | println(f"{best + 10}")
   |            ^^^^^^^^^ Invalid types for arithmetic operation: int? and int
   |
  = help: An optional value must be unwrapped before arithmetic: supply a default with '??' (e.g. `v ?? 0`) or match on it first.
```

GPU threads writing the same element:

```miri
gpu let src = [1, 2, 3, 4]
gpu var total = [0, 0, 0, 0]

forall i in 0..4
    total[0] = src[i]
```

```text
error[MER_TAR_005]: Invalid GPU Parallel Construct
--> race.mi:5:5
   |
 5 |     total[0] = src[i]
   |     ^^^^^^^^ concurrent write to gpu buffer 'total': the index of 'total[0]' is not provably unique per thread: threads (i = 1) and (i = 0) both write element 0
   |
  = help: index by every thread coordinate, each scaled past the ones below it ('y * W + x' with 'x' in '0..W'); to combine values from many threads into one element, use an atomic element ('Array<Atomic<T>, N>') or '.reduce'
```

A value the GPU cannot store:

```miri
gpu let names = ["ada", "linus"]
```

```text
error[MER_TAR_007]: Type Not Accelerable
--> store.mi:1:5
   |
 1 | gpu let names = ["ada", "linus"]
   |     ^^^ 'Array(String, 2)' does not implement 'Accelerable' and cannot be gpu-resident.
```

What the compiler cannot prove, it checks while the program runs: an index out of range stops the program with the code `MER_RT_011`, on the CPU and on the GPU.

Every design decision is judged against three promises:

1. **If it compiles, it is as correct as the compiler can make it.** A mistake the compiler can see is never left for run time.
2. **No memory surprises.** No use after free, no double free, no leak, on any target, and no lifetime annotations either.
3. **The standard library never crashes.** An operation that can fail says so in its type (`T?`, `Result<T, E>`).

## GPU programming, built in

Every animation below is a plain Miri program: `forall` loops over `gpu` buffers, compiled to WGSL and run on the GPU.

<p align="center">
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/blackhole.gif" width="49%" alt="Black hole: photon geodesics and gravitational lensing"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/mandelbrot.gif" width="49%" alt="Mandelbrot set"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/raymarch.gif" width="49%" alt="Ray-marched signed-distance scene"/></a>
  <a href="https://miri-lang.org/gpu-demos/"><img src="media/demos/life.gif" width="49%" alt="Conway's Game of Life"/></a>
</p>

<p align="center"><b><a href="https://miri-lang.org/gpu-demos/">▶ Run all eight demos live in your browser →</a></b></p>

A kernel is a function that runs on the GPU, and in Miri the body of a `forall` loop is one. A CPU value it reads, such as `a`, is passed in; an array reaches the GPU only through a `gpu` binding and comes back only by assignment:

```miri
gpu let x = [1.0, 2.0, 3.0, 4.0]
gpu let y = [5.0, 6.0, 7.0, 8.0]
gpu var dst = [0.0, 0.0, 0.0, 0.0]

let a = 2.0
forall i in 0..x.length()
    dst[i] = a * x[i] + y[i]

let result = dst              // copied back to the CPU
println(f"{result[0]} {result[1]} {result[2]} {result[3]}")   // 7.0 10.0 13.0 16.0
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

GPU code runs through WebGPU, with no vendor SDK involved. CI runs the GPU tests on Apple GPUs through Metal and checks every demo against a browser's WebGPU shader compiler. The runtime also selects Vulkan and DirectX 12 adapters; no CI job tests them yet.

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
--> move.mi:18:16
    |
 18 |     println(f"{c.id}")
    |                ^ 'c' was consumed by 'archive' and cannot be used again
  fix: use 'c' before the call that keeps it, or pass it to a function that only reads it
    |
  = note: consumed because archive → returns its argument (escape sink)
      --> move.mi:13:5
```

The compiler counts references and deletes the count updates it can prove unneeded. There is no garbage collector.

→ [Memory model](https://miri-lang.org/docs/getting-started/memory-model/)

## The compiler talks to agents

Every diagnostic has a stable code, an exact place and an explanation page. Every command answers in JSON, and a diagnostic that knows its fix carries it as an edit. On [`examples/agents/tally.mi`](examples/agents/tally.mi):

```console
$ miri check tally.mi --format json      # trimmed
{ "code": "MER_PAR_020", "message": "'&&' is not a valid operator in Miri", "line": 9, "column": 18,
  "help": "Miri spells logical and as the word `and`: `if a and b`.",
  "repair": { "id": "word-operator", "edits": [{ "start": 219, "end": 221, "replacement": "and" }] } }

$ miri fix tally.mi --apply --yes      # the compiler applies its own repair
```

- `miri explain MER_PAR_020` prints what a code means and how to fix it.
- `miri view` and `miri patch` read and edit one function at a time, re-checking the file in the same step.
- `miri agent` serves the same surface over JSON-RPC.
- Skill packs ship inside the compiler: `miri skill install --agent claude`. Every code block in them is compiled in CI.

→ [Miri for agents](https://miri-lang.org/docs/agents/overview/)

## And the rest of a modern language

Classes with inheritance, traits with default methods, generics, closures, enums with data, pattern matching, tuples, modules, a test runner, and a standard library for files, JSON, regex, time and math. Integer overflow stops the program rather than wrapping, on the CPU and inside kernels. Builds are byte-for-byte reproducible.

**→ Language tour, GPU guide and API docs at [miri-lang.org](https://miri-lang.org).**

## Status

Miri is pre-1.0 and in beta (**v0.7.0-beta.5**). There are no prebuilt binaries; you build the compiler from source.

- **Works today:** the CPU language and its standard library, the test runner, and GPU programming with `gpu` bindings, `forall`, `gpu fn`, shared memory and atomics. CPU code compiles to native code through Cranelift; GPU code compiles to WGSL and runs through WebGPU, natively and in the browser (`miri build --target web-gpu`).
- **Tested GPU platforms:** Metal on Apple GPUs, and browser WebGPU (every demo kernel is checked with a browser's shader compiler). Vulkan and DirectX 12 adapters are untested.
- **Not supported:** async and parallel tasks, reading standard input, and GPU backends other than WebGPU.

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
