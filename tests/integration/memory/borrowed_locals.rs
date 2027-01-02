// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A managed value read out of a list, struct, tuple, enum or optional a body
//! owns borrows it, taking no reference, while nothing can change or release
//! what it was read from. So does one read out of a parameter, or through a
//! class field, while nothing that may release a value another name holds
//! runs. Each program is checked for its output under the leak check and
//! under the heap guard, and for exactly how many references it took and
//! released.

use super::super::utils::{assert_heap_guard_output, assert_runs_with_output};
use super::lent_field_arguments::{assert_output_at, emitted_body};
use super::rc_stats::rc_stats;

/// Run `code` under the leak check and under the heap guard, expecting
/// `expected` both times, and expect `dup` retains and `drop` releases.
fn assert_borrowing(code: &str, expected: &str, dup: usize, drop: usize) {
    assert_runs_with_output(code, expected);
    assert_heap_guard_output(code, expected);
    let line = rc_stats(code, &[]);
    let counts = format!("dup={dup} drop={drop} ");
    assert!(line.contains(&counts), "expected {counts}in {line}");
}

/// `match code[pc]` reads its subject out of a list the body owns and does
/// not change while the arms run, so the subject borrows the element: the four
/// matches executed retain nothing. The variant carrying a string, never
/// built, keeps `Instr` a counted allocation.
#[test]
fn test_match_on_an_element_of_a_local_list_takes_no_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

enum Instr
    Add(int)
    Twice
    Halt
    Note(String)

fn run() int
    let code = List([Instr.Add(3), Instr.Twice, Instr.Add(4), Instr.Halt])
    var acc = 0
    var pc = 0
    var running = true
    while running
        match code[pc]
            Instr.Add(v): acc = acc + v
            Instr.Twice: acc = acc * 2
            Instr.Halt: running = false
            Instr.Note(_): acc = acc
        pc += 1
    acc

println(f"{run()}")
"#,
        "10",
        0,
        11,
    );
}

/// An enum of scalar payloads is held as its bytes inside the list, so
/// building, matching and releasing its elements counts nothing: what is
/// left is the list and the formatted output.
#[test]
fn test_match_on_an_element_held_as_its_bytes_counts_nothing() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

enum Instr
    Add(int)
    Twice
    Halt

fn run() int
    let code = List([Instr.Add(3), Instr.Twice, Instr.Add(4), Instr.Halt])
    var acc = 0
    var pc = 0
    var running = true
    while running
        match code[pc]
            Instr.Add(v): acc = acc + v
            Instr.Twice: acc = acc * 2
            Instr.Halt: running = false
        pc += 1
    acc

println(f"{run()}")
"#,
        "10",
        0,
        3,
    );
}

/// `for s in shapes` over a list the body owns borrows each element for the
/// iteration, virtual call included. The iteration's own name for a list of
/// trait values, which may hold a value with a drop hook, borrows the list as
/// well, so only the shapes' construction is counted.
#[test]
fn test_loop_variable_over_a_local_list_takes_no_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

trait Shape
    fn area() int

class Square implements Shape
    var side int

    fn init(side int)
        self.side = side

    public fn area() int: self.side * self.side

class Rect implements Shape
    var w int
    var h int

    fn init(w int, h int)
        self.w = w
        self.h = h

    public fn area() int: self.w * self.h

fn total() int
    var shapes = List<Shape>()
    shapes.push(Square(2))
    shapes.push(Rect(2, 3))
    shapes.push(Square(3))
    var t = 0
    var round = 0
    while round < 2
        for s in shapes
            t = t + s.area()
        round += 1
    t

println(f"{total()}")
"#,
        "38",
        0,
        5,
    );
}

/// Clearing, growing or storing into the list an element was read from may
/// free the element, so a read held across any of them keeps its reference.
/// The counts are lower than those of a program with no borrowing because a
/// temporary pushed into the list is no longer retained: the push takes it.
#[test]
fn test_reads_before_a_clear_a_push_or_an_index_store_keep_their_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

class Box
    var v int

    fn init(v int)
        self.v = v

fn read_after_clear() int
    var xs = List([Box(1), Box(2)])
    let b = xs[0]
    xs.clear()
    b.v

