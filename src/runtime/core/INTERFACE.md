# Miri Runtime Core — Interface Contract

This document defines the stable contract between the Miri compiler and the runtime
library. All symbols listed here are exported with `#[no_mangle] extern "C"` and are
guaranteed to be stable across patch releases.

---

## Naming Convention

```
miri_rt_{type}_{operation}
```

All lowercase, words separated by underscores. The type segment identifies the runtime
type (e.g. `array`, `list`, `set`, `map`, `string`). The operation segment
describes what the function does.

**Exception**: allocator functions use the prefix `miri_alloc` (no `_rt_` segment) to
match standard allocator naming:

- `miri_alloc(size, align) -> *mut u8`
- `miri_alloc_zeroed(size, align) -> *mut u8`
- `miri_realloc(ptr, old_size, align, new_size) -> *mut u8`
- `miri_free(ptr, size, align)`

---

## Memory Layout

### RC-managed heap types

All heap-allocated Miri objects (arrays, lists, sets, maps, class instances) share
the layout:

```
[RC: usize][payload]
```

The pointer stored in a Miri variable points **past the RC header** to the start of the
payload. Field offsets within the payload are therefore the same regardless of the RC
header. The RC header is at `ptr - RC_HEADER_SIZE` (8 bytes on 64-bit platforms).

#### MiriArray (`array.rs`)

```
[RC: usize][data: *mut u8][elem_count: usize][elem_size: usize][elem_drop_fn: usize]
          [elem_clone_fn: usize][elem_order_kind: usize][elem_compare_fn: usize]
```

