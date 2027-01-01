// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Programs whose loops read a list while calling functions that may write it.
//! `loop_headers_across_calls` runs them and checks what they print;
//! `tests/mir/optimization/stable_collections.rs` checks which of their loops
//! are recorded as leaving the list's header unchanged.

/// A callee handed the loop's list twice writes its own copy of one with the
/// writer `{writer}`.
pub(crate) fn callee_writing_its_parameter(writer: &str) -> String {
    format!(
        r#"
use system.io
use system.collections.list

fn grow(x [int], y [int]) int
    var own = x
    own.{writer}
    own.length() + y.length()

fn main()
    var a = List([1, 2, 3])
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + grow(a, a)
        i += 1
    println(f"{{total}} {{a.length()}}")
"#
    )
}

pub(crate) const THROUGH_A_CLASS_FIELD: &str = r#"
use system.io
use system.collections.list

class Holder
    var items [int]

fn fill(h out Holder) int
    h.items.push(5)
    h.items.length()

fn main()
    var a = List([1, 2, 3])
    var h = Holder(items: a)
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + fill(out h)
        i += 1
    println(f"{total} {a.length()} {h.items.length()}")
"#;

pub(crate) const THROUGH_A_PASSED_CLOSURE: &str = r#"
use system.io
use system.collections.list

fn run(f fn(int) int, v int) int
    f(v)

fn main()
    var a = List([1, 2, 3])
    let grow = fn(v int) int
        var mine = a
        mine.clear()
        mine.length() + v
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + run(grow, i)
        i += 1
    println(f"{total} {a.length()}")
"#;

pub(crate) const THROUGH_AN_ELEMENT_POINTING_BACK: &str = r#"
use system.io
use system.collections.list

class Node
    var back [int]

fn poke(nodes out [Node]) int
    nodes[0].back.clear()
    nodes[0].back.length()

fn main()
    var a = List([1, 2, 3])
    var nodes = List([Node(back: a)])
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + poke(out nodes)
        i += 1
    println(f"{total} {a.length()} {nodes[0].back.length()}")
"#;

pub(crate) const THROUGH_ANOTHER_BINDING: &str = r#"
use system.io
use system.collections.list

fn extend(x [int]) int
    var own = x
    own.push(7)
    own.length()

fn main()
    var a = List([1, 2, 3])
    var b = a
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + extend(b)
        i += 1
    println(f"{total} {a.length()} {b.length()}")
"#;

pub(crate) const CLOSURE_PUSHING_ITS_CAPTURE: &str = r#"
use system.io
use system.collections.list

fn main()
    var a = List([1, 2, 3])
    let add = fn(v int) int
        var mine = a
        mine.push(v)
        mine.length()
    var i = 0
    var total = 0
    while i < a.length() and i < 5
        total = total + a[i] + add(i)
        i += 1
    println(f"{total} {a.length()}")
"#;

pub(crate) const RECURSIVE_CALLEE: &str = r#"
use system.io
use system.collections.list

fn walk(xs [int], depth int) int
    if depth == 0
        return 0
    var i = 0
    var total = 0
    while i < xs.length()
        total = total + xs[i] + walk(xs, depth - 1)
        i += 1
    total

fn main()
    let a = List([1, 2, 3])
    println(f"{walk(a, 3)} {a.length()}")
"#;

pub(crate) const LOOP_OVER_A_FIELD: &str = r#"
use system.io
use system.collections.list

class Holder
    var items [int]

fn fill(h out Holder) int
    h.items.push(5)
    h.items.length()

fn main()
    var h = Holder(items: List([1, 2, 3]))
    var total = 0
    for v in h.items
        total = total + v + fill(out h)
    println(f"{total} {h.items.length()}")
"#;

pub(crate) const OWNED_PARAMETER_TRANSFER: &str = r#"
use system.io
use system.collections.list

class Holder
    var items [int]

fn wrap(xs [int]) Holder
    Holder(items: xs)

fn main()
    var a = List([1, 2, 3])
    var i = 0
    var total = 0
    while i < a.length()
        let h = wrap(a)
        h.items.push(i)
        total = total + a[i] + h.items.length()
        i += 1
    println(f"{total} {a.length()}")
"#;

