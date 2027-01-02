---
name: miri-lang
description: Writing Miri source files — syntax, type system, and iteration workflow
---

# Miri Language Essentials

The short core for writing `.mi` files: how Miri differs from Python and Rust,
the traps that cost earlier agents the most, and the one check → fix → test
loop. Everything else is a lookup, not a read: ask the compiler (see *Looking
things up*) rather than guessing a name.

## Core Syntax

Indentation-sensitive blocks; a `:` puts a one-line body on the header line.

```miri
use system.collections.list
use system.collections.map

struct Point
    x int
    y int

enum Color
    Red
    Blue

trait Drawable
    fn draw()

class Circle implements Drawable
    fn draw(): println("circle")

fn add(a int, b int) int
    a + b

fn main()
    let x int = 5
    var y = 10
    y = add(x, y)
    let p = Point(3, 4)
    var words = Map<String, int>()
    words["a"] = 1
    let items = List([1, 2, 3])
    for item in items
        if item > 1 and not (item == 3): println(f"{item} {p.x}")
    match Color.Red
        Color.Red: println("red")
        Color.Blue: println("blue")
    match Result.Ok(y)
        Result.Ok(v): println(f"ok {v}")
        Result.Err: println("err")
    let maybe int? = words.get("a")
    match maybe
        Some(v) if v > 0: println(f"some {v}")
        Some(_) | None: println("none")
```

## Where Miri Differs

- Bindings are `let` (immutable) and `var` (mutable); there is no `let mut`.
  Parameters are immutable too. One the function writes is declared `out`, and
  the call spells it: `fn bump(n out int)`, `bump(out k)`, or by name
  `bump(n: out k)` (MER_TYP_108). A function type says it too:
  `step fn(out int)`, `step(out k)`.
- A value binding (parameter, loop variable, local, pattern name) starts lower
  case: `let n = 10`, never `let N` (MER_NAM_004); upper case is a type or `const`.
- Types follow the name with a space: `let x int = 5`, `fn f(a int) int`. No `:`
  before a type, no `->`, no literal suffixes (`42i32`); cast with `as`.
- Logic is `and`, `or`, `not`. Nullable is `T?` with bare `Some`/`None`;
  `Result` patterns need the prefix: `Result.Ok(v)`, `Result.Err`.
- `List([1, 2])` builds from a literal, `List<int>()` is empty, `Map<K, V>()` and
  `Set<T>()` likewise. `[1, 2, 3]` alone is a fixed `Array`; `{}` is a `Map`.
- A `for` over a `Map` walks its keys; there is no `.keys()`.
- An f-string is the only int → String conversion: `f"{n}"`, never `n.to_string()`
  or `"n=" + n`.
- `main() int` returns an exit status; `panic(message)` stops with status 1.
  There is no `exit`.
- Stdlib modules are imported by name (`use system.collections.list`).

```miri,fails=MER_PAR_001,expects-message=Expected an expression, but found :
let x: int = 5
```

```miri,fails=MER_TYP_038,expects-message=Expected enum variant pattern like Result.Ok
fn main()
    match Result.Ok(5)
        Ok(x): x
        Err: 0
```

```miri,fails=MER_TYP_036,expects-message=Cannot instantiate generic class 'List<T>' without explicit type arguments
use system.collections.list

fn main()
    let l = List()
```

## Traps

- **Quotes inside f-string braces** must be the other quote character:
  `f"{m['a']}"`. The same quote ends the string (MER_LEX_012).
- **Positions count characters**, in `length()`, `substring`, `element_at`,
  `code_at`, `index_of_any` and regex matches alike; only `size()` counts
  bytes. A `substring` range outside the text stops the program (or fails to
  compile, if constant).
- **Integer overflow stops the program** (`MER_RT_003`) instead of wrapping,
  and is refused when compiled (`MER_TYP_065`) where both operands are known
  then. Where wrapping is meant — a hash, a checksum — write `wrapping_add`,
  `wrapping_sub` or `wrapping_mul` from `system.math`.
- **Walk with `for`, not by position.** `for ch in s` is one pass; indexing a
  `String` by a counter repeats lookups. A `Map` or `Set` has no positions:
  write `for k, v in m` and `for x in s`, never `element_at` (MER_TYP_033).
- **In a file with a `main`, every statement belongs in it.** A statement
  beside `main` never runs and is refused (MER_TYP_069). A file without `main`
  is a script and runs its top-level statements from top to bottom.
- **A script's functions see its `const`s, not its `let`s.** A top-level `let`
  in a file with no `main` belongs to the script's own code (MER_TYP_095);
  write `const` for a value every function reads. A `const` holds a number,
  a bool, a string, or an array or tuple literal of them
  (`const MOVES = [(2, 1), (1, 2)]`); a call is refused (MER_TYP_096).
- **Integer widths do not convert implicitly.** An `int` value stored into an
  `i32`/`u32` slot, element or field needs `as i32`; the same holds between
  `float` and `f32`. `miri fix --apply` writes the cast.
- **Format specs follow Python**: `f"{x:.2f}"`, `f"{n:>8}"`, `f"{n:08x}"`. A
  precision needs `f` (`{x:.2}` is refused); `x`/`b`/`o` take integers only.
- **A class compares only through an `equals`.** `==`, `in`, `contains`,
  `assert_eq`, a set element and a map key on a class with none are refused
  (MER_TYP_101). `implements Equatable` generates one over every field;
  add `Hashable` for sets and map keys. `opt == None` needs neither.