`data` points to a separately-allocated zeroed buffer of `elem_count * elem_size` bytes.
The element count is fixed at creation. `elem_drop_fn` and `elem_clone_fn` are the
[element callbacks](#element-callbacks) its elements are released and copied through.

#### MiriList (`list.rs`)

```
[RC: usize][data: *mut u8][len: usize][capacity: usize][elem_size: usize][elem_drop_fn: usize]
          [elem_clone_fn: usize][elem_order_kind: usize][elem_compare_fn: usize]
```

`data` points to a separately-allocated buffer that grows by doubling. `elem_drop_fn`
and `elem_clone_fn` are the [element callbacks](#element-callbacks) its elements are
released and copied through.

Both sortable containers carry an element order (`element_order.rs`): a kind
saying whether `sort` reads an element's bytes as a signed, unsigned or float
value, and a comparator that replaces that reading for elements whose bytes are
a reference. Codegen registers both from the element type; `clone` and every
list copied from an array keep them. A registered comparator is the element
type's `compare`, Miri code: it orders through the same merge sort as
`sort_by`, which stays a permutation whatever the comparator answers, and a
list's `sort` holds its storage apart while it runs, as described for
`sort_by` below.

`miri_rt_list_sort_by(list, closure, trampoline)` sorts by a Miri comparator
instead: a stable bottom-up merge sort (`element_order::sort_elements_by`) that
calls `trampoline(closure, &a, &b, &result)` for each pair. Like every runtime
parameter of a function type, the closure arrives with the address of the
trampoline the compiler generated for its parameter types (`list::ClosureCall2`
for two of them). The callback contract, which the compiler holds every
declaration and every call to (`RuntimeEffect::closure_contract`):

- `&a` and `&b` are the addresses of two element slots of `list`, read by the
  trampoline exactly as the list holds its elements;
- `result` is a zeroed `isize` the closure's `int` answer is stored into at its
  own width; the sort orders by its sign;
- nothing is counted: the closure borrows the elements it is shown.

The closure may reach the list. For the length of the sort the list's storage
is taken out of it, leaving it empty, and the sort holds a reference of its
own, so a read sees no elements and no release frees the list under the sort.
A write finds the list shared and writes a copy, which replaces it where the
program holds it; a sort that ends with a list nothing else holds any longer,
or one that holds storage of its own again, traps with `MER_RT_016`.

A panic raised inside the comparator of a sort an `assert_panics` closure runs
ends the child process the closure runs in; the process that asked never ran
the sort and holds the list as it was.

#### MiriSet (`set.rs`)

```
[RC: usize][data: *mut u8][len: usize][states: *mut u8][capacity: usize][elem_size: usize]
          [elem_drop_fn: usize][elem_clone_fn: usize][element identity][cursor]
```

Elements are released and copied through the set's [element callbacks](#element-callbacks).

Open-addressing hash set with linear probing. `states` is a byte array with values
`0=EMPTY`, `1=OCCUPIED`, `2=TOMBSTONE`. The first two fields (`data`, `len`) intentionally
match `MiriList`/`MiriArray` so that `Rvalue::Len` works uniformly.

#### MiriMap (`map.rs`)

```
[RC: usize][states: *mut u8][keys: *mut u8][values: *mut u8][len: usize][capacity: usize]
          [key_size: usize][value_size: usize][key identity]
          [val_drop_fn: usize][val_clone_fn: usize][key_drop_fn: usize][key_clone_fn: usize]
          [cursor][last found slot]
```

Open-addressing hash map. The key identity starts with a kind: `0` = value type
(int/float/bool, compared by raw bytes), `1` = string type (dereferences `MiriString`
pointer for hash/compare). Values and keys each have a pair of
[element callbacks](#element-callbacks).

#### MiriString (`string/core.rs`)

```
[RC: usize][data: *mut u8][len: usize][capacity: usize][ascii: u8][storage: u8][block_room: u8][padding]
          [inline bytes: block_room]
```

Compiled code reads `len` one word into the payload, and writes every string
literal with this layout: an immortal RC, `capacity` equal to `len`, and the rest
of the `ascii` word zeroed. `storage` says where the bytes live and what freeing
the string releases:

| `storage` | Bytes | Released by `miri_rt_string_free` |
|-----------|-------|------------------------------------|
| `0` unowned | static data such as a literal's | never |
| `1` heap | a `miri_alloc` buffer of `capacity` bytes (null when empty) | the buffer, then the block |
| `2` inline | `capacity` bytes right after the header, in the same block | the block |

A string of up to `INLINE_CAPACITY` bytes (216 on a 64-bit target) is made inline,
so the whole block — RC word, header and bytes — fits the block cache's largest
class and costs one cached block and no data buffer. `block_room` records how many
bytes the block holds past the header; the block is always released at the header
size plus `block_room`, which stays right after an append has moved inline bytes
into a heap buffer. An append to a string that is not heap-backed first copies its
bytes into a heap buffer of its own.

### Element callbacks

A container knows an element only as the bytes of its slot. What releasing and copying
those bytes means is registered by compiled code, as two function addresses in the
container's header (`element_callbacks.rs`); zero for a plain element, whose bytes are
the whole value. Both functions are handed the **address of the slot**, whatever it
holds: one word referring to a counted value, or an aggregate laid out in the slot
with counted members of its own. The container never reads a reference out of a slot
itself to release it.

| Word | Signature | What it does |
|------|-----------|--------------|
| drop | `fn(slot: *mut u8)` | Releases what the slot holds. Reads the slot, never writes it; the container forgets or overwrites the bytes after. |
| clone | `fn(slot: *mut u8)` | Copies in place: the slot holds the bits of the element copied on entry, and an element the container owns on return. |

- A slot may hold a null reference, or a null member. The function skips it; the
  container does not look.
- A slot is a container's own, or a scratch copy the runtime makes of an element a
  caller lent. It is aligned to 8 bytes and as wide as the container's slots.
- With a drop function and no clone function, a copy of a one-word element counts
  the reference in the slot again. A wider element cannot be copied that way, so it
  is registered with a clone function too; a container copying one that was not
  reports a compiler defect and ends the process.
- A clone function is registered after the drop function of the same elements, or the
  process ends the same way: its copies would never be released.
- Handing out an element the container keeps (`miri_rt_map_get`, `*_in_slot`,
  `miri_rt_array_slice`) counts a one-word element again even where a clone function is
  registered: the caller gets the element, not a clone of it.
- `miri_rt_{string,array,list,map,set}_decref_element` are the drop functions of an
  element that is a string or a collection, and `miri_rt_{list,map,set}_clone_element`
  the clone functions of one that is a collection. They take a slot's address, as
  every element callback does, never the collection itself.

The functions that compare, match and hash elements are handed the word a slot holds,
or the slot's address where the element kind says so (`element_order.rs`,
`element_identity.rs`).

---

## Ownership Model

- All heap-allocated objects start with `RC = 1` when created by an `_new` function.
- The Miri compiler emits explicit IncRef/DecRef instructions (Cranelift `call`s to
  the generated RC helpers).
- Runtime FFI functions do **not** IncRef their pointer arguments unless explicitly
  documented. Callers must IncRef before passing a pointer if they want to retain
  ownership.
- When RC drops to zero, the type's `_free` function is responsible for freeing the
  internal buffers and then the `[RC][payload]` block.
- A method that writes its collection receiver is called on a collection the caller
  made its own first, so the method never copies its receiver on write: it calls
  `miri_rt_receiver_unique(receiver)`, which only reads the count and traps with
  `MER_RT_017` in every build when it is not 1 (an immortal object included).
- A set or map whose elements match through their own `equals` or `hash` runs
  Miri code from inside the runtime, and that code can drop the last other
  reference to the container (by replacing the field holding it). Each element
  or key entry point of such a container therefore holds a reference to it
  (`rc::Held`) for as long as it runs: the operation finishes on the container
  it was called on, which is freed afterwards if nothing else holds it.
- Small blocks — up to 256 bytes, both `[RC][payload]` blocks and the blocks
  compiled code lays out itself — come from a per-thread cache of released blocks
  (`block_cache`) in front of the system allocator. A block it hands out holds
  whatever its previous owner left there, so every constructor writes all of its
  fields. While `MIRI_HEAP_GUARD=1` is set the cache is bypassed, so the guard sees
  every block go back to the system.
- A parked block's first word links it to the next and its second holds a
  fixed sentinel no live block holds there. Releasing a block that already carries it (a double
  release), or taking one whose sentinel changed (a write after release), traps
  with `MER_RT_015` in every build.
- While `MIRI_HEAP_GUARD=1` is set, every intrinsic that receives a managed pointer
  first asks the guard about it. A block already released traps with `MER_RT_018`,
  naming where it was allocated and released; a header whose count no longer reads
  as one traps with `MER_RT_015`. `miri_rt_guard_is_live(ptr)` answers whether the
  guard holds a live block at `ptr` (always yes while the guard is off); the
  reference interpreter asks it about a word it first meets in runtime memory.
- `MIRI_LEAK_CHECK=1` keeps two balances and reports either one that is not zero
  at exit: `[RC][payload]` blocks allocated by `alloc_with_rc`, and the blocks
  compiled code lays out itself (class instances, tuples, enum payloads, closure
  environments), counted by `miri_rt_class_alloc_track` / `miri_rt_class_free_track`.
- Under `MIRI_HOOK_CHECK=1`, in a build without `--release`, compiled code marks
  each class or enum instance whose type has a drop hook (`miri_rt_hooked_block_mark`)
  and every increment, compiled code's (`miri_rt_retain_check`) and the runtime's
  own (`rc::incref`), asks whether it raised a marked block past one: a resource
  has one holder, so that traps with `MER_RT_021`. The check is asked for, not
  on under the leak check, because the compiler still retains a resource where
  it should move it in several places.
- **Poison mode.** In a build without `--release`, while `MIRI_LEAK_CHECK`,
  `MIRI_ALLOC_COUNT` or `MIRI_RC_STATS` is asked for or `MallocScribble` is set
  — so in every test run — the cache also fills each released block past those
  two words with `0xDD`, holds it back behind 64 others of its class, checks the
  fill when the block is handed out (a difference traps with `MER_RT_015`), fills
  every handed-out block with `0xAA`, and refuses a release that names a size
  class larger than the block the system gave. A release build is never
  poisoned.
- Parked memory is per thread: at most 16 MiB, or the most bytes of blocks
  the thread has held live at once if that is more, so parked memory never
  grows past what the program already held. `MIRI_ALLOC_COUNT` also prints
  `MIRI_ALLOC_REUSED: <n> block(s) handed out again from released ones`.

---

## Stable FFI Interface

The stable interface is defined by the `pub mod ffi` submodule inside each runtime
module. Only functions in `pub mod ffi` are part of the public ABI. Internal helpers
at module level are private and may change without notice.

| Module       | `pub mod ffi` location      | Key symbols                                        |
|--------------|-----------------------------|----------------------------------------------------|
| `alloc`      | `alloc::ffi`                | `miri_alloc`, `miri_alloc_zeroed`, `miri_realloc`, `miri_free` |
| `block_cache`| `block_cache::ffi`          | `miri_rt_block_alloc`, `miri_rt_block_free`        |
| `array`      | `array::ffi`                | `miri_rt_array_new`, `miri_rt_array_free`, `miri_rt_array_len`, … |
| `list`       | `list::ffi`                 | `miri_rt_list_new`, `miri_rt_list_free`, `miri_rt_list_len`, … |
| `set`        | `set::ffi`                  | `miri_rt_set_new`, `miri_rt_set_free`, `miri_rt_set_len`, … |
| `map`        | `map::ffi`                  | `miri_rt_map_new`, `miri_rt_map_free`, `miri_rt_map_len`, … |
| `io`         | `io::ffi`                   | `miri_rt_print`, `miri_rt_println`, `miri_rt_eprint`, `miri_rt_eprintln`, `miri_rt_get_line_end` |
| `string`     | `string::ffi`               | `miri_rt_string_new`, `miri_rt_string_free`, `miri_rt_string_len`, … |
| `time`       | `time::ffi`                 | `miri_rt_nanotime`, `miri_rt_sleep_nanos`         |
| `profile`    | `profile::ffi`              | `miri_rt_profile_init` (called by a `--profile` build's entry point, not declared in stdlib) |

All symbols are also re-exported at the crate root via `pub use {module}::ffi::*` in
`lib.rs` so that both `crate::miri_rt_list_new()` and `miri_runtime_core::miri_rt_list_new()`
resolve correctly.

The `rc` module contains only internal helpers (`alloc_with_rc`, `free_with_rc`,
`RC_HEADER_SIZE`) and does **not** expose a `pub mod ffi`.

### The profiler (`profile`)

`miri_rt_profile_init(table, count)` is called once by the entry point of a
`--profile` build, with the build's own function table. Like every runtime
symbol it trusts its arguments: `table` must point to `count` readable entries
(or be null with a count of zero), and nothing checks them. It installs nothing
unless `MIRI_PROFILE_OUT` is set.

On Linux a timer on the process CPU clock raises `SIGPROF` on the main thread
alone (`SIGEV_THREAD_ID`), so no other thread is interrupted. The handler runs
on the stack of the thread it interrupts: it is installed without
`SA_ONSTACK`, and its frame array (512 bytes) and the walk's locals sit there,
below the interrupted frame. A profiled GPU run can be perturbed by the
signals.

On macOS, whose process-wide `ITIMER_PROF` delivers far fewer signals than
asked for, the runtime starts a sampler thread instead. Each time the main
thread has used another period of CPU time (`thread_info`), the sampler
suspends it (`thread_suspend`), reads its registers (`thread_get_state`),
walks its frames and appends the sample, then resumes it. While the main
thread is suspended the sampler allocates nothing and takes no lock. Its rate
counts the main thread's CPU time alone; the time the sampler thread itself
uses is not sampled. At exit the sampler is stopped before the record is
read.

The record is written at exit, from the `atexit` hook, `exit`, a runtime trap,
or a leak report that ends the process, but not after the heap guard finds the
heap corrupted or a block touched after its release, since writing it allocates.

---

## New Module Checklist

Follow these four steps when adding a new runtime type:

1. **Create `src/runtime/core/src/{name}.rs`**: define the struct (with `#[repr(C)]`),
   its impl block, private helpers, and a `pub mod ffi { ... }` containing all
   `#[no_mangle] extern "C"` functions.

2. **Register in `lib.rs`**: add `pub mod {name};` and `pub use {name}::ffi::*;` so the
   symbols are accessible at the crate root and visible to the linker.

3. **Add constants to `src/runtime_fns.rs`** (compiler side): declare each new symbol
   name as a `pub const` so the MIR lowering and codegen can reference it by name. The
   `make check-runtime-fns` target will catch any mismatch between declared names and
   exported symbols.

4. **Add a `.mi` stdlib file** under `src/stdlib/` that exposes the new type to Miri
   programs. Declare FFI-backed methods with `runtime "core" fn miri_rt_{name}_{op}(...)`
   so the compiler generates the correct call sites, and state on each declaration
   what the entry point does with what it is handed: `@reads`, `@writes` or
   `@stores` for every parameter that holds a reference, `@element`, `@key` or
   `@value` for an element parameter, `@closure` for a closure it calls, and
   `@copies`, `@allocates`, `@returns_element`, `@orders`, `@matches` or
   `@diverges` where they apply (`src/ast/attributes.rs` documents each). The
   compiler reads nothing else about the entry point: a declaration that leaves a
   reference parameter unstated is refused, and every stage that reasons about a
   call reads the record these attributes make.