fn read_after_push() int
    var xs = List([Box(1), Box(2)])
    let b = xs[1]
    var i = 0
    while i < 40
        xs.push(Box(i))
        i += 1
    b.v + xs.length()

fn read_after_index_assign() int
    var xs = List([Box(1), Box(2)])
    let b = xs[0]
    xs[0] = Box(9)
    b.v * 10 + xs[0].v

println(f"{read_after_clear()} {read_after_push()} {read_after_index_assign()}")
"#,
        "1 44 19",
        3,
        65,
    );
}

/// A borrowed element escaping into a list, a return slot, a closure or an
/// owned parameter takes its own reference there, and outlives the list it
/// was read from. The three borrows save one retain each; the owned argument
/// is funded either way.
#[test]
fn test_an_element_stored_returned_captured_or_passed_owned_is_funded() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

class Box
    var v int

    fn init(v int)
        self.v = v

class Wrapper
    var inner Box

    fn init(inner Box)
        self.inner = inner

fn wrap(b Box) Wrapper
    var kept = b
    Wrapper(kept)

fn stored() [Box]
    let xs = List([Box(1), Box(2)])
    var ys = List<Box>()
    let b = xs[0]
    ys.push(b)
    ys

fn returned() Box
    let xs = List([Box(3), Box(4)])
    let b = xs[1]
    b

fn captured() fn() int
    let xs = List([Box(5), Box(6)])
    let b = xs[0]
    fn() int: b.v

fn passed_owned() Wrapper
    let xs = List([Box(7), Box(8)])
    let b = xs[1]
    wrap(b)

let ys = stored()
let r = returned()
let f = captured()
let w = passed_owned()
println(f"{ys[0].v} {r.v} {f()} {w.inner.v}")
"#,
        "1 4 5 8",
        4,
        35,
    );
}

/// The arm stores into and then replaces the list the subject was read
/// from, so the subject keeps its reference; the string bound out of it is
/// still borrowed from the subject, which holds it until the arms join. The
/// string is a literal, whose retain is not counted, so only its two
/// releases go.
#[test]
fn test_a_match_subject_whose_list_the_arm_replaces_keeps_its_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

enum Op
    Push(String)
    Stop

fn run() String
    var code = List([Op.Push("a"), Op.Push("b"), Op.Stop])
    var out = ""
    var pc = 0
    var going = true
    while going
        match code[pc]
            Op.Push(s)
                code[pc] = Op.Stop
                code = List([Op.Push("x"), Op.Push("y"), Op.Stop])
                out = out + s
                going = true
            Op.Stop: going = false
        pc += 1
    out

println(run())
"#,
        "ay",
        3,
        36,
    );
}

/// Neither loop changes `xs`, so each borrows the list it walks rather than
/// retaining it, and neither loop variable's list changes under it: the
/// three outer and nine inner reads, and the four loops' walked lists,
/// retain nothing.
#[test]
fn test_nested_loops_over_one_list_borrow_both_loop_variables() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

class Box
    var v int

    fn init(v int)
        self.v = v

fn pairs() int
    let xs = List([Box(1), Box(2), Box(3)])
    var t = 0
    for a in xs
        for b in xs
            t = t + a.v * b.v
    t

println(f"{pairs()}")
"#,
        "36",
        1,
        10,
    );
}

/// `row.push` asks whether `row` is shared before writing. A borrowed `row`
/// would answer no and grow the list inside `grid`; it keeps its reference,
/// so the write copies and `grid[0]` is unchanged.
#[test]
fn test_a_written_element_is_copied_and_leaves_its_list_alone() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

fn grow() String
    var grid = List([List([1, 2]), List([3])])
    let row = grid[0]
    row.push(9)
    f"{grid[0].length()} {row.length()} {grid[0][0]}"

println(grow())
"#,
        "2 3 1",
        1,
        12,
    );
}

/// `h.wipe()` empties the list `xs` names without mentioning `xs`, so an
/// element read from a parameter keeps its reference. The caller retains
/// `h.items` for the call, since `probe` may release what that field holds,
/// so `wipe` copies the list before clearing it and `xs` keeps both nodes.
#[test]
fn test_an_element_of_a_borrowed_parameter_keeps_its_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

class Node
    var v int

    fn init(v int)
        self.v = v