- **A subclass value is never equal to a base value.** On a class others
  extend, `==` and `x.equals(y)` first compare the two runtime classes. A
  subclass that only extends keeps the base's rule: a written `equals` is
  inherited unchanged, a generated one is regenerated over every field. To
  compare its own fields too, write `equals(other Self)` as
  `super.equals(other) and ...` with a `hash` beside it; writing one of the
  two alone is refused (MER_TYP_079).
- **A class hierarchy has one order.** Only the class implementing
  `Comparable` writes `compare`; a subclass declaring its own is refused
  (MER_TYP_106). To order a subclass differently, have the base's `compare`
  call a method the subclass overrides on both values:
  `return self.key() - other.key()`.
- **Imports are explicit.** A name from another module needs its `use` line;
  `miri fix main.mi --apply --yes` adds one that resolves in exactly one module.

```miri,fails=MER_TYP_101,expects-message='Point' has no equality
class Point
    var x int

fn main()
    let same = Point(x: 1) == Point(x: 1)
```

```miri
class Named
    var name String
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Tagged extends Named
    var tag int
    public fn equals(other Self) bool
        return super.equals(other) and self.tag == other.tag
    public fn hash() int
        return hash_combine(super.hash(), self.tag.hash())

fn main()
    let n Named = Named(name: "a")
    let t Named = Tagged(name: "a", tag: 1)
    println(f"{n == t}")
```

## Looking things up

Ask before guessing a member, a module or a signature. These are cheap and exact:

- `miri view --type String --public` lists what can be called on a type,
  inherited and trait-supplied members included (`List`, `Map`, `int` alike).
- `miri view system.io --outline --public` lists what a module offers; try
  `system.fs`, `system.os`, `system.collections.map` the same way.
- `miri view system.fs --fn read_file` prints one function.
- `miri view --stdlib-root` prints the stdlib roots searched; set
  `MIRI_STDLIB_PATH` when the binary is not beside its `stdlib/`.
- `miri explain MER_TYP_033` describes the rule behind a diagnostic code.

The `miri-testing` pack covers `miri test`; the `miri-gpu` pack covers kernels.

## Verification Loop

This is the one loop the compiler's documentation recommends; everything else defers to it. **Loop:** `miri check --format json` → edit → `miri test` (or `miri run`). Iterate until clean.

1. **miri check** — `miri check myfile.mi --format json`. Each diagnostic has a `code`, a `help` and, where one exists, a `repair` with its edits. A diagnostic without a `repair` is one you edit yourself.
2. **Edit** — `miri fix myfile.mi --apply --yes` writes every recorded repair in one call. Everything else is an ordinary edit; in a file already in canonical layout, `miri patch myfile.mi --replace-in-fn name --old text --new text` makes a scoped edit and re-checks before anything reaches disk.
3. **miri test** / **miri run** — `miri test --dir <DIR>`, `miri run myfile.mi`; both take `--format json`. Only a run finds a fault the frontend cannot see. Anything you time runs optimized: `miri run myfile.mi --release`; without the flag the program is compiled unoptimized. To see which lines a slow program spends its time on, `miri profile myfile.mi --format json` runs it sampled and lists its hottest `file:line`s, most self time first.

The auto-applicable repairs are:
- `add-import`: Import a name that resolves in exactly one module.
- `arrow-return-type`: Drop the `->` before a return type.
- `cast-to-slot-type`: Convert a number with `as` to the width of the place it is stored; a value outside that width's range is truncated or rounded.
- `colon-annotation`: Drop the `:` before a type annotation.
- `concat-to-formatted-string`: Rewrite a `+` chain joining text to values as one f-string.
- `declare-out-parameter`: Declare `out` a parameter the function writes, so its caller sees the write.
- `drop-extra-arguments`: Drop positional arguments a call does not declare.
- `drop-iterator-accessor`: Drop a `keys` accessor on a keyed collection and iterate it directly.
- `drop-out-argument`: Drop `out` from an argument whose parameter is not declared `out`.
- `if-colon`: Write `:` in place of `then`, or after an inline `else`.
- `interpolation-quotes`: Write the string literals inside an f-string's braces with the other quote.
- `let-mut-to-var`: Rewrite a `let mut` binding as `var`.
- `let-to-const`: Rewrite a script's top-level `let` that a function reads as `const`, which every function sees.
- `let-to-var`: Rebind an immutable declaration as mutable.
- `move-into-main`: Move statements written beside `main` into it, in order, ahead of what it already does.
- `narrow-idle-launch`: Narrow a `gpu forall` range or a launch's `Dim3` to the threads a guard leaves working, where the result is the same.
- `null-to-none`: Rewrite `null`, `nil` or `nullptr` as `None`.
- `println-bang`: Drop the `!` from a macro-style call.
- `qualify-variant-pattern`: Prefix a bare variant pattern with the enum that declares it.
- `remove-unused-import`: Delete a `use` line nothing reads, or the unread names in a selection.
- `rename-to-suggestion`: Rewrite a name as the one spelling the help offers in its place.
- `spell-out-argument`: Write `out` before an argument whose parameter is declared `out`.
- `swap-frame-buffers`: End a `gpu frame` with `swap(out x_a, out x_b)`, so the next frame reads what this one wrote.
- `underscore-unread-binding`: Prefix a binding nothing reads with `_` to say the value is not meant to be read.
- `word-operator`: Rewrite `!`, `&&` or `||` as `not`, `and` or `or`.