pub(crate) const OUT_ARGUMENT_ALIAS: &str = r#"
use system.io
use system.collections.list

fn refill(xs out [int])
    xs = List([7, 8])

fn main()
    var a = List([1, 2, 3])
    var b = a
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i]
        refill(out b)
        i += 1
    println(f"{total} {a.length()} {b.length()}")
"#;

pub(crate) const VIRTUAL_CALL: &str = r#"
use system.io
use system.collections.list

trait Sized
    fn size() int

class Box implements Sized
    var n int
    fn size() int
        return self.n

fn main()
    let s Sized = Box(n: 2)
    let a = List([1, 2, 3])
    var total = 0
    for v in a
        total = total + v * s.size()
    println(f"{total}")
"#;

pub(crate) const INDEX_WRITTEN_THROUGH_OUT: &str = r#"
use system.io
use system.collections.list

fn bump(i out int)
    i = i + 1

fn main()
    let a = List([1, 2, 3])
    var i = 0
    var total = 0
    while i < a.length()
        bump(out i)
        total = total + a[i]
    println(f"{total}")
"#;

pub(crate) const BORROWED_PARAMETER_COPIED_IN_THE_LOOP: &str = r#"
use system.io
use system.collections.list

fn touch(xs [int]) int
    var own = xs
    own.push(1)
    own.length()

fn sum(xs [int]) int
    let a = List([1, 2, 3])
    var total = 0
    for v in a
        total = total + v + touch(xs)
    total + xs.length()

fn main()
    let xs = List([4])
    println(f"{sum(xs)} {xs.length()}")
"#;

pub(crate) const SPHERES: &str = r#"
use system.io
use system.collections.list

struct Vec3
    x float
    y float
    z float

struct Sphere
    center Vec3
    radius float

fn dot(a Vec3, b Vec3) float
    a.x * b.x + a.y * b.y + a.z * b.z

fn hit(s Sphere, d Vec3) float
    let b = dot(s.center, d)
    if b > s.radius: b else: 0.0

fn shade(spheres [Sphere], d Vec3, rounds int) float
    var total = 0.0
    var n = 0
    while n < rounds
        for sphere in spheres
            total = total + hit(sphere, d)
        n += 1
    total

fn main()
    let near = Sphere(center: Vec3(x: 0.0, y: 0.0, z: 3.0), radius: 1.0)
    let far = Sphere(center: Vec3(x: 1.0, y: 0.0, z: 5.0), radius: 2.0)
    let spheres = List([near, far])
    println(f"{shade(spheres, Vec3(x: 0.0, y: 0.0, z: 1.0), 3)}")
"#;

pub(crate) const ALIAS_BOUND_IN_THE_LOOP: &str = r#"
use system.io
use system.collections.list

fn wipe(x [int]) int
    var own = x
    own.clear()
    own.length()

fn main()
    var c = List([1, 2, 3])
    var i = 0
    var total = 0
    while i < c.length()
        let d = c
        total = total + c[i] + wipe(d)
        i += 1
    println(f"{total} {c.length()}")
"#;

pub(crate) const WRITER_THROUGH_A_COUNTED_FIELD: &str = r#"
use system.io
use system.collections.list

class Bag
    var items [int]
    fn reset()
        self.items.clear()
        self.items.reserve(8)

fn main()
    var a = List([1, 2, 3])
    let bag = Bag(items: a)
    var total = 0
    for v in a
        bag.reset()
        total = total + v + bag.items.length()
    println(f"{total} {a.length()} {bag.items.length()}")
"#;

pub(crate) const CLOSURE_IN_A_FIELD: &str = r#"
use system.io
use system.collections.list

class Hook
    run fn(int) int

fn main()
    var a = List([1, 2, 3])
    let wipe = fn(v int) int
        var mine = a
        mine.clear()
        mine.length() + v
    let hook = Hook(run: wipe)
    var i = 0
    var total = 0
    while i < a.length()
        total = total + a[i] + hook.run(i)
        i += 1
    println(f"{total} {a.length()}")
"#;

pub(crate) const LIST_FROM_AN_ELEMENT_ACCESSOR: &str = r#"
use system.io
use system.collections.list

class Grid
    var rows [[int]]
    fn widen() int
        self.rows[0].push(9)
        self.rows[0].length()