class Holder
    var items [Node]

    fn init(items [Node])
        self.items = items

    fn wipe()
        self.items.clear()

fn probe(h out Holder, xs [Node]) int
    let x = xs[0]
    h.wipe()
    x.v

var h = Holder(List([Node(3), Node(4)]))
println(f"{probe(out h, h.items)}")
"#,
        "3",
        2,
        13,
    );
}

/// `node.cut()` clears the field the subject was read from without naming
/// it, so `node.left` keeps its reference. The payload bound out of it is
/// borrowed from the subject, which holds it.
#[test]
fn test_a_class_field_read_keeps_its_reference() {
    assert_borrowing(
        r#"
use system.io

class Node
    var left Node?
    var v int

    fn init(left Node?, v int)
        self.left = left
        self.v = v

    fn cut()
        self.left = None

fn probe() int
    let node = Node(Node(None, 7), 1)
    match node.left
        Some(l)
            node.cut()
            l.v
        None: 0

println(f"{probe()}")
"#,
        "7",
        1,
        4,
    );
}

/// Replacing `h` runs its drop hook, which clears a list it shares with
/// `xs`; the clear copies first, so the list the loop reads is untouched and
/// both loop variables borrow.
#[test]
fn test_a_drop_hook_clearing_a_held_list_leaves_the_loop_variable_valid() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

class Box
    var v int

    fn init(v int)
        self.v = v

class Holder
    var items [Box]

    fn init(items [Box])
        self.items = items

    fn drop()
        self.items.clear()

fn total() int
    var xs = List([Box(1), Box(2)])
    var h = Holder(xs)
    var t = 0
    for s in xs
        h = Holder(List<Box>())
        t = t + s.v
    t + h.items.length()

println(f"{total()}")
"#,
        "3",
        2,
        17,
    );
}

/// `for row in grid` lends each row to `sum`, a function of the program that
/// reads its parameter in place: the row borrows `grid`'s element, so the
/// three iterations retain and release nothing.
#[test]
fn test_a_loop_variable_lent_to_a_function_takes_no_reference() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

fn sum(xs [int]) int
    var t = 0
    var i = 0
    while i < xs.length()
        t = t + xs[i]
        i += 1
    t

fn run() int
    var grid = List([List([1, 2]), List([3, 4]), List([5, 6])])
    var total = 0
    for row in grid
        total = total + sum(row)
    total

println(f"{run()}")
"#,
        "21",
        1,
        13,
    );
}

/// `grown` pushes to and reverses the list it is lent, and keeps it lent: a
/// list of trait values may run a drop hook when released, so the parameter
/// is never taken over. It binds a copy of the parameter on entry, which
/// takes a reference of its own, so each of the two calls copies the
/// borrowed `rows.first` before writing and `rows` keeps its one element.
/// The loop's own name for that copy borrows it, taking no reference.
#[test]
fn test_a_function_writing_a_borrowed_element_leaves_its_list_alone() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

trait Shape
    fn area() int

class Square implements Shape
    var side int

    fn init(side int)
        self.side = side

    public fn area() int: self.side * self.side

struct Rows
    first [Shape]
    second [Shape]

fn grown(xs [Shape]) int
    var own = xs
    own.push(Square(3))
    own.reverse()
    var t = 0
    for s in own
        t = t + s.area()
    t + own.length()

fn run() String
    let a = List<Shape>()
    a.push(Square(1))
    let b = List<Shape>()
    b.push(Square(2))
    let rows = Rows(a, b)
    var total = 0
    var i = 0
    while i < 2
        let row = rows.first
        total = total + grown(row)
        i += 1
    f"{total} {rows.first.length()} {rows.first[0].area()}"

println(run())
"#,
        "24 1 1",
        4,
        15,
    );
}

/// A row lent to `contains`, a quiet method that writes no parameter,
/// borrows: the three rows it reads take no reference. A loop whose body
/// calls `sort` on its binding writes the list's own element, reached
/// through the list and held by no reference of the loop's: each row is
/// sorted in `sorted` itself, and a read of the binding after the write sees
/// the sorted row.
#[test]
fn test_a_row_a_quiet_method_reads_borrows_and_a_row_a_method_writes_is_the_lists_own_element() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

