---
name: miri-gpu
description: GPU kernels, forall loops, gpu fn, residency, and gpu frame blocks
---

# GPU Programming in Miri

Miri compiles to GPU through the `forall` construct and `gpu` keyword. This skill teaches how to write GPU kernels, manage device memory, and interact with the GPU execution model.

## GPU Fundamentals

### Implicit Launch with `forall`

The simplest GPU pattern: declare a `gpu var` and iterate over it with `forall`:

```miri
use system.collections.array

const N = 1024

gpu var data = Array<f32, N>()

forall i in 0..N
    data[i] = 2.0
```

Miri infers the grid dimensions from the range and array size.

### Multi-Dimensional Launches

`forall` supports 2-D and 3-D iteration. Literal bounds fold into the launch grid; runtime bounds use uniforms:

**2-D and 3-D launches (top-level only):**

Multi-dimensional `forall` is only valid at the top level, not inside `gpu frame` blocks. Use them to initialize buffers or set up geometry:

```miri
use system.collections.array

const W = 16
const H = 16

gpu var canvas = Array<int, 256>()

forall x, y in 0..W, 0..H
    canvas[y * W + x] = x + y * 100
```

For 3-D:

```miri
use system.collections.array

const W = 8
const H = 8
const D = 4

gpu var volume = Array<f32, 256>()

forall x, y, z in 0..W, 0..H, 0..D
    volume[z * H * W + y * W + x] = (x as f32) + (y as f32) + (z as f32)
```

**Note:** Inside a `gpu frame` block, a `forall` pass iterates one, two or three ranges, as any `forall` does (e.g., `forall x, y in 0..W, 0..H`). A web bundle needs each range bounded by a literal or a `const`.

For a simple launch, initialize a buffer at the top level:

```miri
use system.gpu
use system.collections.array

const N = 256
gpu var data = Array<int, N>()

forall i in 0..N
    data[i] = i * 2
```

### Explicit Kernel Functions

For more control, write a `gpu fn` (kernel function):

```miri
use system.gpu
use system.collections.array

gpu fn fill(dst out Array<int, 4>)
    let i = kernel.global_idx.x
    dst[i] = i

fn main()
    gpu var values = Array<int, 4>()
    fill(out values).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
```

The `.launch()` method takes grid and block dimensions. The block size must be
written as literals in the `Dim3(...)` call; a named constant is refused at build
(MER_CG_008).

Atomic buffers are `Array<Atomic<i32>, N>` or `Array<Atomic<u32>, N>` from
`use system.gpu.atomic`, updated in a kernel with `atomic_add`, `atomic_sub`,
`atomic_max`, `atomic_min`, `atomic_and`, `atomic_or`, `atomic_xor`,
`atomic_exchange` and `atomic_compare_exchange`. Each takes the buffer, an index
and a value, and returns the element it found. There is no `atomic_load` or
`atomic_store`: `atomic_add(buf, i, 0 as i32)` reads atomically and
`atomic_exchange(buf, i, v)` writes. On the host, read the buffer back with
`let host = buf`, without a declared type; its elements read as the integers
they hold.

```miri
use system.gpu
use system.gpu.atomic
use system.collections.array

gpu var hist = Array<Atomic<i32>, 4>()
gpu forall i in 0..8
    atomic_add(hist, i % 4, 1 as i32)
let host = hist
println(f"{host[0]}")
```

### Kernel Context

Inside a `gpu fn`, access thread and grid information via the `kernel` object:

```miri
use system.gpu
use system.collections.array

gpu fn copy(src Array<f32, 16>, dst out Array<f32, 16>)
    let thread_idx = kernel.thread_idx.x
    let block_idx = kernel.block_idx.x
    let global_idx = kernel.global_idx.x
    let block_dim = kernel.block_dim.x
    let grid_dim = kernel.grid_dim.x
    let warp_size = kernel.warp.size
    let lane_id = kernel.warp.lane_id
    dst[global_idx] = src[global_idx]
```

Available fields: `thread_idx`, `block_idx`, `global_idx`, `block_dim`, `grid_dim`, and `warp.size` / `warp.lane_id`. Each position is a `Dim3` with `.x`, `.y`, `.z` components.

`kernel.warp.shuffle_down(v, n)` gives each lane the value of the lane `n` places further down its subgroup, or the lane's own value when that lane is past the subgroup or not running. `n` is a literal from 0 to 127 and below the block's thread count (`MER_TAR_001`), and `warp.lane_id` and shuffles need a one-axis block (`MER_TAR_002`). The device picks the subgroup width (4 to 128): a subgroup with no more running lanes than `n` stops the program (`MER_RT_022`), so launch one-axis blocks whose size is a multiple of the width the offsets assume.

### Residency: Host vs Device

Use `gpu var` to allocate on the GPU; `var` allocates on the host:

```miri
use system.collections.array

fn main()
    var host_array = Array<f32, 4>()
    gpu var device_array = Array<f32, 4>()
    device_array = host_array  // Cross-residency assignment
```

Assignments between host and device are allowed at scope boundaries. Inside a kernel, all data is device-resident.

### Frame Rendering

A `gpu frame` block holds `forall` passes. A web build (`--target web-gpu`) runs them every display frame; a native build runs them once.

- **Passes run in order.** A later pass sees what an earlier pass of the same frame wrote.
- **`forall _ in 0..1` runs one thread**, for what happens once a frame: the player, the rules.
- **Every `gpu var` keeps its contents between frames.** A thread may update its own elements in place. A pass that reads elements other threads write needs two buffers: it reads `grid`, writes `next`, and `swap(out grid, out next)` after it exchanges the two, so what was written is what the next pass and the next frame read.
- **`swap` is a step of the frame.** It takes effect where it stands, after any pass or inside a `for _ in 0..k` repeat of passes, copies nothing, and comes from `system.memory`. Both sides are `gpu var` arrays of one type and size. No pair is found by its names.
- **The page shows the first `f32` buffer the last pass writes**, as RGBA: four floats a pixel.
- **Build a bound from literals and `const`s.** `0..PIXELS` and `0..(W * H)` both build for the web; a bound a `let` holds is refused there (MER_TAR_010).

