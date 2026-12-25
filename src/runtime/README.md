# Runtime

The `runtime` module contains the **built-in functions and execution support infrastructure** for Miri programs.

## Overview

While simple Miri programs compile directly to native CPU instructions, more complex features (like string manipulation, I/O, dynamic collections) require a supporting runtime. This module defines the definitions that bridge compiled Miri code and host system capabilities.

Currently, this module sets up the scaffolding for interacting with standard operating system APIs (like allocating strings via the system allocator, writing to `stdout`, etc.).

## Architecture

-   **Core Intrinsics**: Functions that expose bare-metal capabilities (allocation, raw pointers, math operations) directly to the Miri programmer.
-   **Standard Objects**: Implementations of the foundational types that standard libraries build upon (e.g., the base representation of `String`, Lists, Maps).
-   **IO Operations**: Native bindings to file system and standard streams.

## Design Principles

1.  **Minimal Overhead**: The runtime must introduce as little overhead as possible, avoiding heavy garbage collectors in favor of reference counting.
2.  **Interoperability**: The runtime functions expose a C ABI, allowing them to be linked effortlessly by Cranelift or LLVM backends.
3.  **Safety**: The runtime provides safe wrappers around low-level operations (like bounding list accesses).
4.  **One exit for a fault**: A program that dies of a runtime fault leaves through `core/src/trap.rs`, which takes the diagnostic code as an argument. Reporting the code is therefore part of dying, and a trap cannot reach a reader as a sentence on stderr beside an envelope that says the run succeeded.

## How a program ends

A program that no trap stops ends through one shutdown routine,
`core/src/shutdown.rs`. Compiled code calls `miri_rt_shutdown` with the
status where `main` returns, and `exit` calls the same routine. Its steps run
in this order:

1. flush output, ending a line the program left open;
2. report a fault a device recorded that nothing has read yet;
3. write the profile record;
4. report the reference-count statistics and the allocation count, then the
   leak reports: the leak check's balance and the heap guard's live blocks;
5. end with `_exit` and the status the steps decided, or else the program's
   own.

No step ends the process itself, so a leak never hides a device fault and a
device fault never hides a leak. The first step that reports a failure
decides the status: 1 for a device fault, 99 for a leak. The leak reports run
only when `main` returned, because `exit` ends the program while its values
are still held. Ending with `_exit` means the C library runs neither its exit
list nor any thread-local destructor, and the runtime registers nothing on
that list. The core runtime does not depend on the GPU runtime: the GPU
runtime registers its look at the fault word with
`miri_rt_shutdown_register_device_look` when it creates a context.

## The layout compiled code shares

Compiled code reads a collection's or a string's header words, a value's
count, the immortal count and the tracking state itself, without calling the
runtime. All of these are defined once, in `src/abi/layout.rs`, a file with no
dependencies that the compiler compiles as `crate::abi::layout` and the runtime
includes as `abi_layout`. Each runtime struct asserts at compile time that it
puts every word where that file says, so moving a field fails the runtime's
build instead of a program. `make audit` refuses a header word or count rule
written by hand in code generation.

## Counters for diagnosing memory

Two environment variables make a compiled program report what its memory did,
on stderr at exit, in the shutdown routine's fourth step:

- `MIRI_ALLOC_COUNT=1` counts allocations by kind: reference-counted values
  (`rc`), inline aggregates (`inline`), collection buffers (`buffers`) and raw
  blocks (`raw`).
- `MIRI_RC_STATS=1` counts reference-counting work: the increments (`dup`) and
  decrements (`drop`) compiled code made, the decrements that released a value
  (`drop_free`), the copy-on-write writes that copied a shared collection
  (`cow_copy`), and the buffers the runtime grew (`realloc`).

Compiled code reaches the counters through hooks it guards with one runtime
byte, the tracking state the heap guard and leak check also use. With every
observer off an allocation, an increment or a release pays one load and one
predicted branch, and no call. Reference-counting work the runtime does on
its own behalf, such as releasing a map's keys or a collection's elements, is
not counted. So on a program whose values compiled code releases, the counts
reconcile under the leak check, with `drop_free` equal to `rc + inline` (as on
binary-trees). A program that keeps values in collections shows fewer.

The same byte decides who answers `miri_rt_rc_is_shared`, which a write into a
field of a list element or a struct asks before it writes. With every
observer off, compiled code reads the count word itself and compares it with
1; with the heap guard or a counter on, it calls the runtime, so the guard
still checks that the block is live. The runtime settles the byte at load
time, so the inline answer applies from the first write.