fn run() String
    var grid = List([List([1, 2]), List([3, 4]), List([5, 6])])
    var found = 0
    for row in grid
        if row.contains(4)
            found += 1
    var sorted = List([List([2, 1]), List([4, 3])])
    var firsts = 0
    for row in sorted
        row.sort()
        firsts = firsts + row[0]
    f"{found} {firsts} {sorted[0][0]} {sorted[1][0]}"

println(run())
"#,
        "1 4 1 3",
        1,
        24,
    );
}

/// A string, an optional and a closure's argument are not copied on entry by
/// a callee writing them. The strings are lent to `width`, a quiet function
/// that writes no parameter, so they borrow: no release of the three. The
/// optional and the closure's argument keep their reference.
#[test]
fn test_a_quiet_callee_borrows_a_string_and_an_optional_or_closure_argument_keeps_its_count() {
    assert_borrowing(
        r#"
use system.io
use system.collections.list

fn width(s String) int: s.length()

fn present(b Box?) int
    match b
        Some(x): x.v
        None: 0

class Box
    var v int

    fn init(v int)
        self.v = v

fn run() String
    let names = List(["ab", "cde", "f"])
    var w = 0
    for s in names
        w = w + width(s)
    let boxes = List<Box?>()
    boxes.push(Box(4))
    boxes.push(None)
    boxes.push(Box(5))
    var p = 0
    for b in boxes
        p = p + present(b)
    let grid = List([List([1, 2]), List([3])])
    let count = fn(xs [int]) int: xs.length()
    var c = 0
    for row in grid
        c = c + count(row)
    f"{w} {p} {c}"

println(run())
"#,
        "6 9 3",
        7,
        30,
    );
}

/// Run `code` under the leak check and under the heap guard, expecting
/// `expected` both times.
fn assert_correct(code: &str, expected: &str) {
    assert_runs_with_output(code, expected);
    assert_heap_guard_output(code, expected);
}

/// A callee writes a parameter in place when nothing else holds it, so
/// lending the list an element was read from to `mutate` may empty it: the
/// element keeps its reference.
#[test]
fn test_an_element_of_a_list_lent_to_a_callee_that_clears_it_survives() {
    assert_correct(
        r#"
use system.io
use system.collections.list
use system.collections.array

class Box
    var v int

    fn init(v int)
        self.v = v
fn mutate(xs [Box]) int
    var own = xs
    own.clear()
    own.length()
fn t() String
    var xs = List([Box(1), Box(2)])
    let b = xs[0]
    let n = mutate(xs)
    let c = Box(99)
    f"{b.v} {c.v}"
println(t())
"#,
        "1 99",
    );
}

/// The same through a struct root: `eat` clears the list inside the struct
/// it is lent.
#[test]
fn test_an_element_of_a_struct_lent_to_a_callee_that_clears_it_survives() {
    assert_correct(
        r#"
use system.io
use system.collections.list
use system.collections.array

class Box
    var v int

    fn init(v int)
        self.v = v
struct S
    items [Box]
fn eat(s S) int
    var own = s
    own.items.clear()
    0
fn t() int
    let s = S(List([Box(1), Box(2)]))
    let b = s.items[0]
    eat(s)
    b.v
println(f"{t()}")
"#,
        "1",
    );
}

/// `check` walks a tree it is lent: the children it reads out of its
/// parameter's class fields stay held by the tree while it recurses, and the
/// recursion releases and replaces nothing.
const TREE_WALK: &str = r#"
use system.io

class Node
    var left Node?
    var right Node?

    fn init(left Node?, right Node?)
        self.left = left
        self.right = right

fn bottom_up(depth int) Node
    if depth == 0
        return Node(None, None)
    Node(bottom_up(depth - 1), bottom_up(depth - 1))

fn check(node Node) int
    match node.left
        Some(l)
            match node.right
                Some(r): return 1 + check(l) + check(r)
                None: return 1
        None: return 1

println(f"{check(bottom_up(3))}")
"#;

#[test]
fn test_the_children_a_tree_walk_reads_out_of_its_parameter_take_no_reference() {
    let check = emitted_body(TREE_WALK, "miri.check");
    for field in ["_1.0", "_1.1"] {
        assert!(
            !check.contains(&format!("incref {field};")),
            "the read of {field} is retained:\n{check}"
        );
    }
    assert!(!check.contains("decref "), "a release in:\n{check}");
}