```miri,target=web-gpu
use system.collections.array

const SIDE = 64
const PIXELS = SIDE * SIDE

// The player's [x, y]: one thread reads and writes it, so it is updated in place.
gpu var pos = Array<f32, 2>()
gpu var paint = Array<f32, PIXELS * 4>()

gpu frame
    // Pass 1, one thread: step the player toward the pointer.
    forall _ in 0..1
        pos[0] = pos[0] + (frame.mouse_x * SIDE as f32 - pos[0]) * 0.1
        pos[1] = pos[1] + (frame.mouse_y * SIDE as f32 - pos[1]) * 0.1
    // Pass 2, one thread a pixel: reads what pass 1 wrote this frame.
    forall idx in 0..PIXELS
        let dx = (idx % SIDE) as f32 - pos[0]
        let dy = (idx / SIDE) as f32 - pos[1]
        var lit = 0.1
        if dx * dx + dy * dy < 9.0: lit = 1.0
        paint[idx * 4] = lit
        paint[idx * 4 + 1] = lit
        paint[idx * 4 + 2] = lit
        paint[idx * 4 + 3] = 1.0
```

A pass whose threads read their neighbours writes the other buffer and swaps:

```miri,target=web-gpu
use system.collections.array
use system.memory

const CELLS = 64

gpu var heat = Array<f32, CELLS>()
gpu var next = Array<f32, CELLS>()
gpu var paint = Array<f32, CELLS * 4>()

forall i in 0..CELLS
    heat[i] = 1.0 if i == 0 else 0.0

gpu frame
    // Four steps a frame: each reads what the one before it wrote.
    for _ in 0..4
        forall i in 0..CELLS
            next[i] = (heat[i] + heat[(i + 1) % CELLS] + heat[(i + CELLS - 1) % CELLS]) / 3.0
        swap(out heat, out next)
    forall i in 0..CELLS
        paint[i * 4] = heat[i]
        paint[i * 4 + 3] = 1.0
```

Passes read the frame input fields through `frame`. The complete list of 14 available fields:

| Field | Type | Purpose |
|-------|------|---------|
| `time` | f32 | Elapsed time in seconds |
| `dt` | f32 | Delta time since last frame |
| `index` | int | Frame counter (0, 1, 2, ...) |
| `mouse_x` | f32 | Normalized mouse X (0.0–1.0) |
| `mouse_y` | f32 | Normalized mouse Y (0.0–1.0) |
| `mouse_down` | bool | True if mouse button is held |
| `drag_dx` | f32 | Accumulated drag X while button held |
| `drag_dy` | f32 | Accumulated drag Y while button held |
| `wheel` | f32 | Scroll wheel delta this frame |
| `clicked` | bool | True if mouse button clicked this frame |
| `double_clicked` | bool | True if double-click this frame |
| `move_x` | f32 | Pointer movement X this frame (any motion, not just drags) |
| `move_y` | f32 | Pointer movement Y this frame (any motion, not just drags) |
| `hovering` | bool | True if pointer is over the canvas |

## GPU Scalar-Width Restrictions

Not all scalar types are valid in GPU device memory. Miri enforces strict portability rules:

- **`bool` is invalid as a buffer element:** bool cannot be stored in arrays or buffers on GPU. Use `i32` (0 or 1) instead. A struct element of a buffer may hold `bool` and payload-free enum fields: `struct Hands` with `held bool` in `gpu var hands = Array<Hands, 64>()` is read and written as `hands[i].held`.
- **64-bit scalars (`i64`, `u64`, `f64`) are adapter-feature-gated:** They compile on some adapters but fail at runtime on mobile and WebGPU, making them a portability hazard.
- **Valid on all adapters:** `i32`, `u32`, `i16`, `u16`, `f32`.

Attempting to create a GPU array with `bool` fails at compile time:

```miri,fails=MER_TAR_007,expects-message=does not implement 'Accelerable' and cannot be gpu-resident
use system.collections.array

gpu var buf = Array<bool, 4>()

gpu frame
    forall i in 0..4
        buf[i] = true
```

Use `i32` instead:

```miri
use system.collections.array

gpu var buf = Array<i32, 4>()

gpu frame
    forall i in 0..4
        buf[i] = 1  // 1 represents true
```

## Anti-Hallucination: GPU Syntax That Does Not Exist

### GPU Functions Must Not Have Return Types

GPU kernels return values through `out` parameters only:

```miri,fails=MER_TAR_008,expects-message=GPU functions must not have an explicit return type
use system.gpu

gpu fn twice(x int) int
    x * 2
```

Correct form uses `out` parameters with array buffers:

```miri
use system.gpu
use system.collections.array

gpu fn double(input Array<int, 16>, result out Array<int, 16>)
    let i = kernel.global_idx.x
    result[i] = input[i] * 2
```

## GPU Test Patterns

Test GPU code like host code — it type-checks without a GPU adapter:

```miri
use system.gpu
use system.collections.array

gpu fn init(data out Array<int, 16>)
    let i = kernel.global_idx.x
    data[i] = i * 2

fn main()
    gpu var result = Array<int, 16>()
    init(out result).launch(Dim3(16, 1, 1), Dim3(1, 1, 1))
```

Run with `miri check` to verify syntax and types. No simulator or device is required; only the actual `miri run` command with GPU support needs hardware.