fn main()
    let g = Grid(rows: List([List([1, 2, 3])]))
    let a = g.rows.get(0)
    var total = 0
    for v in a
        total = total + v + g.widen()
    println(f"{total} {a.length()} {g.rows[0].length()}")
"#;

pub(crate) const LIST_FROM_A_MAP_VALUE_ACCESSOR: &str = r#"
use system.io
use system.collections.list
use system.collections.map

class Table
    var lists {int: [int]}
    fn widen() int
        var row = self.lists.get(1) ?? List<int>()
        row.push(9)
        self.lists[1] = row
        row.length()

fn main()
    let t = Table(lists: {1: List([1, 2, 3])})
    let a = t.lists.get(1) ?? List<int>()
    var total = 0
    for v in a
        total = total + v + t.widen()
    println(f"{total} {a.length()} {t.lists[1].length()}")
"#;

/// A loop reading `a` writes `b` on some iterations, so each write asks
/// `b`'s copy-on-write entry point first, inside the loop.
pub(crate) const COPY_ON_WRITE_OF_ANOTHER_LIST: &str = r#"
use system.io
use system.collections.list

fn mix(n int) String
    let a = List([3, 1, 4, 1, 5, 9, 2, 6])
    var b = List([0, 0, 0, 0, 0, 0, 0, 0])
    var i = 0
    while i < n
        let k = i % a.length()
        if a[k] > 2
            b[k] = b[k] + a[k]
        i += 1
    f"{b[0]} {b[1]} {b[2]} {b[4]} {b[5]} {b[7]} {a[0]}"

fn main()
    println(mix(20))
"#;

/// As [`COPY_ON_WRITE_OF_ANOTHER_LIST`], with `b` a second name for `a`: the
/// first write copies the list, and `a` keeps its elements.
pub(crate) const COPY_ON_WRITE_OF_AN_ALIAS: &str = r#"
use system.io
use system.collections.list

fn mix(n int) String
    let a = List([3, 1, 4, 1, 5, 9, 2, 6])
    var b = a
    var i = 0
    while i < n
        let k = i % a.length()
        if a[k] > 2
            b[k] = b[k] + a[k]
        i += 1
    f"{a[0]} {a[2]} {a[5]} {b[0]} {b[2]} {b[5]} {b[1]} {a.length()} {b.length()}"

fn main()
    println(mix(20))
"#;

/// A register machine whose program is a list of enum values with payloads,
/// read every step while the registers, another list, are written.
pub(crate) const REGISTER_MACHINE: &str = r#"
use system.io
use system.collections.list

enum Op
    Set(int, int)
    Add(int, int, int)
    Jump(int)
    JumpIfLess(int, int, int)
    Halt

fn run(limit int) String
    let code = List([
        Op.Set(0, 0),
        Op.Set(1, 0),
        Op.Set(2, limit),
        Op.Set(3, 1),
        Op.JumpIfLess(0, 2, 6),
        Op.Halt,
        Op.Add(1, 1, 0),
        Op.Add(0, 0, 3),
        Op.Jump(4)
    ])
    var regs = List<int>()
    var r = 0
    while r < 4
        regs.push(0)
        r += 1
    var pc = 0
    var steps = 0
    var running = true
    while running
        var next = pc + 1
        match code[pc]
            Op.Set(d, v): regs[d] = v
            Op.Add(d, a, b): regs[d] = regs[a] + regs[b]
            Op.Jump(target): next = target
            Op.JumpIfLess(a, b, target): next = if regs[a] < regs[b]: target else: next
            Op.Halt: running = false
        pc = next
        steps += 1
    f"{regs[1]} {steps}"

fn main()
    println(run(10))
"#;

pub(crate) const LIST_FROM_A_METHOD_RETURNING_A_FIELD: &str = r#"
use system.io
use system.collections.list

class Bag
    var items [int]
    fn snapshot() [int]
        self.items
    fn add(v int) int
        self.items.push(v)
        self.items.length()

fn main()
    let bag = Bag(items: List([1, 2, 3]))
    let a = bag.snapshot()
    var total = 0
    for v in a
        total = total + v + bag.add(v)
    println(f"{total} {a.length()} {bag.items.length()}")
"#;