/// The seven inner nodes each read two children without a retain or a
/// release, and building them retains nothing: each of the fifteen nodes and
/// the printed string is released once.
#[test]
fn test_a_tree_walk_counts_only_the_tree_it_builds() {
    assert_borrowing(TREE_WALK, "15", 0, 16);
    for level in ["0", "3"] {
        assert_output_at(TREE_WALK, level, "15");
    }
}

/// A node class whose `cut` empties the left child: each program below
/// reads `left` out of a parameter, cuts it some way the body never names,
/// allocates a node that may reuse the freed block, and reads the child.
const CUT_NODE: &str = r#"
use system.io

class Node
    var left Node?
    var parent Node?
    var v int

    fn init(left Node?, v int)
        self.left = left
        self.parent = None
        self.v = v

    fn cut()
        self.left = None
"#;

/// Run `program` after [`CUT_NODE`] at both optimization levels, expecting
/// the child's value read after the cut, and expect `function` to retain the
/// child it reads out of `field`.
fn assert_cut_child_survives(program: &str, function: &str, field: &str) {
    let code = format!("{CUT_NODE}{program}");
    for level in ["0", "3"] {
        assert_output_at(&code, level, "62");
    }
    let body = emitted_body(&code, function);
    assert!(
        body.contains(&format!("incref {field};")),
        "the read of {field} is not retained:\n{body}"
    );
}

#[test]
fn test_a_child_of_a_parameter_its_own_method_cuts_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
fn probe(node out Node) int
    match node.left
        Some(l)
            node.cut()
            let junk = Node(None, 55)
            l.v + junk.v
        None: 0

var root = Node(Node(None, 7), 1)
println(f"{probe(out root)}")
"#,
        "miri.probe",
        "_1.0",
    );
}

#[test]
fn test_a_child_cut_through_a_second_parameter_naming_the_same_node_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
fn alias(a Node, b Node) int
    match a.left
        Some(l)
            var own = b
            own.cut()
            let junk = Node(None, 55)
            l.v + junk.v
        None: 0

let n = Node(Node(None, 7), 1)
println(f"{alias(n, n)}")
"#,
        "miri.alias",
        "_1.0",
    );
}

#[test]
fn test_a_child_cut_by_a_callee_through_a_back_pointer_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
fn walk(n Node) int
    match n.left
        Some(l)
            let s = up(l)
            let junk = Node(None, 55)
            l.v + junk.v + s
        None: 0

fn up(c Node) int
    match c.parent
        Some(p)
            p.cut()
            0
        None: 0

var child = Node(None, 7)
let root = Node(child, 1)
child.parent = root
println(f"{walk(root)}")
"#,
        "miri.walk",
        "_1.0",
    );
}

#[test]
fn test_a_child_cut_by_a_closure_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
fn clos(n Node) int
    let g = fn() int
        n.cut()
        0
    match n.left
        Some(l)
            let z = g()
            let junk = Node(None, 55)
            l.v + junk.v + z
        None: 0

println(f"{clos(Node(Node(None, 7), 1))}")
"#,
        "miri.clos",
        "_1.0",
    );
}

#[test]
fn test_a_child_cut_by_a_trait_method_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
trait Cutter
    fn act(n out Node) int

class RealCutter implements Cutter
    fn init()
        let x = 0

    fn act(n out Node) int
        n.cut()
        0

fn virt(c Cutter, n out Node) int
    match n.left
        Some(l)
            let z = c.act(out n)
            let junk = Node(None, 55)
            l.v + junk.v + z
        None: 0

var root = Node(Node(None, 7), 1)
println(f"{virt(RealCutter(), out root)}")
"#,
        "miri.virt",
        "_2.0",
    );
}

#[test]
fn test_a_child_cut_by_a_drop_hook_keeps_its_reference() {
    assert_cut_child_survives(
        r#"
class Hook
    var target Node

    fn init(target Node)
        self.target = target

    fn drop()
        self.target.cut()

fn hooked(n Node) int
    match n.left
        Some(l)
            var h = Hook(n)
            h = Hook(Node(None, 0))
            let junk = Node(None, 55)
            l.v + junk.v
        None: 0

println(f"{hooked(Node(Node(None, 7), 1))}")
"#,
        "miri.hooked",
        "_1.0",
    );
}

