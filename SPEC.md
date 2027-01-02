# Miri Language Specification (v0.2.0-alpha.4)

*This specification documents the currently implemented features of Miri v0.2.0-alpha.4.*

---

## Table of Contents

- [Core Concepts](#core-concepts)
- [Types & Variables](#types--variables)
- [Functions](#functions)
  - [Evaluation Order](#evaluation-order)
- [Control Flow](#control-flow)
- [Pattern Matching](#pattern-matching)
- [Strings](#strings)
- [Structs](#structs)
- [Enums](#enums)
- [Tuples](#tuples)
- [Collections](#collections)
- [Option Types](#option-types)
- [Type Aliases](#type-aliases)
- [Imports & Modules](#imports--modules)
- [Memory Model](#memory-model)
- [Classes](#classes)
- [Traits](#traits)
- [Closures](#closures)
- [Generics](#generics)

---

## Core Concepts

- **Indentation-sensitive**: Like Python, no `{}` or `end` keywords are required for blocks. Only a line that opens a block (a declaration, `if`, a loop, a match arm, …) may be followed by deeper lines; a line indented under one that opens nothing is refused (`MER_LEX_003`) rather than read as an ordinary statement. The converse holds too: a line that opens a block needs a body, after its `:` or indented below it, and is refused (`MER_PAR_001`) when it has neither; a body that does nothing is written `: ()`. Only a function declaration may leave its body out.
- **Inline blocks**: Use a colon `:` for single-statement blocks.
- **Static Typing**: Explicit and inferred types.
- **Types at the top level**: An `enum`, `struct`, `class` or `trait` is declared at the top level of a file. One declared inside a function or method body is refused (`MER_TYP_085`); a type only one function needs is declared beside it, `private` to keep it out of other modules.

---

## Types & Variables

### Declaration

```miri
let x = 10           // immutable, inferred
var y = 20           // mutable, inferred
let z int = 30       // explicitly typed
```

Every value binding — a parameter of a function, method or lambda, a loop variable, a `let` or `var`, and a name a pattern or a destructuring binds — starts with a lower-case letter after any leading underscores (`count`, `_unused`, `cELL`), because an upper-case name is a type or a constant; `Count` and `_Count` are refused (`MER_NAM_004`).
No binding takes the name of a constant in scope, so inside any body a constant's name means the constant, and a match arm naming it compares with it (`MER_TYP_064`).

A `const` holds a value known before the program runs: a number, a bool or a string written in the source, a value an operator computes from such values and other `const`s (arithmetic, the bitwise operators, `+` joining two strings and `*` repeating one, `not`, `and`, `or`, a comparison, or a conditional whose branches are both constants: `const TAU = PI * 2.0`, `const QUIET = not DEBUG`, `const MASK = READ | WRITE`, `const LEVEL = 3 if DEBUG else 1`), or an array or tuple literal whose every element is one of those, `const MOVES = [(2, 1), (1, 2)]`. Float arithmetic is computed as the program would compute it, one operation at a time at the binding's width, so `const K f32 = 0.3 * 3.0` is the `f32` product `0.90000004`; a `const` declared without a type from numbers written in the source computes at `float`, and a narrower use rounds the result, as it rounds such a number, while one that names a constant with a declared type, or computes with it, has the type the expression has (`const C = D` with `D f64` is an `f64`). Integer operations keep a result only when it fits the binding's type, and `~` flips every bit of that type, so `const M u8 = ~0` is `255`. A float operation whose result is NaN, an integer result out of range, an integer division by zero, a negative repetition count and a repetition longer than 1 MiB have no compile-time value, and a `const` holding one is refused naming which (`MER_TYP_096`); there is no NaN constant, as a value that may be missing is an optional (`float?`). Each read of it is that value, as if the literal were written where it is read, so a copy written through another binding leaves the `const` as declared. A kernel reads it the same way: a `const` number or `bool` is the number or `bool` it stands for, so `SEED as u32` is judged as a cast of that number, and a `const` array of numbers read in a `gpu forall` body, or in a function the kernel calls, is built there from its constants and indexed under the kernel's bounds rule, and is not a binding the kernel captures, so it needs no `gpu let`, and a `const` tuple of the values a kernel holds (`const PAIR = (1, true)`) is built there the same way; a `const` holding an array of anything else, or a tuple holding a value a kernel does not hold, is refused there (`MER_TAR_005`), and so is an integer element or member outside the 32-bit lane a kernel holds it in (`MER_TAR_009`). The same limit holds for every integer written in, or read from a `const` by, a kernel or a function a kernel calls, and for the result of casting one (`(-5) as u64` is refused there, where `(-5) as u32` keeps its bits as on the host); a function only the host calls keeps its 64-bit numbers. The order a file writes its top-level `const`s in decides nothing: one may be computed from another written below it, and a reader above either reads the same value; one computed from itself, alone or through others, has no value, and the cycle is refused once, naming it (`MER_TYP_096`). Any other initializer — a call, a constructor such as `List([1, 2])`, a parameter or a `var` — is refused at the declaration (`MER_TYP_096`); a value computed while the program runs is returned from a function or bound with `let`.

### Built-in Types

```miri
int                        // integer, size depends on the CPU
i8, i16, i32, i64, i128    // signed integers
u8, u16, u32, u64, u128    // unsigned integers
float                      // floating point, size depends on the CPU
f32, f64                   // floating point
bool                       // boolean
String                     // string
```

`int` and `float` are 64 bits on the host and 32 bits on a GPU (`i32` and `f32` there). Every rule below holds on every target, so a type holds every value of `int` or `float` only when it holds 64 bits' worth.

### Numbers of different types

One rule applies on every target, and it refuses a conversion only where a value could be lost:

- **Comparisons** between two integers, or two floats, compare their values: `small < n` with `small i8` and `n int` is never wrong, whichever side is written first.
- **Arithmetic and bitwise operators** between two integers, or two floats, compute at the narrowest type that holds every value of both on every target, so neither operand is truncated or wrapped and `a + b` is `b + a`: `i8 + int` is an `int`, `f32 + float` a `float`, and `u32 + i32` an `i64`. When no type holds both (`u128` and `i128`), the operator is refused; convert one operand with `as`. `min` and `max` combine their arguments the same way. Each operator has a compound assignment, `x op= y`, which stores `x op y` in `x`: `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=` and `^=`.
- **An integer with a float** is refused with an explicit `as`: neither holds every value of the other exactly.
- **A number written in the source** — a literal, or a `const` or `let` declared without a type and bound to one — has no width of its own and takes the type of the other operand or of the place it is stored: `small + 1` is an `i8`, `x * 2.0` with `x f32` an `f32`, `let k i32 = LIMIT` stores `LIMIT` as an `i32`. Each use takes its own width, so `let e = 0.04` is an `f32` beside an `f32` and stays a `float` where nothing narrows it. Arithmetic built only from such numbers takes a width as one number: `x / (2.0 * e)` computes `2.0 * e` at `f32`. The bitwise operators do the same at an integer width, and `~` flips every bit of the width it takes: `let m u8 = ~0` is `255`, `let n i8 = ~0` is `-1`, and `v & ~1` with `v u16` clears its lowest bit. A number does so only when its value fits, and for integer arithmetic, when every value it computes on the way fits: `m > -1` with `m u64` compares the two numbers. A `var` can be reassigned, so it takes `float` or `int` once, at declaration; write `var t f32 = 0.04` for another width.
- **Storing** a value — a binding, an assignment, an argument, a returned value, a collection element — requires the destination to hold every value of the source on every target. `let k i32 = n` with `n int` is refused, since an `int` holds more than an `i32` on the host; write `n as i32` to convert, which truncates or rounds as the cast says. An index is an `int`, or a narrower integer converted to one.
- **A float past its width** is refused, not rounded to infinity: a finite number written in the source, or an untyped `const` bound to one, that the `f32` it is stored at cannot hold (`let b f32 = 1.0e300`) is refused (`MER_TYP_105`), and in device code, where every float is 32 bits, so is a float constant past `f32` wherever it is written or read from (`MER_TAR_009`). Infinity written on purpose is a value on every target: `INF`, `-INF`, and an explicit narrowing such as `1.0e300 as f32`, which gives infinity as the conversion does at run time.
- **Overflow** stops the program. An integer `+`, `-`, `*`, negation of a signed value or `abs` whose result does not fit the type it is computed at ends the run with `MER_RT_003` rather than wrapping; negation of an unsigned value never reaches the run, since it is refused when the program is compiled (`MER_TYP_002`), and `abs` of an unsigned value is that value. An operation (a `+`, `-`, `*`, `/`, `%` or negation) whose operands are known when the program is compiled — literals, constants, `let` bindings of them — is computed then, each operation at the type it is computed at, and one that overflows is refused (`MER_TYP_065`); a constant's value is the value the program would compute, so `(A + B) / 2` with `A` and `B` both `u32` and their sum past `u32` is refused at the sum, not folded to the half. Code that means to wrap — a hash, a checksum — says so with `wrapping_add`, `wrapping_sub` and `wrapping_mul` from `system.math`, which wrap at the width of their type on every target. A signed `MIN / -1` or `MIN % -1` stops the program the same way on every target. On a GPU the check runs in the kernel, at the width the device computes the type at, and the overflow is reported at the next point device data reaches the host — a readback, a sync, or the end of the program. The order in which a reduction combines its elements is unspecified, so where a sum overflows, and whether an intermediate sum overflows at all, can differ between targets.
- **Division by zero and an index out of range** stop the program on every target. An integer `/` by zero ends the run with `MER_RT_001`, a `%` by zero with `MER_RT_002`, and an index outside `0 <= i < length` of its collection with `MER_RT_011`; a divisor written as the literal `0` is refused when the program is compiled. In a GPU kernel each check runs on the device. A `/` or `%` checks its divisor unless it is a constant other than `0` and `-1`. An index is compared with its collection's length — the length a fixed-size array's type declares, or the element count of the buffer — unless the compiler proved it in range, and one outside reaches element `0` instead of memory the collection does not own. Each kind of fault sets its own bit of the device's fault word, as an overflow does, and the kernel's threads run on; at the next point device data reaches the host the program stops with every kind that fired since the host last looked, in one error, each with its code — `a GPU kernel faulted: division by zero (MER_RT_001); index out of bounds (MER_RT_011)` — before any value the faulting kernel computed reaches the program. The run's diagnostic code is that of the first kind listed, in the order overflow, division by zero, remainder by zero, index out of range.
- **Calls nested deeper than the stack** stop the program with a runtime error (`MER_RT_020`). A fault anywhere else keeps ending the program by its signal. Releasing a long chain of objects does not depend on the stack: only the program's own calls can run it out.

---

## Functions

### Basic Syntax

Parameters are defined as `name type` (no colon).

```miri
fn square(x int) int
    x * x
```

A parameter may declare a default after its type. A call that leaves the parameter out passes the default, evaluated at that call once the written arguments are; it reads the names of the module declaring the function and the parameters before it. A launch of a `gpu fn` is such a call, and the host evaluates its defaults: one reading an element of a buffer is refused as any host read of device memory is (`MER_TAR_006`), and a launch leaving out a buffer parameter is refused when its default builds the buffer on the host (`MER_TYP_021`).

```miri
fn area(width int, height int = width) int
    width * height
```

### Parameter Guards

A parameter may state what every argument for it must be, after its type: a comparison (`> 0`, `>= 1`, `< 10`, `<= 9`, `!= 0`), `not v` (the same as `!= v`), `in c` or `not in c`. The guard is checked when the function is called, with the operator it spells, before the body runs: a list's or array's `in` is its `contains`. A call whose argument fails a guard ends the program with `MER_RT_004` and a sentence naming the function, the parameter and the guard (`half: n must be > 0`). A method's guards are checked the same way. When the argument is a literal, a `const` or arithmetic on them, and the guard compares with a constant, the call is refused at compile time instead (`MER_TYP_094`); a `let` is left to the check on entry, since the call may sit in a branch that tests it first. The standard library guards every length and count a method takes with `>= 0` (`resize`, `reserve`, `take`, `skip`, `repeat`).

```miri
fn half(n int > 0) int
    return n / 2

fn weekday(d String in {"mon", "tue", "wed", "thu", "fri"}) bool
    return true
```

### Evaluation Order

Operands are evaluated left to right, each completely before the next begins, and each yields its value at the moment it is evaluated: a method call's receiver, then its arguments in the order written (named or positional); an operator's left side, then its right; the elements of a list, array, set, map or tuple literal; a constructor's arguments; an indexed value, then its index; a range's bounds. A later operand that changes what an earlier one read — through an `out` argument, a method that changes its receiver, or a change to an object whose field was read — does not change the earlier value: with `var n = 1` and `bump` setting its `out` parameter to 99 and returning 0, `n + bump(out n)` is `1`. `and`, `or` and `??` evaluate their right side only when needed, after the left. An assignment reads its right side once, before the store: with `let next = [5, 7, 9]` and `var at = 1`, `at = next[at]` makes `at` 7. Two exceptions hold for now. An assignment's target indexes and, for `op=`, the target's current value are read after the value on the right is evaluated. Among themselves, the indexes of a written place — an assignment's target, an `out` argument, the receiver of a method that changes it — still run left to right, and each names the slot it held when it ran: with `var j = 0`, `a[j][bump(out j)] = 4` stores into `a[0]`. A `gpu`-resident binding is read where the operation that uses it runs rather than where it is written, until a copy taken of it can carry its device buffer.

```miri
fn bump(n out int) int
    n = 99
    return 0

fn main()
    var n = 1
    println(f"{n + bump(out n)}")   // 1
    println(f"{n}")             // 99
```

### Main Function

The entry point of a Miri program is the `main` function.

```miri
fn main()
    println("Program started")
```

If no main function is defined, the program wraps all top-level code in a main function. A `let` or `var` written there belongs to that code, so a function the file declares cannot read it (`MER_TYP_095`); a value every function reads is declared `const`.

A `main` without a return type ends with exit status 0, and a bare `return` anywhere in it ends the program there with the same status. `return n` sets the status to `n`; a `main` declared `fn main() int` must return a value on every path.

`main` takes no parameters, and returns nothing or an integer: any integer width is accepted, and the operating system keeps the status's low byte. A program reads its command-line arguments while it runs, through `Args` in `system.os`. A `main` declaring a parameter or returning anything else is refused (`MER_TYP_084`). Only the program's own top-level `main` is its entry point; a method, a nested function or an imported module's function named `main` is an ordinary function.

---

## Control Flow

### If / Unless

```miri
if x > 10
    print("Large")
else if x > 5
    print("Medium")
else
    print("Small")

unless x == 0
    print("Non-zero")

// Ternary operator
let result = "Large" if x > 10 else "Small"

// Same, but with inline if
let result = if x > 10: "Large" else: "Small"
```

A block-valued `if` or `unless`, whose branch values are the last lines of indented blocks, may stand wherever an expression may outside brackets, as a block `match` may, in prefix form (`return if c` with its branches indented below; with nothing indented below, `return if c` is a guarded `return`) or postfix form (`let v = 3 if c else` with its alternative indented below).

### Loops

```miri
// For loop
for x in 1..10
    println(f"{x}")

// While loop
while x > 0
    x -= 1

// Do-While loop
do
    x -= 1
while x > 0

// Until loop
until x == 0
    x -= 1

// Forever loop
forever
    print("Infinite")
```

A loop whose condition never stops it (`forever`, `while true`, `do … while true`, `until false`) and that no `break` of its own leaves ends only by `return`, so control never reaches the line after it: a function may end in one with no value after it, a `match` arm or `if` branch ending in one supplies no value, and a `@diverges` body may end in one. A `break` leaves the innermost loop around it, so one inside a nested loop or a lambda does not count; any other `break` in the body, `while let` included, makes the end reachable, and a function declaring a return type then needs a value after the loop (`MER_TYP_054`).

```miri
fn first_square_above(limit int) int
    var n = 0
    while true
        if n * n > limit: return n
        n += 1
```

### Ranges

`a..b` covers the values from `a` to, but not including, `b`; `a..=b` includes `b`. Range syntax builds a `Range<T>`, a struct the prelude declares with three public fields, in this order: `start T`, `end T` and `inclusive bool`. The name is reserved for it, so a program cannot declare a type of its own called `Range`, and written as a type it names its element: `Range<int>` (a bare `Range` is refused for its missing type argument, and there is no lowercase `range`).

A range is an ordinary struct. Its fields are read like any struct's (`r.start`, `r.end`, `r.inclusive`) and written through a `var` binding; it can be constructed by its fields, and it is compared and hashed by them, so `Range(start: 0, end: 3, inclusive: false) == 0..3` is `true` and a range can be a set element or a map key.

```miri
let r = 2..=5
println(f"{r.start} {r.end} {r.inclusive}")   // 2 5 true

var q = 0..3
q.end = 5
for i in q
    print(f"{i}")                             // 01234
```

`for i in r` runs from `start` toward `end`, stopping before `end`, or after it when `inclusive` holds, stepping to each next value. A range of integers runs the way its values say: `2..5` runs 2, 3, 4, `5..2` runs 5, 4, 3 and `5..=2` runs 5, 4, 3, 2, and bounds known only at run time are compared when the loop starts; a range of any other type runs up, from `start` while it sorts before `end`. It steps through a range of any `Steppable` type: the integers add or take away one; a one-character `String` steps by Unicode code point, skipping the surrogates U+D800 to U+DFFF, so `for c in 'a'..='e'` runs `a` to `e`; and a class implementing `Steppable` steps through its own `successor()`, with its `compare` saying when the end is reached. An inclusive range leaves once it has run at its end, before asking for a successor, so a range ending at its type's last value never steps past it. Before the first pass the loop asks `steppable()` of the start and then the end: a string bound must be exactly one character, which a bound written as a literal is checked for when the program is compiled (`MER_TYP_086`), and a bound computed at run time for which `steppable()` is false stops the program before the body runs (`MER_RT_019`). A range of any other type cannot be stepped and is refused (`MER_TYP_086`): a float has no next value, so loop over integers and scale them (`for i in 0..n` then `let x = start + (i as float) * step`); `bool` has no successor, so walk `[false, true]`; and a generic body looping over a range of its parameter `T` bounds it, `fn walk<T implements Steppable>(a T, b T)`, or is refused where it is written. `forall` holds a range to the same rule (`MER_TYP_086`), and since it hands out its passes as independent integer indices it also refuses a range stepped through `successor()`, such as a `String` or class range, which is reached only one value after another (`MER_TAR_005`); loop over that with `for`. A `forall` covers its range as a set of indices, which runs upward and holds no negative index. A range the compiler sees, its bounds literals, `const`s or arithmetic on them, is refused when it runs downward (`forall i in 5..2`, whose repair is the same indices upward, `3..6`), when it holds a negative index (`-2..5`) and when it has no values (`0..0`, `n..n`) (`MER_TAR_005`). Bounds computed at run time are checked before the first pass, or the launch: a start past the end (past the end plus one for `..=`) or a start below zero in a range that covers it stops the program (`MER_RT_023`), while an equal pair (`0..n` with `n` zero) runs no pass. The passes of a `forall` are independent and run in no promised order, on the host as on the device. Inside a `forall` or `gpu frame` body, `return` ends that index's pass, not the enclosing function, and takes no value (`MER_TAR_005`). `break` and `continue` are refused there (`MER_TAR_005`), since the body is one index's pass and not a loop; inside a `for` or `while` nested in the body they control that loop. Membership needs only an order, not a step, so it works on float and `bool` ranges too: `x in r` holds for exactly the values a `for` over `r` would visit, the order of the two ends giving the direction for every element type. When `r.start` is not after `r.end` it holds when `r.start <= x` and `x < r.end` (`x <= r.end` when `r.inclusive`); when `r.start` is after `r.end` it holds when `x <= r.start` and `r.end < x` (`r.end <= x` when `r.inclusive`), so `4 in 5..2` and `2 in 5..=2` are `true` and `2 in 5..2` is `false`. It does so for any element type `<` orders: the numbers, `bool`, `String`, a type implementing `Comparable`, whose `compare` answers both comparisons, and a tuple of any of these, ordered element by element. It accepts exactly the operands those comparisons accept, and an element or value type without an ordering is refused (`MER_TYP_075`). Written with range syntax on the right, `x in a..b` is the same test of `a` and `b`: `x`, `a` and `b` are each evaluated once, left to right, and no range value is built, so the test is the same inside a `gpu forall` kernel. The ends are then compared, `end < start` asked of the end, to learn the direction; then the start is asked about `x`, and when it already rules `x` out the end is not compared. Inside a kernel only numbers have an ordering, so a membership test over a range of anything else is refused there. A range value itself has no device layout: binding one inside a kernel, passing one to a `gpu fn`, making one `gpu`-resident or iterating one with `gpu forall` is refused.

### Inline Control Flow

```miri
if x > 10: print("Large")
for x in 1..10: println(f"{x}")
while x > 0: x -= 1
forever: print("Spinning")
```

---

## Pattern Matching

```miri
match x
    1: print("One")
    2 | 3: print("Two or Three")
    x if x > 10: print("Large")
    _: print("Other")
```

Inline match:

```miri
match x: 1: "One", 2: "Two", _: "Other"
```

A `match` read as a value — bound, returned, passed, or ending a function that declares a return type — has the type its arms agree on, and an arm yielding a different type is refused (MER_TYP_002). Where the place reading it declares a type, the arms need not agree among themselves: each is held at the declared type, as a value written there alone would be. So under a declared `int?` the arms `1` and `None` are `Some(1)` and `None`, under an `i64` an `i32` arm is widened, and under a base class or a trait two different subclasses meet. An arm that place cannot hold is refused at the arm. The same rule decides the branches of an `if` with an `else` read as a value. A `match` whose value nobody reads is a statement, as an `if` is: each arm's value is discarded where it is produced, so the arms may end in values of different types, and a `match` or `if` ending one of its arms is read by nobody either. An arm still may not discard a value whose type must be used. An `if` with an `else` that ends an arm of a `match` read as a value supplies what its branches end on, and a branch ending on an assignment supplies nothing — an assignment has no value — so it is refused (MER_TYP_103): end the branch on the value it should yield, after the assignment.

```miri
match items.length() > 1
    true: items.remove(1)          // bool, discarded
    false: items.remove_at(0)      // int?, discarded
```

### Enum Destructuring

```miri
enum Wrapper
    Value(int)
    Empty

let w = Wrapper.Value(42)
match w
    Wrapper.Value(n): print(f"{n}")
    Wrapper.Empty: print("empty")
```

### Tuple Destructuring

```miri
let t = (10, 20)
let sum = match t
    (a, b): a + b
```

### Nested Patterns and Alternatives

A variant or a literal written inside another pattern is a further test the arm must pass, at any depth. String and float literals compare by value and a regex literal must match the string. A name that names a `const` in scope, declared or imported, compares the value with that constant as its literal would, at any depth and in any alternative; a `const` holding an array, or a tuple holding one, compares element by element, as `==` does, and the arm is refused where `==` would be. In an arm of several patterns each pattern compares its own constants, so a name the arm binds is the one the pattern that compared equal bound. Any other name binds the value. A float written in a pattern, or a `const` declared without a type and bound to one, takes the width of the place it is matched at, as it does beside `==`: over an `f32`, `1.1:` matches the `f32` nearest 1.1, one past the largest `f32` is refused (`MER_TYP_105`), and in device code the width is the 32 bits a kernel holds. A `const` declared with a type keeps it, so one declared `f64` is refused over an `f32` (`MER_TYP_062`), as storing it there is. An arm matches what `==` says is equal, so `0.0:` matches `-0.0` and no arm matches NaN. Where the place a pattern is matched at holds an optional, a literal, a regex literal, a constant or a variant of another enum written there compares with the value the optional holds, as it would inside `Some`: `5:` over an `int?` is the arm `Some(5):`, and `Shape.Dot:` over a `Shape?` is `Some(Shape.Dot):`, while `None`, `_` and a binding match the optional itself.

```miri
match o
    Some(Shape.Circle(s)): print(f"circle {s}")
    Some("a"): print("the string a")
    Some(_) | None: print("anything else")
```

The alternatives of an arm, `A | B`, are tried in order, and the arm is taken by the first one that matches. Every alternative must bind the same names, each at the same type, so the body reads the same names whichever one matched (MER_TYP_062). `_` binds nothing.

```miri
match p
    Pair.Left(n, s) | Pair.Right(s, n): print(f"{n} {s}")
```

---

## Strings

```miri
let s = "Hello"
let name = "Miri"
let f = f"Hello, {name}"
```

A backslash starts an escape, and a string knows nine: `\n` (newline), `\t`
(tab), `\r` (carriage return), `\\` (a backslash), `\0` (the zero character),
`\'` and `\"` (a quote), and `\{` and `\}` (a brace an f-string would otherwise
read as an interpolation). Any other escape is refused where it is written
(MER_LEX_014): write `\\` for a backslash itself. There is no code-point
escape; `String.from_code_point(n)` builds the character. A regex literal
(`re"\d+"`) keeps its own escapes, which belong to the pattern.

An interpolation may end in a format spec after `:`, written as in Python:
`[[fill]align][0][width][.precision][type]`.

```miri
let x = 3.14159
let n = 255
println(f"{x:.2f}")      // 3.14
println(f"[{n:6}]")      // [   255]  numbers align right, everything else left
println(f"[{'ab':*^6}]") // [**ab**]  `<`, `>` or `^`, with an optional fill before it
println(f"{-5:04}")      // -005      `0` pads a number with zeros after its sign
println(f"{n:x} {n:08b}") // ff 11111111
```

- **Precision** needs type `f`: `{x:.2f}` writes two digits after the point, and
  an integer is written as a float (`{5:.1f}` is `5.0`). `{x:.2}` is refused,
  because Python reads it as significant digits and Rust as decimals.
- **Radix** — `d`, `x`, `X`, `b`, `o` — writes an integer of up to 64 bits, its
  sign before the digits (`-255` is `-ff`); an unsigned value keeps its
  magnitude. A float is converted with `as int` first.
- **Width** pads any interpolated value, by the text it would otherwise
  interpolate as. A width is at most 1000 and a precision at most 100.
- The spec is the text after the interpolation's last `:` outside brackets and
  string literals. The colons of an inline `if c: a else: b` stay part of the
  expression, and so does a `:` followed by whitespace.

A spec that cannot format its value is refused at compile time (MER_TYP_082).

A string's characters are fixed when it is built: `s[0] = "x"` is refused (MER_TYP_042). Build a new string — with `replace`, slicing or an f-string — and assign it to a `var`.

### Pieces and lines

`s.split(sep)` returns a `[String]` of every piece between the occurrences of
`sep`. `s.pieces(sep)` gives the same pieces one at a time, and `s.lines()` the
lines; neither builds a list, so walking a large text holds one piece at a time.

```miri
for line in text.lines()
    for field in line.pieces(",")
        println(field)
```

- `pieces(sep)` yields exactly what `split(sep)` returns: empty pieces are kept,
  a text without `sep` is one piece, `""` is one empty piece, and an empty
  `sep` yields the characters (none for `""`).
- `lines()` ends a line at `"\n"` and drops one `"\r"` just before it. The final
  `"\n"` ends the last line rather than starting an empty one, and `""` has no
  lines. It differs from `split("\n")` in exactly those places: `"a\n"` is one
  line but splits into `["a", ""]`, `"a\r\nb"` gives `"a"` where `split` gives
  `"a\r"`, and `""` has no lines where `split` gives `[""]`. A `"\r"` not
  followed by `"\n"` stays in its line.
- Both are `Indexed<String>`: the pieces are counted when the value is made, and
  `element_at(i)` builds piece `i` as a new string. Neither writes the value, so
  a function it is lent to reads it. Reading in order resumes from the previous
  piece, so a `for` loop walks the text once;
  reading an earlier piece walks again from the start. An index outside
  `0 <= i < length()` is an index-out-of-bounds error at run time.

### Finding characters

`s.index_of_any(chars, start)` returns the character index of the first
character at or after `start` that is one of the characters of `chars`, or
`None`. A negative `start`, one at or past `length()`, or an empty `chars`
finds nothing rather than stopping the program, as `code_at` does. Resuming
from the last match plus one walks the text once in total.

```miri
let entry = "key=value; next"
entry.index_of_any("=;", 0)   // Some(3)
entry.index_of_any("=;", 4)   // Some(9)
"café!".index_of_any("!", 0)  // Some(4): a position counts characters
```

---

## Structs

Structs are value types with named fields.

```miri
struct Point
    x int
    y int

let p = Point(x: 10, y: 20)
println(f"{p.x}")
```

Structs with mixed-type fields, including managed types:

```miri
struct User
    name String
    age int

let u = User(name: "Alice", age: 30)
```

Structs can be passed to and returned from functions:

```miri
fn offset(p Point, dx int, dy int) Point
    Point(x: p.x + dx, y: p.y + dy)
```

A struct of at most 128 bytes is held in place wherever it lives — a local, a field, a list element — with no allocation of its own. When every field is a primitive, assignment copies its bytes and counts nothing; a managed field (a string, a collection, a class instance) is one word among them, and a copy takes a reference to what it holds.

Every struct is a value, whatever its fields hold. Binding one to a second name, passing it to a function or capturing it in a closure gives the receiver a value of its own, so a write through one name is never seen through another:

```miri
var b = User(name: "Alice", age: 30)
let f = fn() int: b.age
var c = b
c.age = 31
b.age = 40
println(f"{f()} {b.age} {c.age}")   // 30 40 31
```

Two copies of a struct share what its managed fields hold until one of them writes: the write copies a list, string or other value that anything else still holds before changing it (copy on write). `a.inner.count = 1` writes `a`'s own bytes and copies nothing, and `a.items.push(4)` copies a shared `a.items`. A struct larger than 128 bytes, and one that holds itself, is a counted block the two copies share, which the write copies the same way, outermost first. A class instance on such a path is a reference and is never copied; a struct or collection held in one of its fields is.

A struct declares each field once (MER_TYP_098).

A struct holds data and nothing else: it declares no methods, implements no traits and has no drop hook (MER_TYP_058). Behaviour belongs on a class, or in a function that takes the struct; a type that must run code when it is released is a class. What a struct supports is derived from its fields — `==` and `hash()` compare and hash them, and a struct whose every field is accelerable may be `gpu let`/`gpu var` with no marker.

The vectors of `system.gpu.vector` read their leading components as one shorter vector of the same component type, `v.xy` and `v.xyz` of a `Vec4` and `v.xy` of a `Vec3`, a new value no write lands in (`MER_TYP_042`), and their constructors take a shorter vector first, then the components it lacks: `Vec4(v3, w)`, `Vec3(v2, z)`, `Vec4(v2, z, w)`. No other swizzle is a field (`MER_TYP_033`).

---

## Enums

Enums support variants with and without associated data.

```miri
enum Color
    Red
    Green
    Blue

enum Shape
    Circle(float)
    Rect(float, float)
    None
```

Construction and matching:

```miri
let s = Shape.Circle(3.14)

match s
    Shape.Circle(r): println(f"radius: {r}")
    Shape.Rect(w, h): println(f"{w} x {h}")
    Shape.None: println("none")
```

An enum declares each variant once, whatever the payloads: a second `Circle` beside `Circle(float)` is refused where it is written (MER_TYP_038).

An enum whose variants carry no payload converts to the position of its variant with `as`, to any integer type, on the host and in device code: the position is the order the declaration writes the variants in, from `0`, so `Color.Green as int` is `1` and `SIZE[c as int]` reads a table by colour. An integer type that cannot hold the last position is refused as the target (MER_TYP_063), so `t as u8` on an enum of 300 variants names a wider type such as `u16` instead of wrapping. The way back is the cast to the enum's optional: `n as Color?` is `Some` of the variant at position `n`, at any integer width, and `None` when no variant is there, a negative number included, so it never traps; device code holds no optional, so it is refused there. `n as Color` is refused (MER_TYP_063), since not every number is a position, with the repair `n as Color?` and a match on `None`; so is `as` to or from an enum whose variants carry payloads, such as `Shape`, whose values are more than a position.

The position is also the number a value of an enum stores, in a field, a device buffer or a web bundle. Zeroed storage of an enum without payloads therefore holds the variant declared first: each element of `Array<Color, 4>()` starts as the first colour, and so does a `Color` field of a zeroed struct. An enum whose variants carry payloads has no zeroed value, so the sized constructor refuses it (MER_TYP_052).

---

## Tuples

Tuples are fixed-size, heterogeneous collections accessed by index.

```miri
let t = (1, "hello", true)
println(f"{t[0]}")   // 1
println(f"{t[1]}")   // hello
```

Two tuples of one type compare with `==` element by element, and order with `<`, `<=`, `>` and `>=` when every element orders: the first pair of elements that do not tie decides (see `Comparable`). So a list of `(priority, item)` pairs sorts by priority, then by item.

A tuple's elements are fixed when it is built: `t[0] = 5` and `t.0 = 5` are refused (MER_TYP_042). To change one, build a new tuple and assign it to a `var`: `t = (5, t.1)`. Binding a tuple to a second name therefore never lets a write through one name be seen through the other.

A tuple whose elements all have one type is homogeneous. Only a homogeneous tuple can be walked by a `for` loop, indexed by a computed value (`t[i]`), sliced, or given the methods of `system.collections.tuple` (`length`, `element_at`, `contains`, `index_of`, `first`, `last`, `is_empty`), which a tuple reaches without an import, as a list literal reaches its own. Elements share a type only when their types are the same type: with `a` an `i32`, `(a, 2, 3)` mixes `i32` and `int` and is not homogeneous, though each value would fit the other. A `for` loop over a tuple that is not homogeneous is refused (MER_TYP_083); its elements are read by position (`t.0`, `t.1`) instead.

```miri
let t = (1, 2, 3)
for x in t
    println(f"{x}")
println(f"{t.length()} {t.contains(2)}")   // 3 true
```

Tuples support destructuring in match expressions:

```miri
let pair = (10, 20)
let sum = match pair
    (a, b): a + b
```

A binding destructures a tuple when its target is a parenthesised list of names, one per element: `let (q, r) = divide(17, 5)` binds `q` to the first element and `r` to the second. The value is evaluated once. Each name is a binding of its own, immutable after `let` and mutable after `var`; `_` binds nothing, and a part may itself be parenthesised to take a nested tuple apart. The value must be a tuple with exactly as many elements as the target names, and no name may appear twice in it (MER_TYP_062, MER_TYP_064). A `const`, a field and a `gpu let` bind one name.

```miri
let (q, r) = divide(17, 5)
var (low, (high, _)) = (1, (10, 0))
```

A `for` loop's variable destructures each element the same way. Without parentheses, a second name is always the index or the value (see Iteration), whatever the element's type:

```miri
let pairs = List([(10, 20), (30, 40)])
for (first, second), index in pairs   // 10 20 0, then 30 40 1
    println(f"{first} {second} {index}")
for pair, index in pairs              // pair is the whole tuple
    println(f"{pair.0 + index}")
```

---

## Collections

### Array

Fixed-size, stack-friendly collection. Type syntax: `[T; Size]`.

```miri
use system.collections.array

let nums = [1, 2, 3]
let first = nums.element_at(0)
println(f"{nums.length()}")
```

Methods: `length`, `element_at`, `set`, `is_empty`, `first`, `last`, `contains`, `index_of`, `reverse`, `sort`.

`x in a` is `a.contains(x)`: it compares elements with `==`.

Two arrays are equal under `==` when they hold equal elements in the same order; two lists likewise, and lists of different lengths are never equal. An array or list of elements `==` cannot compare cannot itself be compared.

### List

Dynamic, growable collection. Type syntax: `[T]`.

```miri
use system.collections.list

var items = List([1, 2, 3])
items.push(4)
println(f"{items.length()}")
```

Methods: `length`, `element_at`, `get`, `set`, `push`, `pop`, `insert`, `remove`, `remove_at`, `clear`, `is_empty`, `first`, `last`, `contains`, `index_of`, `last_index`, `reverse`, `sort`.

`x in l` is `l.contains(x)`: it compares elements with `==`, so a class's own `equals` decides, and a class with none is refused (MER_TYP_101).

### Map

Key-value collection. Type syntax: `{K: V}`.

```miri
use system.collections.map

let scores = {"Alice": 95, "Bob": 87}
println(f"{scores["Alice"]}")

var m = {"x": 1}
m["y"] = 2
```

Methods: `length`, `get`, `set`, `contains_key`, `remove`, `clear`, `is_empty`, `clone`, `filter`, `map`, `reduce`.

A map is iterated directly: `for k in m` visits each key, and `for k, v in m` each key with its value, in an unspecified order. No entry has a position, so a map has no `element_at` (MER_TYP_033).

The `get` method returns an option type (`V?`) — use pattern matching to handle missing keys safely.

Two maps are equal under `==` when they hold the same keys, each with a value `==` calls equal, whatever order the entries went in; maps of different sizes are never equal. A map whose values `==` cannot compare cannot itself be compared (MER_TYP_002).

Two keys are the same key when `==` says so: strings match by content, arrays and lists match element by element, a class matches through the `equals` it writes, inherits, or has generated by implementing `Equatable`, and never matches a key of another runtime class (see `Equatable`), and a value type matches by value. A class with no `equals` at all is refused as a key and as a set element (MER_TYP_101), as `==` on it is. A float key matches by the number it holds: `-0.0` and `0.0` are one key, and every NaN is one key — a NaN never equals itself under `==`, but a NaN stored in a map or set can be found and removed again. A type `==` cannot compare — a function value, or a type holding one — is refused as a key, and as a set element (MER_TYP_002). Keys are placed by their `hash()`, which agrees with `==`: two keys `==` calls equal hash alike. A type that writes its own `equals` must write a `hash` beside it, and a class whose `equals` is generated implements `Hashable` for a generated one (see `Hashable`); one that does neither is refused as a key, and as a set element (MER_TYP_079).

### Set

Unordered collection of unique elements. Type syntax: `{T}`.

```miri
use system.collections.set

let s = {1, 2, 3}
if 2 in s
    println("found")
```

Methods: `length`, `add`, `contains`, `remove`, `clear`, `is_empty`.

A set is walked with `for x in s`, in an unspecified order. No element has a position, so a set has no `element_at` and no index (MER_TYP_033).

The `in` operator checks set membership.

Two sets are equal under `==` when they hold the same elements, whatever order they went in; sets of different sizes are never equal.

Elements are matched the way map keys are: two elements are the same element when `==` says so, so adding a string whose content the set already holds leaves the set unchanged.

### Iteration

All collections support `for..in` iteration:

```miri
for item in items
    println(f"{item}")
```

`for` walks a value whose type implements `Iterable<T>`, or steps a range. `Iterable<T>` requires one method, `iterator() Iterator<T>`, and an `Iterator<T>` hands out one element per `next() T?`, then `None`. How a loop walks the value depends on which trait it implements:

- **By position.** A value implementing `Indexed<T>` — a list, an array, a homogeneous tuple, a string, a queue, a stack, or a class of the program — is walked from index 0 while the index is below its `length()`, reading each element with `element_at`. A second loop variable, `for x, i in xs`, is the index, whatever the element's type: over a list of tuples, `x` is the whole tuple, and `for (a, b), i in pairs` takes it apart. `Indexed<T>` extends `Iterable<T>` and supplies its `iterator()`.
- **Through its iterator.** Any other `Iterable` — a set, a map, or a class of the program — is asked for its `iterator()` once, before the first pass, and the loop runs a pass for each element `next()` returns. A second loop variable, `for k, v in c`, reads the iterator's `Entries.value()` after each `next()`: a map's value for its key. `iterator()` is called as a written `c.iterator()` is, so a subclass's override is the one that runs. A loop naming a second variable is refused (`MER_TYP_030`) unless the compiler can show the iterator implements `Entries`: every `iterator()` the loop can reach — the class's own and every subclass's override — must return instances of one class that implements it. A set's iterator does not, nor does an `iterator()` returning more than one class. Device code walks only by position: a loop through an iterator inside a `gpu fn` or a `gpu forall` body is refused (`MER_TAR_008`).

A class reading its elements with `length` and `element_at` implements `Indexed<T>`; one that declares them under `Iterable<T>` is refused and told so (`MER_TYP_057`).

A loop that only reads its binding walks the collection as it was when the loop began: a collection is a value, so a write to it inside its own loop copies it, and the loop goes on over the elements it started with. A loop that writes through its binding walks the collection itself, and a write that would change it while the loop runs is refused ([Calls Lend](#calls-lend)).

---

## Option Types

Option types represent values that may or may not be present. Denoted with `?` suffix.

```miri
let x int? = None
let y int? = 42
```

Where no type is declared, the elements of one literal and the branches of one `if` or `match` agree on the type of the first that names one, or, where that type does not hold the others, on the first type among them that does. A subclass beside its base class agrees on the base, and a narrower number beside a wider one on the wider width, in either order: `[b, a]` holds `A` values as `[a, b]` does, `[i, n]` with `i` an `i32` and `n` an `int` holds `int` values, and `f if c else d` with `f` an `f32` and `d` a `float` is a `float`. A declared type still decides alone, so an `f32` return refuses a `float` branch. Two classes neither of which holds the other agree on the nearest base class both extend (`[b, c]` with `B` and `C` extending `A` holds `A` values, as `b if k else c` is an `A`), and are refused where they share none. A bare value is held by an optional of its type as that optional's `Some`, so `[Some(2), 7]` and `[7, Some(2)]` both hold `int?` values, `Some(7)` among them, and `7 if c else Some(2)` is an `int?`. Where no one value's type holds the others, their types join position by position: `[(7, 1), (Some(2), 1)]` holds `(int?, int)` values and `[(Some(1), 2), (3, Some(4))]` `(int?, int?)` ones, and `[[7], [Some(2)]]` `[int?; 1]` ones, each tuple or collection literal built at the joined type, while a tuple or collection value read from elsewhere keeps its own layout and is refused beside a wider one. Where that join would convert a value read from elsewhere, a tuple or collection literal or a generic struct construction built from written numbers is instead built at the type of the sibling that holds every value, as it would be were that type declared: with `t` an `(f32, f32)` and `place` a `Vec2<f32>`, `[t, (1.0, 2.0)]` holds `(f32, f32)` values and `place if c else Vec2(7.0, 8.0)` is a `Vec2<f32>`, in either order, and a written number that width cannot hold is refused naming it. A bare number is no such literal, so `f if c else 2.0` is still a `float`. A value read from elsewhere inside a literal is held as anywhere else: `[[x], [Some(2)]]` and `List<int?>([x])` store `x` as `Some(x)`, and a value no layer of the element type holds as it is (`List<i8?>([x])` with `x` an `int`) is refused at that element. The order the values are written in never decides whether a program is accepted. A bare `None` names no payload, so beside bare values alone it is refused: write them as `Some(..)` or declare the type.

### Unwrapping with `if let`

```miri
fn greet(name String?)
    if let Some(s) = name
        println(f"Hello, {s}")
```

### Matching

```miri
let val int? = 10
match val
    Some(n): println(f"got {n}")
    None: println("nothing")
```

### Coalesce operator

```miri
let x int? = None
let y = x ?? 42
```

The type checker rejects direct use of option types without an explicit check — preventing null pointer errors at compile time.

---

## Type Aliases

Type aliases create semantic names for existing types.

```miri
type ID is String
type Pair is (int, int)
type IntArray is [int; 3]
type ScoreMap is {String: int}
```

Aliases are transparent to the type checker and codegen — they are fully interchangeable with their underlying type.

### Type Sets

A type set names several types joined by `or`. It bounds a type parameter: each call binds the parameter to exactly one member.

```miri
type Real is f32 or float

fn sq<T is Real>(x T) T              // a named set as the bound
    return x * x

fn cube<T is f32 or float>(x T) T    // a set written in the bound itself
    return x * x * x

fn half(x Real) Real                 // the shorthand: fn half<T is Real>(x T) T
    return x * 0.5

fn main()
    let a f32 = 1.1
    println(f"{sq(a)} {sq(1.1)}")    // 1.21 1.2100000000000002 — the result keeps the argument's type
```

A set name written as a parameter or return type is the shorthand for a type parameter that set bounds, and every use of the same name in one signature is the same parameter: `fn clamp(x Real, lo Real, hi Real) Real` takes and returns one type, so `clamp(a, 0.0, 1.0)` with `a f32` is an `f32`, and two arguments at different members (`add(an_f32, a_float)`) are refused as they would be for `<T is Real>(x T, y T)`. Different set names are different parameters, appended after those the function declares, in the order they first appear; written type arguments bind them in that order (`half<f32>(0.5)`). The shorthand is for functions: a method or a lambda cannot take a set. The body cannot name the parameter the shorthand introduces — there `Real` is still the set — so a body that needs to write the type uses the explicit form.

A set may hold another set, which contributes its members: `type Number is Real or int`. A parameter bounded by a set satisfies a bound that holds every one of its members, so a `Real` value passes on to a `Number` parameter, while a `Number` one is refused by a `Real` bound.

A set is never the type of a value: a binding, field, collection element, parameter of a lambda or method, or any other place a value's type is written is refused (`MER_TYP_080`), because no single representation holds every member. A call binding a type outside the set is refused at the call, naming the set's members (`MER_TYP_037`).

A set is imported like any other declared name: with its module, or by name (`use local.shapes.{twice, Real}`).

`system.math` declares `Real` as `f16 or f32 or f64 or float`, and its functions take it: `sin(a)` with `a f32` is an `f32` on the host and on the device, as `f32::sin` in Rust and the WGSL overloads are. `abs`, `min`, `max` and `clamp` also take integers. A number literal takes the width of the argument beside it, so `mix(0.0, 1.0, t)` is an `f32` when `t` is.

---

## Imports & Modules

Miri supports multi-file projects with a module system that resolves imports, enforces visibility across module boundaries, and detects errors.

### Import Syntax

```miri
// Import all public entities from a module
use system.io

// Selective import
use system.io.{print, println}

// Module aliasing
use system.collections.list as L

// Aliasing a selected name
use system.math.{sqrt as root}
```

### Local Modules

Files within a project are imported using the `local` prefix. The path maps directly to the file system relative to the project root.

```miri
// Imports from models/user.mi
use local.models.user

// Imports from utils/math.mi
use local.utils.math
```

### Standard Library Modules

Standard library modules are auto-discovered from the compiler's bundled stdlib path.

| Module | Contents |
|--------|----------|
| `system.io` | `print`, `println`, `eprint`, `eprintln` |
| `system.string` | String class with intrinsics |
| `system.collections.array` | Array methods |
| `system.collections.list` | List methods |
| `system.collections.map` | Map methods |
| `system.collections.set` | Set methods |

### Cross-Module Visibility

Visibility modifiers control which symbols are accessible from other modules:

| Modifier | Within module | From importing module |
|----------|--------------|----------------------|
| `public` | Yes | Yes |
| `private` | Yes | No |
| `protected` | Yes (class + subclasses) | No |

Top-level functions and classes are `public` by default. Fields and methods follow OOP visibility rules. Accessing a private symbol from another module produces a compile error. A name in a module's body means what that module declares or imports, a `private const` included: what the program imports, and what it declares under the same name, changes nothing there.

Importing a type is what lets a file write its name. A value of a type the file never imported — one a function it calls returns — is still read through that type's definition: `let f = make(); f.v` reads `v` without `use`-ing `Foo`, while `let f Foo = make()` needs the import. The members' own visibility applies as everywhere else.

```miri
// utils/helper.mi
public fn add(a int, b int) int
    a + b

private fn internal_detail() int
    42
```

```miri
// main.mi
use local.utils.helper

fn main()
    let x = add(1, 2)         // OK — add is public
    // internal_detail()       // Error — private to its module
```

A private type (class, struct, enum or trait) belongs to the module that declares it. Two modules may each declare a private type of the same name, and a program may declare a type of a name an imported module keeps private; each name refers to its own module's type. A private type's values never leave its module: a caller that would receive one — as a function's return or parameter, a field, a type argument, a closure type, `T?`, or a value bound by a pattern — is refused with "Type 'Helper' is not visible", just as if it had named the type itself.

### Namespace Collision Detection

Importing two modules that export the same name produces a compile error with suggestions for resolution (e.g., using aliased imports).

A module imported under an alias is a namespace: `M.f` names the `f` that module declares, whatever the program or another import calls `f`. Its names are also reachable unqualified, except one that something else — the program, or an earlier import — already declares; that name keeps its owner, and the alias is how the module's own is reached. Two modules declaring one name can therefore each be imported under an alias. A module's `private` declarations are never exported, so they collide with nothing.

### Circular Dependency Detection

If module `a.mi` imports `b.mi` and `b.mi` imports `a.mi`, the compiler reports the circular import chain with clear diagnostics.

---

## Memory Model

Miri manages memory with reference counting and inferred borrowing over copy-on-write values. Structs, tuples, collections and class instances are values: a second binding shares the blocks the first one holds until either writes, and the write copies a block that is still shared, so a write through one name is never seen through another. A class or enum with a `drop` hook is a resource with one owner, moved on assignment and released exactly once. Nothing is a reference; what must be reached from many places and changed through any of them is a handle into storage one owner holds. A call lends its arguments, and `out`, declared on the parameter and spelled at the call, is the only way a callee writes a caller's value: a `var` or a field or element of one, named once per call; a method is the object's business and may be called on any binding, writing through to a caller's argument, which is taken for the call and restored after it; a loop binding is the element it iterates. The compiler infers which callees keep an argument, which methods write their receiver, which locals borrow out of values the body owns, and which writes are already unique; it releases a value at its last use when nothing can observe the release and at scope end when a `drop` hook could, never later and never by a collector. A program that compiles cannot build a reference cycle, because nothing in it is a reference, and no construct keeps a block alive past its last holder, so nothing leaks; data crosses a task boundary by lending from a scope that outlives the task, or as a sole owner, so no count is ever touched from two threads. Device code carries no counts: a `gpu` binding owns one buffer, assigning it to another device binding moves it, assigning across residencies copies, and the buffer is released at its binding's last use, after the launches that used it. Because every allocation is named and every release is fixed, the compiler can state before a program runs the heap a program can hold where every size is a fact, name each allocation whose size is not, and prove whether a named function allocates at all. A bug traps; the environment's refusal, out of memory, a lost device, an exhausted stack, becomes a value only inside `try`, and nowhere else.

No annotation, lifetime or ownership mark exists beyond `out`. The rest of this section states each part of that paragraph as a rule.

### Values, Resources and Handles

Which of three kinds a value is follows from its type alone; nothing at a use site chooses it.

- **A value** is every struct, tuple, collection, string and class instance without a `drop` hook. A second binding shares the first one's storage until either writes, and the writer copies storage that is still shared before changing it, so a write through one name is never seen through another. A copy happens exactly when two live values must differ after a write.
- **A resource** is a class or enum whose release may run a `drop` hook, including a value that contains one: an optional, tuple, enum payload, collection or field holding a resource is a resource too. It has one owner, moves on assignment, and its hook runs exactly once, on every path.
- **Nothing is a reference.** A thing reached from many places and changed through any of them lives in an arena one owner holds and is named by a handle into it: identity is a slot in storage, never an address.

```miri
var a = [1, 2, 3]
var b = a            // a and b share one block
b[0] = 9             // b was shared, so it is copied first: a is still [1, 2, 3]
a = [4, 5, 6]        // the old block loses its last holder and is released
```

**Representation is the type's.** A value with only fixed-size, bitwise fields is plain bytes, copied on assignment. An aggregate (a struct, tuple or class instance) is stored inline wherever it lives (a local, a field, a list element), and its counted fields carry their own counts. Only what grows or is polymorphic is a separate counted block: a collection, a string, a trait-typed value, a recursive field (which the compiler boxes), and an aggregate larger than the inline size bound. A bitwise type has one layout, by rule: its fields in declared order, each at its natural alignment, little-endian. No attribute changes it, and reinterpreting bytes as such a type is a checked, zero-copy view that fails as a `Result` when the bytes do not fit the type, never as garbage.

### Calls Lend

A call lends its arguments: the callee reads them and the caller keeps them. The compiler infers, over the whole program, which callees keep an argument (store it, return it, capture it); only a resource argument the callee keeps is consumed by the call, and every other argument is still the caller's afterwards. A constructor is a call like any other: a class with `init` keeps what its `init` keeps and lends the rest, while a class without `init`, a struct and an enum variant are built from their arguments and keep every one. The rule is the same at the top level of a file as inside a function.

A **method is the object's business**: it may be called on any binding, `let` included. A method that writes its receiver, called on a parameter the function was lent, is a write through that parameter and follows the rule of every such write: it is refused unless the parameter is declared `out`, and the refusal names that repair. Called through a trait or a base class, a method writes its receiver when the body of any type implementing or extending it does. Called on a value of a type parameter, it is judged once for each type the function is compiled for: with `fn go<T extends Agent>(a T) int: a.step()`, `go(stone)` is accepted where `Stone.step` only reads, and `go(robot)` is refused at that call where `Robot.step` writes. A runtime function handed the parameter where its `@writes` names that argument is the same write. With `out`, the caller's value is taken for the call and restored after it, and the write is part of the function's type, so no write is ever lost and none is hidden from the caller.

A **loop binding is the element it iterates**: `for e in es` binds `es[i]`, and `for k, v in m` binds `v` to `m[k]`; a name a destructured variable binds is its part of the element, so in `for (a, b) in pairs` `a` is `pairs[i].0`. A method on `e` that writes its receiver, an assignment to `e` (`e = x`, `e += 1`), a store through it (`e.hp = 1`, `e[0] = 9`) and an `out` argument (`step(out e)`) all write that element; a map's key is never written, and its value binding, like `m[k]`, is no place an `out` parameter takes. Calling a method on `e` needs nothing of an `es` the function owns; where `es` is a parameter the function was lent, or a place in one, a method that writes `e` is a write through that parameter and needs it declared `out`. Every other write needs `es` to be writable — a `var`, an `out` parameter, `self`, or a field or element of one — and is otherwise refused, repaired by declaring `var es` or the parameter `out`. A loop over a value that is no place — a call's result, an iterator, an `Indexed` class read through `element_at` — has no element to write, so a body writing its binding is refused: the write would be lost. A range's numbers and a string's characters are computed as the loop goes, not stored, so its binding is never written. A body that only reads its binding may write the collection it walks: the loop holds the block it started with, and the write copies that block when it is still shared, so the loop sees the old contents and the write lands in the new ones, never reading a released element or skipping one.

`let` and `var` govern what this code assigns: rebinding, a field, an element. The compiler refuses, each with a repair that compiles:

- an assignment through a `let`, through a parameter the function was lent, or through an alias of either;
- a write nobody can read: a method that writes its receiver called on a temporary that is then discarded, a copy written and never read, and a write through the binding of a loop over a value that is no place;
- while a loop writes through its binding, a write in its body that changes the collection it walks: pushing onto it, removing from it, replacing it, handing it `out`, or replacing a value beside it at the level it is walked from (another row of the grid whose row the loop walks, unless two different constant indexes pick the rows), since the loop's index would no longer name the element it stands for. Collect the changes and apply them after the loop. A write to an element of the walked collection, or below one (`xs[0] = 5`, `row[0] = 1`), leaves the collection in place and is allowed;
- a call that lends a value containing a place the same call writes (`world.entities[0].strike(world)`, where `strike` writes its receiver and reads `world`), or that place itself (`c.absorb(c)`): the callee would read it as it was before the call. The path alone decides, a prefix being one whatever its indexes (`grid[i].cell.warm(grid[j])`). Pass the part the callee reads, or a value read before the call (`let before = world`). A sibling, a part of the receiver and an element that may be the same one (`bodies[i].apply(bodies[j])`) are read before the call, so the callee sees the value from then;
- a call that lends a resource a write of its own may release: a resource has no value from before the call. The write may be a method's to its receiver (`p.replace(p.held)`, where `replace` assigns `self.held`), an `out` argument's (`pool.conn.read(out pool)`) or one a closure written as an argument makes (`run(fn(): p.reset(1), p.held)`), and a resource such a closure captures is lent for the whole call. Two places are apart when they part at different fields or at different constant indexes of a list or an array (`ps[0].swap_from(ps[1].held)`), a constant being an integer literal or the name of a `const`; any other two indexes may be equal (`ps[i].swap_from(ps[j].held)`). Read what the callee needs before the call;
- a resource a `match` arm's pattern reads out of the matched value, used after the arm writes that value or a place containing it — an assignment, an `out` argument, or a method that writes its receiver — or handed to the call making that write: the binding borrows the payload and the write releases it. Use the binding before the write, or write after the match; a binding read only before the write stays a borrow to its last use, and a write to a sibling field leaves it standing. A payload slot bound `var` (`Some(var cur)`, `Some((var a, b))`) is the slot itself, so after the write every use of it is refused, whatever its type.
- reading the value of an assignment, plain or compound, whatever its target (`let y = (x += 2)`, `show(x = a)`, `p = q = 3`, `if done = true`, a function, lambda, branch or arm read as a value that ends on one): an assignment has no value, it only writes. Write the assignment on its own line, then read the target (`x += 2`, then `let y = x`); in a condition, `==` compares. An assignment standing as a statement, or ending a branch, an arm or a lambda whose value nobody reads, is accepted (MER_TYP_103).

### `out` Parameters

`out` is the only way a callee assigns to a caller's value. It is declared on the parameter and spelled at the call:

```miri
fn bump(n out int) int
    n = 99
    return 0

fn main()
    var n = 1
    let r = n + bump(out n)   // r is 1: the left operand was read before the call
    println(f"{n}")           // 99
```

- An `out` argument names a place rooted at a `var`: the variable itself, a field (`out p.x`), an element (`out grid[i]`), or a payload slot a pattern binds writable with `var` (`Some(var cur)`, `Some((var a, b))`).
- The place is taken for the call and restored on every exit from it, including an exit through `try`. While the call runs, the caller's place holds no value anyone can read.
- The write is part of the function's type. A function type declares it as a parameter does, `fn(n out int)`, or `fn(out int)` with no name, and a call through a value of that type spells `out` too. `fn(out int)` and `fn(int)` are different types and neither converts to the other, and a lambda declares its own parameter `out` whatever type it is stored at.
- A variable is written through at most one `out` path per call, and no other operand of the call may lend a value that contains that place. An operand naming a sibling field or an element that may be the same element reads the value from before the call, unless it is a resource, which has none and is refused where the write may release it.

```miri
fn twice(step fn(n out int), count out int)
    step(out count)
    step(out count)

fn add_two(n out int)
    n += 2

fn main()
    var k = 1
    twice(add_two, out k)
    twice(fn(n out int): n *= 3, out k)
    println(f"{k}")   // 45
```

### Release

When a value is released is fixed by the program text:

- A hook-free value: immediately after its last use on every path (after the loop when the last use is in a loop). Its release is unobservable, and the placement is fixed so peak memory is predictable from source.
- A resource (every value whose release may run a hook): where it is consumed, by `drop()`, a consuming call, a send or a reassignment; otherwise at the end of its owner's scope, in reverse order of declaration, after every statement of the scope. The owner is unique, so that release is the last one and the hook runs there, not later.
- A binding at the top level of a module the program imports: never a resource, since no scope there ends to release it. One whose type may reach a hook is refused where it is declared (`MER_OWN_013`); create the value inside `main` or the function that uses it. A program's own top-level code runs as `main`, and its bindings are released as `main`'s.
- A resource is never live across a call that may end the process: `exit` runs no hook, so a call that may reach a `@diverges("exit")` declaration, directly or through a helper, a trait or virtual call or a function value, is refused while the calling frame owns a value whose release may run one (`MER_OWN_014`). Release it with `drop()` first, or return the exit code from `main`. A method the runtime calls back (`clone`, `compare`, `equals`, `hash`) and a `drop` hook may not end the process at all. A trap still ends the process without hooks.
- Elements of a container: a `List` releases in index order; `Map` and `Set` in an order that is the same on every run of the same program but unspecified, so a program may not depend on it.
- A borrowed local: never; its owner's release covers it.
- A device buffer: with the host storage of its binding, ordered after every launch that used it.
- A field or element overwritten: the old value is released at the write (hook-free: there; hook-reaching: its hook runs there).
- Resources are held to scope end on purpose: a guard's purpose is its lifetime, and `drop()` and the operations that take a resource out of a container are the early exits. The cost is that a hook deep inside an aggregate holds the aggregate's hook-free fields with it; bind the hook-reaching part separately when a large hook-free field should go first.

This is the whole of what a program may observe about release. No pass adds a retain, release or copy the program did not name; passes move, merge or delete the ones it named.

### No Cycles, No Leaks

Reference counting cannot free a cycle, and a Miri program cannot build one. A cycle would need a write that stores, into a block, a value that reaches that block. Evaluating that value makes the block shared, so the write copies the block first and lands in the copy, which reaches the old block, which does not reach the copy. Every value graph is therefore acyclic, and reference counting frees an acyclic graph completely: `fns[0] = fn() int: fns.length()` closes no cycle, for a class instance as for a list.

A structure where one thing is reached from many places and changed through any of them (a graph, a doubly linked list, a scene with parent links, an entity table) keeps its nodes in an arena and links them by handle. A tree built bottom-up or grown by insertion is a value. Insertion walks down it by `out`: `Some(var cur)` binds the payload of the optional a `match` reads, not a copy, so a write through `cur` lands in the tree, and each node is built once, where it stays, with nothing copied on the way down:

```miri
struct Node
    value int
    left Node?
    right Node?

fn insert(root out Node?, v int)
    match root
        Some(var cur)
            if v < cur.value
                insert(out cur.left, v)
            else
                insert(out cur.right, v)
        None
            root = Node(value: v, left: None, right: None)
```

`var` binds a slot this way in the payload of any enum's variant, the library's (`Some`, `Result.Ok`) or the program's (`Shape.Circle(var r)`), and in each element of a tuple or payload of a variant that payload holds (`Some((var a, b))`, `Layer.Top(Shape.Circle(var r))`); a write through a slot of an enum or an optional another name shares copies it first, and a resource enum has one owner, so moving it ends its slots as a write does (`MER_OWN_011`). A slot inside a variant other than `Some` is refused for now when the matched value lies in a field of a class instance another binding may hold, judged through every slot and loop element it is reached by, and the repair binds a copy and writes the whole value back (`MER_TYP_062`). Each slot is a place of its own, so a write through one leaves its siblings standing, while a write to the matched value ends them all. The matched value must be writable, as an `out` argument must: `Some(var cur)` over a `let` is refused with the repair `var`, over a lent parameter with the repair `out` (`MER_TYP_042`), and over a value no binding holds, such as a call's result, it is refused because the write would be lost (`MER_TYP_062`). A cursor that must also move up, or stay on a node while others change, is a handle into an arena, not a payload binding.

A cursor over input, a parser's position for one, has a single owner: each helper that advances it declares it `out` and passes it on, so the one cursor moves and every call that moves it says so. A structure walked and written from many places at once is an `Arena<T>` with handles instead:

```miri
class Cursor
    public var at int
    fn advance()
        self.at += 1

fn blanks(text String, cursor out Cursor)
    while cursor.at < text.length() and text[cursor.at] == " "
        cursor.advance()

fn word(text String, cursor out Cursor) int
    blanks(text, out cursor)
    let start = cursor.at
    while cursor.at < text.length() and text[cursor.at] != " "
        cursor.advance()
    return cursor.at - start

fn main()
    var cursor = Cursor(0)
    let text = "ab  cde"
    println(f"{word(text, out cursor)} {word(text, out cursor)}")  // 2 3
```

A closure holds a copy of each value it captures, so a write to a captured value is refused (`MER_TYP_090`). To give a callback state it changes, pass the state as an `out` parameter of the function type, or make it a class whose method is called on a `var`.

### Failure

A bug traps on every target: an overflow or an out-of-range index stops the program and is never a value. A stale handle is never followed: the arena answers `None` or `false` for it, and `arena[h]` is accepted only where the compiler proves the handle live. The environment's refusal (out of memory, a lost device, an exhausted stack) becomes a `Result` inside a `try` region and stops the program at its site outside one. A recursion whose depth the compiler can prove exceeds the stack is refused when the program is compiled; a tail call never grows the stack.

### Devices

Where a value lives is named where it is bound: `gpu let` puts it on the device. Assigning across residencies copies, and that copy is the only synchronisation point; assigning one device binding to another moves the buffer. `swap(out a, out b)` from `system.memory` exchanges two values, and handed two `gpu var` arrays of one type and size it exchanges which buffer each name denotes, without copying an element or launching anything, so a step that reads one buffer and writes another is repeated by swapping the two after it; in a `gpu frame` it stands between the passes and takes effect in order, this frame and the following ones included. Nothing else exchanges two buffers, and no pair is found by its names: a frame that reads `x_a`, writes `x_b` and swaps neither is warned of (`MER_TAR_012`). Device code carries no counts. A kernel, and every function it calls, holds numbers, `bool`s, vectors and fixed-size arrays of those, structs and tuples whose every member is a number held in a 32-bit lane, a `bool`, such a vector or array, or another of these, and enums without payloads, held as their discriminant; it passes and returns all of them but the arrays by value. Any other value in it, such as a string or a struct holding an `f64`, is refused where it is written (`MER_TAR_008`), and a function only the host calls keeps it. A buffer may hold such structs when every field is an `i32`, `u32` or `f32`, a vector of one, a `bool`, an enum without payloads, or another such struct: the host lays the struct out as the storage buffer does, a `bool` in one byte and an enum at its tag's width, so a kernel reads and writes the fields of an element in place, and a struct with any other field is refused where the buffer is declared (`MER_TAR_007`). A kernel's threads never race: no element one thread writes is read or written by another thread of the same launch. The compiler proves it over the launch's ranges, comparing every write with itself and with every other access to its buffer; a write's index must use every thread coordinate, each scaled past the elements the coordinates below it span (`y * w + x` with `x` in `0..w`). A guard that compares every coordinate by `==` with a value every thread shares, joined by `and`, leaves one thread on the path where it holds, so `out[0] = v` is accepted inside `if i == 0`, in the `else` of `if i != 0`, in a `match i` arm `0`, and after `if i != 0: return`; that write is still compared with the kernel's other accesses. When every effect of a kernel (a buffer write, an atomic operation, a write through `out`) sits under such a guard and no thread outside it contributes anything, the threads the guard leaves out do nothing; the compiler warns (`MER_TAR_011`) and names the narrowed launch, `gpu forall i in 0..1` for `if i == 0` over `0..4`, but never narrows it itself; `miri fix --allow-risky` applies it where the narrowed launch gives the same result. Anything the proof cannot keep apart needs an `Atomic` element, `.reduce`, or a second buffer. A `gpu fn` cannot see its launch, so its accesses are proven at each launch, over the launch's grid and block: each dimension an index leaves out is a literal `1` there. A failed device bounds check sets a fault word the next transfer to the host reports; it never clamps.

### What the Model Does Not Provide

- **Layout control beyond the one rule.** There is no attribute that reorders, packs or pads a type; the bitwise layout above is the only one, and a type that must match a different wire format is read and written field by field.
- **Foreign functions with raw pointers.** A program reaches native code only through the runtime's declared intrinsics. When a program needs a C library the runtime does not wrap, the form it will take is a foreign signature carrying ownership the compiler checks (lent, owned, donated or `out` per argument, whether a pointer is retained after the call, and who owns returned memory), never a raw pointer in user code.
- **Allocators and kernels written in the language.** The runtime that allocates and launches is written in Rust.

---

## Classes

Classes are named types with fields, constructors, methods and single inheritance. A class instance is a value, like a struct: a second binding shares it until either writes, and a write through one name is never seen through another (see [Memory Model](#memory-model)). A class with a `drop` hook is a resource with one owner.

### Declaration

```miri
class Animal
    protected name String

    fn init(n String)
        self.name = n

    fn speak()
        println(f"I am {self.name}")
```

A field and a method may share a name, in one class or along its `extends` chain. A call reaches the method and a read without a call reaches the field, so a private field can sit behind a public accessor of its own name:

```miri
class Counter
    private var count int

    fn init(start int)
        self.count = start    // the field

    public fn count() int
        self.count            // the field

let c = Counter(start: 3)
c.count()                     // the method: 3
```

### Constructor

The `init` method is the constructor. Fields are initialized inside `init` via `self.field = value`. Instantiation uses named arguments matching the `init` parameters.

```miri
let a = Animal(n: "Buddy")
```

### Field Initializers

A field may declare the value it starts at. A field without a type takes the type of its initializer; a field with both must have an initializer of that type. The initializer runs again for every instance, so each instance gets its own value, and it runs before `init`, so `init` can read or replace it. In a class without `init`, a constructor argument that sets the field replaces the initializer, which then does not run. The initializer cannot read `self`.

```miri
class Crate
    var count = 7
    var label String = "crate"

let c = Crate()               // c.count == 7, c.label == "crate"
let d = Crate(label: "box")   // d.count == 7, d.label == "box"
```

### Every Field Is Set

An instance never holds a field nobody gave a value. Each field gets one from its initializer, from an assignment on every path through `init`, or, in a class without `init`, from the constructor argument named after it. Only an optional field (`T?`) may be left out: it starts at `None`. There is no zero value to fall back on, for numbers and strings included, so a field left out is a compile error (`MER_TYP_097`).

```miri
class Session
    var id int
    var name String
    var closed_by String?     // starts at None

    fn init(id int, named bool)
        self.id = id
        if named
            self.name = "named"
        else
            self.name = "guest"   // both paths set `name`
```

Until `init` has set every field, `self` can be used only to set a field or to read one already set. Calling a method on it, passing it on, or capturing it in a closure comes after the last field is set. A loop whose body may not run sets nothing, and a path that never reaches the end of `init`, such as one ending in `panic`, has nothing to set.

`super.init(...)` sets the fields the parent declares. When a parent `init` uses the whole of `self`, for example by calling a method the child may override, the child sets its own fields before the call. A class that inherits its `init` gives each field it adds an initializer, or declares an `init` of its own.

### Inheritance

Use `extends` for single inheritance. Subclasses inherit all fields and methods from the parent.

A class has one field of each name. Declaring a field a parent class declares is a compile error (`MER_TYP_098`), at the same type or another, and whether or not the parent's field is private. A subclass gives an inherited `var` field another starting value in its `init`.

```miri
class Dog extends Animal
    fn speak()
        super.speak()
        println("Woof!")
```

### `super` Calls

`super.method()` dispatches to the parent class implementation. `super.init()` chains to the parent constructor.

```miri
class Cat extends Animal
    fn init(n String)
        super.init(n)
        println("Cat created")
```

### Visibility Modifiers

| Modifier | Accessible from |
|----------|----------------|
| `public` | Everywhere (default for methods) |
| `protected` | Declaring class and all subclasses |
| `private` | Declaring class only |

```miri
class Counter
    private count int

    fn init()
        self.count = 0

    public fn increment()
        self.count = self.count + 1

    public fn value() int
        self.count
```

### Abstract Classes

Abstract classes cannot be instantiated. Abstract methods must be overridden in concrete subclasses.

```miri
abstract class Shape
    abstract fn area() float

class Circle extends Shape
    private radius float

    fn init(r float)
        self.radius = r

    fn area() float
        3.14159 * self.radius * self.radius
```

### Virtual Dispatch

When a variable is typed as a base class, method calls are dispatched at runtime via vtables to the correct subclass implementation.

```miri
let s Shape = Circle(r: 5.0)
println(f"{s.area()}")   // dispatches to Circle_area
```

---

## Traits

Traits define shared interfaces — a set of abstract (and optionally concrete) method signatures that classes can implement.

### Declaration

A trait contains method signatures. Methods without a body are abstract (required by implementors). Methods with a body are concrete (default implementations, overridable).

```miri
trait Greetable
    fn greet()

trait Printable
    fn to_string() String
        "object"   // default implementation
```

### Implementing Traits

Use `implements` to attach one or more traits to a class. The class must provide implementations for all abstract trait methods. An abstract class may leave one without a body: each concrete class extending it provides it, and a call on the abstract class reaches that body. A class extending one that implements a trait is also an instance of every trait that trait extends.

```miri
class Person implements Greetable
    fn greet()
        println("Hello!")
```

Multiple traits:

```miri
class SuperHero implements Runnable, Flyable
    fn run()
        println("running")
    fn fly()
        println("flying")
```

### Combining `extends` and `implements`

A class can extend a base class and implement traits simultaneously:

```miri
class Fish extends Animal implements Swimmer
    fn swim()
        println("swimming")
```

### Traits a Base Class Implements

A trait a class implements is implemented by every class that extends it. The subclass does not name it again: naming a trait an ancestor already implements, directly or through a trait that extends it, is refused (`MER_TYP_102`), and so is naming it at other type arguments, since a class implements a trait once. A trait method the base declares answers for the subclass: a `Length` compares equal through the `equals` a `Measure` declares, unless `Length` declares its own, and orders and sorts through the `compare` a `Measure` declares, which `Length` cannot replace (see `Comparable`).

A subclass may name a trait its base does not implement. Where that trait's default collides with a method the base declares with a body, the base's method wins: `class Child extends Base implements Named` runs `Base.name()`, not `Named`'s default `name()`, whether it is called on a `Child` or through a `Named`. The same base method satisfies an abstract `name()` the trait requires. A subclass that wants the default's behavior declares the method itself.

A method that overrides one taking `Self` keeps the base's parameter type — it may be handed any `Measure` — so the override spells it `other Measure`. Its return may narrow to the subclass.

A trait method whose return names `Self` (`clone`, `concat`, `repeat`) is the exception. The body a subclass would inherit builds the base class, not the subclass, so every class extending such a declaration declares the method itself — with a body, or `abstract` to leave it to its own descendants. A subclass that does not is refused (`MER_TYP_057`).

```miri
class Measure implements Cloneable
    value int

    fn init(value int)
        self.value = value

    public fn clone() Self
        return Measure(self.value)

class Length extends Measure
    unit String

    fn init(value int, unit String)
        super.init(value)
        self.unit = unit

    public fn clone() Self
        return Length(self.value, self.unit)
```

### Trait Inheritance

Traits can extend other traits using `extends`. Implementing a derived trait requires implementing all methods from the entire inheritance chain, and a class implementing it implements every trait in that chain: a class implementing `trait Ranked extends Comparable` orders under `<`, `<=`, `>` and `>=` and sorts in a `List` exactly as one naming `Comparable` would, and the same holds for `Equatable`, `Addable`, `Multiplicable` and `Cloneable`.

```miri
trait Shape
    fn area() float

trait ColoredShape extends Shape
    fn color() String

class RedCircle implements ColoredShape
    fn area() float
        3.14159 * 5.0 * 5.0
    fn color() String
        "red"
```

Multiple parent traits:

```miri
trait ReadWrite extends Readable, Writable
    fn readwrite()
```

### Default (Concrete) Methods

Traits can provide default method implementations. A class inherits a default only for a method no class in its `extends` chain gives a body; the class wins over the trait. A class runs, for any method:

1. the nearest class in its `extends` chain — itself first — that declares the method with a body;
2. otherwise a default a trait supplies: the nearest class's `implements` list first, in the order it lists them; each listed trait is searched breadth-first through the traits it extends, in the order each lists its parents, so a trait is asked before its parents and an earlier parent before a later one; then the next class up the chain;
3. otherwise the method has no body: an abstract class may leave it so, and a concrete class is refused.

When two traits supply the same default, the first one reached in that order wins; the collision is not an error. A class that wants a different body declares the method itself.

An abstract declaration in the chain does not block a default: a default fills an abstract method no class gives a body. The nearest declaration being abstract does shadow every body further up the chain, so a class that re-declares an inherited method `abstract` makes its concrete descendants supply one — their own, an intermediate class's, or a trait default. A call through a trait-typed receiver reaches the same body a call on the class does.

```miri
trait Logger
    fn prefix() String
        "INFO"

    fn log(msg String)
        println(f"[{self.prefix()}] {msg}")

class AppLogger implements Logger
    fn prefix() String
        "APP"
```

### The `drop` Hook

A class or enum may declare `fn drop(self)` (on a class, `fn drop()` means the same); a struct holds data only and may not. A class or enum with a hook is a resource: the hook runs exactly once, where the instance is consumed or at the end of its owner's scope. Releasing an instance through a trait-typed or base-class binding runs the hook of the instance's own class and releases its managed fields. A `drop` taking arguments, or a static one, is refused: the name belongs to the hook. A class finds its hook in the order every method follows: the nearest class in its chain declaring `drop`, else a trait default `drop`. So a subclass runs its base's hook, not a default `drop` a trait it implements supplies, and a subclass declaring its own `drop` runs only its own.

### `Self` Type

Inside a class or an enum, `Self` is that type. Inside a trait, `Self` is the class implementing the trait: a type parameter every trait declares without writing it, bounded by the trait itself. A trait's default is compiled once for each class that runs it, so in a default `self` and every value written `Self` are that class, and a method called on them is that class's own.

A class implements a trait method by writing itself wherever the trait writes `Self` — as `Self`, or by its own name at its own type arguments — however deeply it is nested: a trait's `fn walker() Walk<T, Self>` is implemented by `fn walker() Walk<String, Words>` in `class Words implements Seq<String>`. A parameter the trait types `Self` may also be written as a class the implementing class extends, which accepts every value the trait asks for. A trait's own name written in its signatures is a value of the trait type, not `Self`: a class implementing `fn bigger(other Shape) bool` takes any `Shape`, and writing `other Circle` there is refused (`MER_TYP_057`), since a caller holding two `Shape` values may hand it a `Square`.

```miri
trait SameAs
    fn same(other Self) bool

class Point implements SameAs
    var x int
    var y int
    fn same(other Point) bool
        self.x == other.x
```

A method read off a value reads `Self` at that value. On a class it is the class, so `a.pick(b)` with `a Point` takes and returns a `Point`. On a type parameter bounded by the trait it is the parameter, so with `a T` and `T implements SameAs`, `a.same(b)` takes a `T`, and two values of one parameter are always one class.

A value whose type is the trait holds some class implementing it, and does not say which. Through such a value (`MER_TYP_089`):

- a method with a parameter that names `Self` anywhere is refused, since nothing checks that the argument is the receiver's class;
- a method returning `Self` or `Self?` is called, and its result is a value of the trait type;
- a method returning `Self` inside another type (`List<Self>`, `Walk<T, Self>`) is refused, since that type is different for every class;
- an operator whose method takes `Self` is refused, so `==` on two `Equatable` values and `<` on two `Comparable` values are refused rather than compared by where the values live;
- the value does not stand for a type parameter bounded by a trait that has such a method, or extends one that does: `check(a, b)` with `fn check<T implements SameAs>(p T, q T)` and `a`, `b` declared `SameAs` is refused, as is `Pair<SameAs>` for `class Pair<T implements SameAs>`, and searching a `List<Equatable>`, whose `contains` compares with `==`. A trait whose methods only return a bare `Self` or `Self?` is still met by its own values.

`Self` written inside a function type in a signature (`fn apply(f fn(Self) int) int`) is read the same way. A class extending one that inherits a trait default may override the default only with the signature the base class's copy has, `Self` read as that base class, as for a method the base class declares itself.

The repair is the one a bounded parameter gives: take the values at one type parameter bounded by the trait, and each call is compiled for the class they share.

```miri
fn check(p SameAs, q SameAs) bool
    p.same(q)                      // MER_TYP_089: `p` and `q` may be different classes

fn check_one<T implements SameAs>(p T, q T) bool
    p.same(q)                      // one class, named at each call
```

### Standard Library Traits

The `system.ops` module defines built-in traits used by the language:

| Trait | Used for |
|-------|----------|
| `Equatable` | `==` and `!=` operators |
| `Hashable` | placing a value in a `Set` or as a `Map` key, consistently with `==` |
| `Comparable` | `<`, `<=`, `>` and `>=` operators |
| `Steppable` | `for x in a..b` over a range of the type's values |
| `Addable` | `+` operator |
| `Multiplicable` | `*` operator (repetition) |
| `Iterable` | `for x in collection` loops, through the value's `iterator()` |
| `Indexed` | `for x in collection` loops by position, through `length()` and `element_at()` |

`Equatable` declares one method, `equals(other Self) bool`, which `==` runs and `!=` negates. A class instance is a value with no identity to compare by, so `==` on a class runs the `equals` it writes or inherits, and a class with neither is refused wherever equality is used (MER_TYP_101): `==`, `!=`, `assert_eq`, `assert_ne`, `in`, `contains`, a set element, a map key, a list, array, tuple, optional, struct or enum holding such a class, and a generic body comparing a parameter, refused at the call binding it to the class. Comparing an optional with a written `None` (`node.next == None`) asks only whether a payload is there, runs no `equals`, and needs none. The repair is `implements Equatable`: a class that implements it and writes no `equals` gets one comparing every field, inherited fields included, each with `==`. A field `==` cannot compare, such as a function, refuses that generated `equals`, naming the field, and the class writes its own. On a class other classes extend, two values held at it may be instances of different classes: `==` first compares their runtime classes, is false when they differ, and only then runs the runtime class's `equals`. So every `equals`, written or generated, is handed only an instance of its own class, and a subclass value is never equal to a base value, even where the base's written `equals` would call the two equal. A subclass that writes no `equals` inherits a written one unchanged, or gets its own generated one comparing every field, inherited ones included. A subclass comparing fields of its own writes `equals(other Self)`, which may narrow the base's parameter because of that check, and composes the base's comparison with `super.equals(other)`, which runs the base class's body directly: `return super.equals(other) and self.tag == other.tag`. `x.equals(y)` on a class is `x == y`, the class check included, and so is `x.equals(y)` with `x` held at a class no class extends and `y` at a class it extends. Two values held at one class no class extends are compared by a direct call of its `equals`. An `equals` is a class's equality only when it takes one value of the class itself, or of a class it extends, not `out`, declares no type parameters of its own, and answers `bool`: a method named `equals` with any other signature is an ordinary method, called and overridden as one, and `==` on a class whose only `equals` is such a method is refused (MER_TYP_101).

`Hashable` requires one method, `hash() int`, returning the same value for any two values `equals` calls equal. Every value answers `hash()`: a type whose equality is derived derives its hash from the same parts — a number its value (a float its number, so `-0.0` and `0.0` hash alike), a string its content, an optional its payload or a constant for `None`, a struct its fields, an enum its variant and that variant's payloads, a class whose `equals` is generated, implementing `Hashable`, its fields — `List` and `Array` implement it over their elements in order, and `Map` and `Set` over their entries and elements in any order. A type that writes its own `equals` decides alone which of its values are equal, so only a `hash` of its own can agree with it, and the generated `hash`, which folds every field, is refused beside it: until it writes one, it is refused as a set element or map key and wherever its `hash()` is called (MER_TYP_079), including through a generic body that hashes a parameter it is bound to. A class whose `equals` is generated gets a generated `hash` over the same fields by implementing `Hashable` and writing none: `class Point implements Equatable, Hashable` is a set element and a map key with no method written. `hash_combine(seed, value)` folds the hashes of the parts `equals` compares into one: `return hash_combine(self.x.hash(), self.y.hash())`. Wherever `==` runs the runtime class's `equals` — a set or map placing a value held at a class other classes extend, `x.hash()` on one — `hash` runs the runtime class's `hash`; the runtime class is not mixed into it, and two values of different classes that hash alike are told apart by `==`. A subclass that writes `equals` or `hash` writes both (MER_TYP_079), and composes the base's hash with `super.hash()`: `return hash_combine(super.hash(), self.tag.hash())`.

`Comparable` requires one method, `compare(other Self) int`, returning a negative number when `self` sorts first, zero when neither does, and a positive number when `self` sorts last. Each of the four ordering operators is derived from it by comparing that result against zero. The numeric types and `bool` order by value without it, and `String` implements it, so strings order by content. A tuple whose elements all order is ordered element by element: the first pair of elements that do not tie decides, each pair ordered as its own type orders, so `(1, "b") < (1, "c")` and `(2, "a") > (1, "z")`. A NaN element ties, as a NaN's `compare` does, and the next pair decides. A tuple with an element that has no ordering has none either, and is refused naming that element (`MER_TYP_075`). `sort()` on a list or array of tuples orders them the same way. A named type that implements nothing is refused under an ordering operator (`MER_TYP_075`) rather than compared some other way. A class hierarchy has one order: the class implementing `Comparable` writes the `compare` every class below it orders through, and a class below it declaring its own `compare` is refused (`MER_TYP_106`). A subclass that orders differently overrides a method the base's `compare` calls on both values (`return self.key() - other.key()`), so `x < y`, `x.compare(y)`, `sort()`, `min()` and `max()` follow one order whatever the runtime classes, and `x < y` and `y < x` never both hold. A generic parameter is accepted inside the body that declares it, the way arithmetic on a parameter is.

`Steppable` extends `Comparable` and adds `successor() Self`, the value one step after `self`, and `steppable() bool`, whether `self` can start or end a range, which defaults to `true`. A `for` loop over a range of a type implementing it starts at the start, runs while `compare` sorts the value before the end (or at it, for `..=`), and steps through `successor()`; it asks `steppable()` of both bounds before its first pass. The integers meet it without declaring it: `n.successor()` is `n + 1`, which stops the program on overflow like any `+` (`MER_RT_003`), and `n.steppable()` is `true`. `String` implements it for one-character strings: `'a'.successor()` is `'b'`, `steppable()` is `length() == 1`, and the successor of a string that is not one character, or of U+10FFFF, stops the program (`MER_RT_019`). A class implements it by writing `compare` and `successor`, and `steppable` when some of its values cannot start or end a range. `successor()` must advance: it must return a value `compare` sorts after `self`, or a loop stepping through it never reaches its end. `steppable()` says whether a value belongs to the values the type steps through, so a bound for which it is `false` stops the loop before its first pass even when the range includes that bound and would never step past it.

**Conformance without declaring.** A class meets the traits it names in its `implements` clause, `Equatable` and `Hashable` with generated methods where it writes none (see above), and `String`, `List`, `Array`, `Map` and `Set` meet the ones their stdlib classes name. Every other type — a number, `bool`, a struct, an enum, a tuple, an optional — has no clause to write, and meets an operator trait wherever the language already gives it that trait's operator: `Equatable` where `==` compares it, `Comparable` where `<` orders it, `Addable` where `+` gives a value of its own type, `Multiplicable` where `*` with an `int` does, `Hashable` where it is `Equatable` and its hash is derived, `Steppable` for the integers, and `Accelerable` where its values can live on a device. So `fn f<T implements Comparable>(x T)` takes an `f32`, and `fn same<T implements Equatable>(a T, b T)` takes a struct compared field by field. Such a type answers the trait's method through the operator, both inside a body bounded by the trait and when called directly: `a.equals(b)` is `a == b`, `a.concat(b)` is `a + b`, `a.repeat(n)` is `a * n`, and `a.compare(b)` is `-1`, `0` or `1` as `<` and `>` order the two (`0` for a NaN). Only these traits are met this way: a class meets a trait by declaring it, and a trait a program defines is never met by a method that happens to share a name. A trait method written with `Self` and called on a bounded parameter takes and returns that parameter: with `a T` and `T implements Addable`, `a.concat(b)` is a `T`.

*Note: Trait objects (polymorphic variables typed as a trait, e.g. `let x Greetable = Person()`) require vtable support and are not yet implemented. Dynamic dispatch is available through class-typed variables.*

---

## Closures

Lambdas are first-class values. They can be stored in variables, passed as arguments, and returned from functions.

### Non-Capturing Lambda

```miri
let square = fn(x int) int: x * x
println(f"{square(5)}")   // 25
```

### Capturing Closure

A closure captures variables from the enclosing scope by value.

```miri
var base = 100
let add = fn(n int) int: base + n
println(f"{add(42)}")   // 142
```

Closures are represented as fat pointers `(fn_ptr, env_ptr)` at the ABI level. Captured variables are copied into an environment struct at the point of closure creation.

### Passing Closures

```miri
fn apply(f fn(int) int, x int) int
    f(x)

let double = fn(x int) int: x * 2
println(f"{apply(double, 7)}")   // 14
```

A lambda that declares its return type returns what its body ends on as a named function does: a block ending on an `if` returns the value each branch ends on, each held at the declared type and refused at that branch where it cannot be, so `fn(c bool) int?` ending on `if c: 1` / `else: None` returns `Some(1)` or `None`. A path that ends on no value, as an `if` with no `else` or a loop that can finish, is refused at the lambda with "Missing return statement" (`MER_TYP_054`).

A lambda written without a return type returns what its body ends on. Written where a function returning nothing is declared — passed as an argument, stored in a binding, or returned at such a type — it returns nothing: the value its body ends on is discarded as an expression statement's value is, and refused as one is when its type must be used (`MER_OWN_004`). A return type written on the lambda is kept, and a function value already bound keeps the type it was inferred at, so `let g = fn(): count(3)` followed by `run(g)` is refused.

```miri
fn run(f fn())
    f()

run(fn(): count(3))   // count runs; its result is discarded
```

### Functions That Never Return

A function marked `@diverges` never returns to its caller. The body must leave on every path through another `@diverges` function, and a `return` in it is refused. `panic` and `exit` carry the mark. A `runtime` declaration names how its entry point ends the process, `@diverges("exit")` or `@diverges("trap")`; a bare `@diverges` there is refused.

A call to such a function takes the place of a value, so it may end an arm of a `match` or a branch of an `if` read as a value, may stand as the default of `??` (`x ?? panic("missing")` is the payload's type), and may end a function that declares a return type:

```miri
let port = match settings
    Result.Ok(value): value
    Result.Err(reason): panic(reason)
```

The other arms give the expression its type, and it is refused when no arm does: `let x = panic("a")` binds nothing and is a compile error. A `void` call that can return, and an arm that ends on a statement it can finish, are refused as values.

### Results That Must Be Read

A function or a method marked `@must_use` returns a result its caller is meant to read; the mark on one that declares no return type is refused (`MER_TYP_013`). A call whose result nobody reads compiles with a warning naming the function (`MER_TYP_104`): one standing as a statement, ending a branch or an arm of an `if` or a `match` nobody reads, or ending a lambda that returns nothing. Testing, binding (`let _ =` included), passing or returning the result reads it, and so does a call ending a function that returns it. A method carries the mark of every declaration it overrides, in a base class or in a trait it implements. A discarded result whose type is marked `@must_use` is refused instead (`MER_OWN_004`), with no warning beside it.

```miri
@must_use
fn reserve(seats int) bool
    return seats <= 4

reserve(3)          // warning: the result of `reserve` is ignored
if reserve(3)
    println("reserved")
```

### Nested Functions

A function declared inside another function's body is a closure bound to its name. It captures the enclosing locals it reads, a `const` excepted, which is its value wherever it is read, can call any function in scope, and can call itself. It is visible from its declaration to the end of the enclosing block, and shadows a top-level function of the same name there. Device code may call one that captures nothing, which runs on the device as a top-level function does, and, the same way, a lambda that captures nothing bound with `let` (`let half = fn(x f32) f32: x * 0.5`), as the binding never holds another function; calling another such function captures nothing, and every function it reaches runs on the device beside it. A call from device code to one that captures a binding, itself or through a function it calls, is refused at the call (`MER_TAR_002`), and the value is passed as a parameter instead. The function a kernel calls must be known at compile time, so a call through a `var`, a parameter or a `let` holding any other function value is refused the same way, whatever function its name shadows.

```miri
fn main()
    let offset = 10
    fn shifted_sum(n int) int
        if n == 0
            return offset
        return n + shifted_sum(n - 1)
    println(f"{shifted_sum(3)}")   // 16
```

A closure holds a copy of each value it captures, and every call starts over from that copy, so a write to a captured value would be lost when the call ends. Such a write is refused (`MER_TYP_090`), inside a closure or a nested function, for a capture reached through a nested closure too: assigning or compound-assigning a captured binding, writing an element or field of a captured value (`xs[0] = 1`, `p.x = 1` on a struct), calling a method that writes its receiver on a captured value (`xs.push(1)`) and passing a captured value as an `out` argument. A closure's own parameters and locals are its own to write, including one that shadows a captured name. A class instance or trait-typed value is captured as a value too, so a write through it (`obj.count += 1`) is refused alike. State a callback changes is passed to it as an `out` parameter of its function type, or kept in a class whose method is called on a `var`.

### One Method per Name

A class, enum or trait declares each method name once: there is no overloading by parameter count or type, and a static and an instance method do not share a name. A second declaration of a name is refused where it is written, pointing at the first (`MER_TYP_070`; `MER_TYP_055` for a static beside an instance method). A subclass overriding a base method and a class implementing a trait's method are not redeclarations.

### Methods Are Not Values

A method is called, never read as a value: `k.a` without a call is refused (`MER_TYP_078`), on a class instance, a trait-typed receiver and an enum alike, and so is a static method read off its type (`K.make`). To hand a method on, wrap the call in a lambda, which names the parameters and shows that the receiver is captured:

```miri
class Scaler
    factor int
    fn apply(x int) int
        return x * self.factor

fn main()
    let s = Scaler(factor: 3)
    let triple = fn(x int) int: s.apply(x)   // not `s.apply`
    println(f"{triple(5)}")   // 15
```

A field whose type is a function is a value like any other field, and reading it does not call it.

---

## Generics

Generic functions and types are monomorphized at compile time — a specialized copy is emitted for each unique set of type arguments.

### Generic Functions

```miri
fn identity<T>(x T) T
    x

fn first<T>(a T, b T) T
    a
```

Calling with different types produces separate compiled functions (`identity$int`, `identity$String`, etc.).

```miri
let n = identity(42)
let s = identity("hello")
```

#### Bounds

A type parameter may be bounded: `T implements Named` takes only a type implementing the trait `Named`, `T extends Animal` only `Animal` or a class extending it, `T includes Printable` only a type including the mixin, and `T is Real` only a member of a [type set](#type-sets). Several bounds are joined with `and`; the keyword applies to each, and a type argument must meet every one:

```miri
fn sorted_unique<T implements Comparable and Hashable>(xs [T]) [T]
class Cache<K implements Hashable and Steppable, V>
```

Inside the body the parameter has the methods and operators of every bound: `<` through `Comparable`, `hash()` and use as a `Set` element through `Hashable`. A member is read through the bound that declares it. A parameter of the caller is passed on to a bounded one when its own bounds entail each bound: with `trait Living extends Named, Aged`, a `T implements Living` meets `implements Named and Aged`, while a `T implements Named` does not. A type argument missing a bound is refused naming that bound (`MER_TYP_037`).

A bound list that no type could meet, or that says something twice, is refused where it is written (`MER_TYP_037`): a list names at most one class, since a class extends one parent; a bound is not repeated; a type set (`is Real`) stands alone and is not combined with other bounds; and two bounds may declare a member of the same name only with the same signature. A member that no bound declares is refused naming every bound (`MER_TYP_033`).

A bound may name a type parameter declared before it in the same list, on a function, method, class, struct, enum, trait or `type` alike: `class Walker<T, S implements Indexed<T>>` holds a collection of any type `S` whose elements are `T`s, and is compiled for the concrete collection, so a call on `S` dispatches statically. A parameter declared after the bound is not yet in scope there, so `class Walker<S implements Indexed<T>, T>` is refused (`MER_TYP_043`).

A comma separates type parameters, never bounds: `fn big<T implements Comparable, Hashable>` would declare a second, unbounded parameter named `Hashable`, hiding the trait for the whole declaration. A type parameter named after a type in scope is therefore refused where it is declared (`MER_TYP_064`); when the hidden type is a trait written after a bounded parameter, the help spells the bound list: `T implements Comparable and Hashable`.

#### Binding type parameters

A call binds each of the callee's type parameters from, in order:

1. **Type arguments written on the call.** `make<String>()` binds `T` to `String`. The call must write exactly as many type arguments as the function declares, or it is refused (`MER_TYP_036`). Inside a generic body, `make<T>()` binds the callee's parameter to the caller's own `T`.
2. **The arguments it passes.** `identity(42)` binds `T` to `int`. A parameter declared as a trait or base class binds through the argument's own clauses: with `class Box implements Op<Foo>`, passing a `Box` where `Op<X>` is declared binds `X` to `Foo`. A number literal binds a parameter only when no other argument does, so it takes the width of the argument beside it as it would beside an operator: `first(0.5, a)` with `a f32` binds `T` to `f32`, while `first(0.5, 1.5)` binds it to `float`.
3. **The type of the location the result goes into.** A parameter only the return type mentions is bound by the declared type of the binding, parameter or return type the result is stored in:

```miri
fn make<T>() Box<T>
    return Box<T>()

let b Box<String> = make()      // T = String
take(make())                    // T = the parameter type of `take`
```

A call whose type parameters are still unbound once its statement has been checked is refused (`MER_TYP_048`): no body can be compiled for it. That includes `let b = make()`, where nothing names the type, and a type parameter that appears nowhere in the signature (`fn noop<T>(x int) int`), which must always be written out: `noop<int>(5)`. Each bound a function declares on a type parameter (`T implements Named`, or `T is Real` for a [type set](#type-sets)) is checked against the type the call binds it to, however it was bound.

#### Distinct type parameters are distinct types

Inside a generic body, each type parameter the body declares is its own type. `fn cast<T, U>(a T) U` cannot `return a`, and `let x B = seed` is refused when `seed` is an `A` (`MER_TYP_002`): each parameter is bound by the caller, and nothing the body can see makes them the same. A parameter bounded by another is that other parameter — with `U extends T`, a `U` may be returned as a `T` — but two parameters sharing a bound are not: with `T extends Animal, U extends Animal`, a `U` is not a `T`, since a caller may bind `T` to a class `U` is not.

An arithmetic or comparison operator with a parameter operand — `a + 1`, `a * k`, `a < 10`, `a == 0`, `a + b` with `a T` and `b U` — is not decided by the body: each call answers for the pair of types it binds the operands to, and is refused there when the operator has no meaning at them (`inc("ab")` for `fn inc<T>(a T) T: return a + 1`). The pair is judged by the same rule as concrete operands, so `a * k` with `T = i8` and `k int` behaves as it does for an `i8` and an `int` written out. The body types the operation as the parameter operand's type, on whichever side it is written: `a * k` and `k * a` are both a `T`. A call binding `T` to a type the concrete operand would widen is refused there — `T = i8` with `k int` makes `k * a` an `int`, not an `i8` — while `T = i64` is accepted. A number literal beside a parameter takes the type the call binds the parameter to, as it would beside a concrete value. This holds however the call names the function: bare, through a module alias (`C.lt(x)`), or under an import alias (`use m.{lt as L}`).

A method of a generic class is checked at a type argument when the program uses it there: calls it, constructs or destroys an instance (`init`, `drop`), relies on it as an element's `compare` or `equals` — sorting a list of instances, applying an operator to one, adding one to a set or keying a map by one (`add`, a set or map literal, `in`, `m[k]`), holding a `Cloneable` one in any collection, which copies it through its `clone` whenever the collection is copied — or reaches it through a trait — a call through a trait the instance is converted to, or a call on a type parameter bounded by the trait (`fn go<X implements Lt>(x X): x.lt()`) that a call binds to the instance. The refusal is reported where the use is written: the construction, the sort, the operator, the set or map operation, the conversion, or the call binding the parameter. A trait default and a method an abstract class declares are compiled into each concrete class that runs them, so a call either makes on `self` runs that class's method at the instance's arguments. Inside one, a call on a parameter runs the method of the instance the caller passed; one that hands its own `self` on as a value — an argument, a binding, a returned value — uses every method called through that trait at the class it runs for. A conversion to a trait uses, at the converted instance, every method the program calls through that trait — wherever the call is written and whichever instance it runs on — not only those called on receivers the converted value reaches. This keeps whether a conversion is accepted independent of where its value flows: with `fn only_a(o Lt): return o.a()`, passing a `Box<String>` to `only_a` is refused when the program calls `b` through `Lt` anywhere, even on another class, and the refusal points at that call. A method never used at an instantiation places no requirement on that argument and is not compiled for it, so `class Box<T>` with `fn lt() bool: return self.v < 10` may be built as a `Box<String>` as long as nothing calls `lt` on one.

The same holds through `super`: it names the parent at the arguments the `extends` clause gives it. With `class Child<X, Y, Z> extends Base<Z, X, Y>`, `super.init` takes a `Z`, an `X` and a `Y`, in that order, and `class Child extends Base<String>` reads `super.first` as a `String`.

#### Type arguments are invariant

A generic type's arguments must match exactly: a `Box<Dog>` is not a `Box<Animal>`, and a class implementing `Sink<Dog>` is not a `Sink<Animal>`, even though a `Dog` is an `Animal`. An instance's argument is both read and written through it, so accepting a subtype would let an `Animal` be stored where `Dog` readers expect a `Dog`.

The built-in collections follow the same rule for their element, key and value types: a `List<Dog>` is not a `List<Animal>`, a `List<i8>` is not a `List<i64>`, a `List<i32>` is not a `List<int>` (`int` and `float` are types of their own, not stand-ins for every width), a `List<int>` is not a `List<int?>`, and a `Map<String, Dog>` is not a `Map<String, Animal>`. A literal is built at the type of the location it is written into rather than handed on, so it may be written where a wider element type is declared: `let ys Array<i8, 2> = [5, 6]` and `let m Map<String, int> = {}` are accepted. An empty literal names no element type of its own, so it holds what its location declares. A binding written without a type whose value leaves part of that type unnamed (`None` its payload, a variant carrying no payload every argument of its enum, an empty literal its element, key and value) has that part, from its declaration on, at the type the first use that names one gives it (a store, a return, an argument of a call, a branch or element it is joined with), or at the type of a later use that holds the earlier ones too, and a use at any other type is refused, naming that first use: after `var m = {}`, `m.set("a", 1)` makes `m` a `Map<String, int>`; after `var found = None`, `found = Some(3)` makes `found` an `int?` and `found = Some("a")` is then refused; and after `var s = Slot.Empty`, `s = Slot.Full(note)` makes `s` a `Slot<Note>`. The declared type reaches every literal nested in the one written there, each at the type declared for its position (an element, a key, a value, a tuple position, a variant constructor's payload), and where that type is optional each bare value written there is stored as `Some`: `let xs [[int?; 1]; 2] = [[None], [5]]` holds `[[None], [Some(5)]]` and `let x [String?; 1]? = Some([None])` holds an array of one absent `String`, and a number written there takes the payload's width: `let ys [i8?; 2] = [1, None]` holds an `i8` `Some(1)`, and `[300, None]` there is refused as out of range for `i8`. Every element is built at the declared element type, so an optional read from elsewhere with a narrower payload is converted there: with `k` an `i8?`, `let x [int?; 2] = [k, k]` holds two `int?` values. The same holds for a variant constructor whose payload is a literal: `E.R(5, s)` written where an `E<String, i128>` is declared is built at `i128`, while `E.R(n, s)` with `n` an `int` is an `E<String, int>`. A value written as a payload where a trait it meets is declared is converted to the trait there, as anywhere a trait is declared: `Result.Ok(Box<int>(v: 3))` returned where a `Result<Lt, String>` is declared holds an `Lt`, while a `Result<Box<int>, String>` built elsewhere is not a `Result<Lt, String>`, and a `Result<int, String>` is not a `Result<i128, String>`. The location declares the type wherever it is written: a binding's type for its initializer, the declared return type for a value a `return` writes or a function body ends on, the target's type for an assignment, and a parameter's type for an argument passed for it and for its default value; each reaches the branches of an `if` and the arms of a `match` written there. So `return Some([None])` where `[String?; 1]?` is returned and `take([[None], ["a"]])` where the parameter is a `[[String?; 1]; 2]` are accepted. A parameter whose type names one of the callee's type parameters declares nothing: the argument is built at its own type and binds the parameter. Where that type is `T?`, a bare value binds `T` and is passed as `Some`: `gen(10)` binds `T` to `int`. An operand of `==` or `!=` beside an optional is built at that optional as a value stored there is: with `x` an `i8?`, `x == 5` and `x == Some(5)` compare at `i8?`. A collection constructor (`List([1, 2])`) is not a literal: it copies the literal it is given, so write the element type on it — `List<int?>([1, 2])`.

Function types are invariant in their parameters and their result: `fn(d Dog) String` is not a `fn(a Animal) String`, nor the other way round. A function value is called through the signature of the location holding it, so each argument is passed, and the result read back, at that signature's types. Scalars agree only with the same scalar here too: a `fn(x i32) i32` is not a `fn(x int) int`, since calling it there would truncate every argument and result to 32 bits. Write a fold at its collection's element type — `[1, 2, 3].reduce(0, fn(a int, b int) int: a + b)` — which on the GPU is lowered to 32 bits all the same.

A class that extends or implements a generic type must write that type's arguments: `class B<X> extends A<X>`, never `class B<X> extends A` (`MER_TYP_036`). The supertype's members are typed by the position of its parameters, which a bare clause does not state.

### Generic Methods

A method of a class, trait or enum may declare type parameters of its own, beside its owner's: `fn map<U>(f fn(E) U) [U]` in `class Bag<E>`. A method's parameter may not reuse a name its owner's parameters take (`MER_TYP_064`). A call binds the method's parameters as a call to a generic function binds its own: from the arguments, from the location the result goes into, or from type arguments written on the call, `b.same<int>(5)`. A static method binds them the same way, `Box.make("s")`.

```miri
class Box
    fn same<T>(x T) T
        return x

let b = Box()
let n = b.same(5)             // T = int
let s = b.same<String>("a")   // T = String
```

Each call is compiled for its types, so the body it runs must be known where the call is compiled. Two things follow:

- **A generic method is not called through a value of a trait type** (`MER_TYP_087`). Such a value reaches its class at run time, through one slot per method, and no slot holds a body for every type argument. Take the value at a type parameter bounded by the trait instead, `fn use<G implements Gen>(g G)`: each call to `use` then names the class it passes. A trait's default may call a generic method on `self`, which names the implementing class the same way.
- **A generic method is not overridden** (`MER_TYP_088`). A call names the body the receiver's declared type reaches, so a subclass's redeclaration would never run through a receiver typed as the base class. A subclass may not redeclare a generic method of a class it extends, a generic method may not redeclare an inherited one, and a class gives every generic method a body, including one a trait it implements requires without a default, since no subclass could supply one. Move the part that varies into a non-generic method the subclass overrides, or declare the type parameter on the class.

A trait may declare a generic method without a body, and a class implementing the trait supplies it, matched by position: `fn pick<U>(x U) U` implements `fn pick<T>(x T) T`. The class declares as many type parameters as the trait, with the same bounds, and its parameter and return types must match once its parameters are read as the trait's. A class supplying its own body for a trait's generic default runs that body. Device code neither declares nor calls a generic method (`MER_TAR_002`); a free generic function serves it instead.

### Generic Structs

```miri
struct Pair<T, U>
    first T
    second U

let p = Pair<int, String>(first: 1, second: "one")
println(f"{p.first}: {p.second}")
```

### Generic Classes

```miri
class Box<T>
    private value T

    fn init(v T)
        self.value = v

    fn get() T
        self.value

let b = Box<int>(v: 99)
println(f"{b.get()}")   // 99
```

A generic parameter may stand for an integer instead of a type: a **value parameter**, like `Size` in `Buf<T, Size>`. Its argument is a compile-time constant — built from integer literals, `const`s and the value parameters in scope — and each distinct value names its own instantiation. An array's size is such an argument. A `let` is never a compile-time constant, whatever it is bound to: `let n = 4` then `Array<int, n>` is refused (MER_TYP_076), and `const n = 4` is the repair. A value argument counts what each instance holds, so it must be **greater than zero**: `Buf<String, 0>` and `Buf<String, -1>` are refused (MER_TYP_077), and an argument computed from a value parameter (`Buf<T, Size - 1>`) that reaches zero or below at an instantiation is refused there (MER_MIR_017). A count that may be zero or negative is an ordinary constructor argument. The type `[T; 0]` of the empty array literal `[]` is not a written argument and stays valid.

```miri
class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

let b = Buf<String, 2>("ab")    // ok
let z = Buf<String, 0>("ab")    // MER_TYP_077
```

Inside the class or function that declares it, a value parameter reads as an `int`: each instance reads the value it was instantiated at. A function binds its value parameters as it binds type parameters — from the sizes of the arguments it is passed, or from integers written as type arguments (`fill<4>(b)`). A type parameter has no value, and reading one is refused.

```miri
fn total<Size>(a Array<int, Size>) int
    var sum = 0
    for i in 0..Size
        sum += a[i]
    return sum
```