/// `h.wipe()` empties the list the parameter `xs` names through a class
/// field, so the element read out of `xs` keeps its reference.
#[test]
fn test_an_element_of_a_parameter_list_a_callee_empties_is_retained() {
    let code = r#"
use system.io
use system.collections.list

class Node
    var v int

    fn init(v int)
        self.v = v

class Holder
    var items [Node]

    fn init(items [Node])
        self.items = items

    fn wipe()
        self.items.clear()

fn probe(h out Holder, xs [Node]) int
    let x = xs[0]
    h.wipe()
    let junk = Node(55)
    x.v + junk.v

var h = Holder(List([Node(7), Node(4)]))
println(f"{probe(out h, h.items)}")
"#;
    for level in ["0", "3"] {
        assert_output_at(code, level, "62");
    }
    let probe = emitted_body(code, "miri.probe");
    assert!(
        probe.contains("incref _2["),
        "the element is not retained:\n{probe}"
    );
}

/// A map hands back an entry as a borrow: the map's reference holds it, and
/// the entry local holds none. Each read below is taken out of such an entry
/// whose map a method then replaces, so each keeps a reference of its own.
const REPLACED_MAP_ENTRIES: &str = r#"
use system.io
use system.collections.list
use system.collections.map

class Node
    var v int
    fn init(v int)
        self.v = v

struct Reg
    xs [Node]
    n Node
    name String

struct Pair
    a Node
    b Node

class Holder
    var m {int: Reg}
    var ml {int: [Node]}
    var ms {int: Pair}
    fn init()
        self.m = {1: Reg(xs: List([Node(7)]), n: Node(8), name: "a-long-string-value-to-live-on-the-heap-aaaaaaaaaaaa")}
        self.ml = {1: List([Node(9)])}
        self.ms = {1: Pair(a: Node(7), b: Node(8))}
    fn clr()
        self.m = {}
        self.ml = {}
        self.ms = {}

fn element_of_a_field(h out Holder) int
    let x = h.m[1].xs[0]
    h.clr()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn field(h out Holder) int
    let x = h.m[1].n
    h.clr()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn string_field(h out Holder) int
    let s = h.m[1].name
    h.clr()
    let junk = "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ"
    s.length() + junk.length()

fn element(h out Holder) int
    let x = h.ml[1][0]
    h.clr()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn whole_entry(h out Holder) int
    let l = h.ml[1]
    h.clr()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    l[0].v + l.length() + junk.length()

fn struct_field(h out Holder) int
    let x = h.ms[1].a
    h.clr()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn peek(h Holder) int
    let x = h.m[1].n
    x.v + 1

fn main()
    var h = Holder()
    println(f"{element_of_a_field(out h)}")
    h = Holder()
    println(f"{field(out h)}")
    h = Holder()
    println(f"{string_field(out h)}")
    h = Holder()
    println(f"{element(out h)}")
    h = Holder()
    println(f"{whole_entry(out h)}")
    h = Holder()
    println(f"{struct_field(out h)}")
    println(f"{peek(Holder())}")
"#;

#[test]
fn test_a_value_read_out_of_a_map_entry_a_method_replaces_keeps_its_reference() {
    for level in ["0", "3"] {
        assert_output_at(REPLACED_MAP_ENTRIES, level, "15\n16\n117\n17\n18\n15\n9");
    }
    let field = emitted_body(REPLACED_MAP_ENTRIES, "miri.field");
    assert!(
        field.contains("incref _4.1;"),
        "the read out of the entry is not retained:\n{field}"
    );
}

/// With nothing in range that may release what another name holds, a read
/// out of a map entry borrows it.
#[test]
fn test_a_value_read_out_of_a_map_entry_nothing_replaces_takes_no_reference() {
    let peek = emitted_body(REPLACED_MAP_ENTRIES, "miri.peek");
    assert!(
        peek.contains("= use copy _4.1;") && !peek.contains("incref _4.1;"),
        "the read out of the entry is retained:\n{peek}"
    );
}

/// A map the body owns, rebound or emptied while a value read out of its
/// entry is held: the release reaches nothing another name holds, so only
/// naming the map as the borrow's owner keeps the value.
#[test]
fn test_a_value_read_out_of_an_entry_of_a_local_map_survives_the_map_changing() {
    let code = r#"
use system.io
use system.collections.list
use system.collections.map

class Node
    var v int
    fn init(v int)
        self.v = v

struct W
    n Node

fn rebound() int
    var m = {1: W(n: Node(8))}
    let x = m[1].n
    m = {2: W(n: Node(3))}
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn cleared() int
    var m = {1: W(n: Node(8))}
    let x = m[1].n
    m.clear()
    let junk = List([55, 56, 57, 58, 59, 60, 61, 62])
    x.v + junk.length()

fn main()
    println(f"{rebound()}")
    println(f"{cleared()}")
"#;
    for level in ["0", "3"] {
        assert_output_at(code, level, "16\n16");
    }
}

/// A class instance that is no resource may be held by another name: here
/// the token a stored closure captured holds the same shelf, and its hook,
/// run when the closure is replaced, writes the shelf's list. A read of that
/// list keeps a reference of its own across the release, so it still reads
/// the list it was given.
#[test]
fn a_read_through_a_shared_instance_survives_a_hook_writing_it_through_another_holder() {
    let code = r#"
use system.collections.list

class Shelf
    public var items [int]
    public var cb fn() int

class Token
    public var id int
    public var shelf Shelf
    fn drop(self)
        self.shelf.items = List([7])
        println("token dropped")

fn main()
    var h = Shelf(items: List([1, 2, 3]), cb: fn() int: 0)
    let t = Token(id: 1, shelf: h)
    h.cb = fn() int: t.id
    let x = h.items
    h.cb = fn() int: 5
    println(f"{x[0]} {h.items[0]}")
"#;
    assert_heap_guard_output(code, "token dropped\n1 7");
}

/// As above, with the closure removed from a list beside the read field by a
/// call handed only that list: the hook of the token the closure captured
/// still writes the shelf's list through another holder, so a read of that
/// list keeps a reference of its own across the call.
#[test]
fn a_read_through_a_shared_instance_survives_a_call_beside_it_running_a_hook_through_another_holder(
) {
    let code = r#"
use system.collections.list

class Shelf
    public var items [int]
    public var cbs [fn() int]

class Token
    public var id int
    public var shelf Shelf
    fn drop(self)
        self.shelf.items = List([7])
        println("token dropped")

fn main()
    var h = Shelf(items: List([1, 2, 3]), cbs: List<fn() int>())
    let t = Token(id: 1, shelf: h)
    h.cbs.push(fn() int: t.id)
    let x = h.items
    h.cbs.remove_at(0)
    println(f"{x[0]} {h.items[0]}")
"#;
    assert_heap_guard_output(code, "token dropped\n1 7");
}

/// A loop that only reads its binding walks the list `g` holds and does not
/// change, so the value it walks borrows `g`: no retain when the loop starts
/// and no release when it ends. Building the list makes the three rows and
/// the list; nothing else is counted.
#[test]
fn a_loop_reading_its_rows_walks_the_list_without_a_reference_of_its_own() {
    assert_borrowing(
        r#"
use system.collections.list

fn main()
    var g = List([List([3, 1]), List([2, 0]), List([5, 4])])
    var total = 0
    for row in g
        total += row.length()
    println(f"{total}")
"#,
        "6",
        0,
        12,
    );
}

/// A loop that reads its binding but pushes onto the list it walks still
/// walks the list as it was when the loop began: the value it walks keeps a
/// reference of its own, so the push copies `g` and the loop runs three
/// passes.
#[test]
fn a_loop_pushing_onto_the_list_it_reads_walks_the_list_as_it_began() {
    let code = r#"
use system.collections.list

fn main()
    var g = List([List([3, 1]), List([2, 0]), List([5, 4])])
    var passes = 0
    for row in g
        passes += 1
        g.push(List([row.length()]))
    println(f"{passes} {g.length()} {g[5][0]}")
"#;
    assert_heap_guard_output(code, "3 6 2");
    let line = rc_stats(code, &[]);
    assert!(
        line.contains("dup=1 "),
        "the walked list keeps its reference: {line}"
    );
}
