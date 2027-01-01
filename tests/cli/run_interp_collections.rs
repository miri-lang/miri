// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Collections under `miri run --interp`: built, read, written and released
//! by the runtime as the compiled program does, each element handed to the
//! runtime by address, and each index checked against its collection's
//! length at the statement that reads it.

use crate::hook_check_pending::hook_checked_output;
use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

/// The output of `miri run` with `flags` on `content`, its leak check on,
/// and its exit code.
fn run(content: &str, flags: &[&str]) -> (String, String, Option<i32>) {
    run_with_guard(content, flags, "0")
}

/// [`run`], with the heap guard on when `guard` is `"1"`.
fn run_with_guard(content: &str, flags: &[&str], guard: &str) -> (String, String, Option<i32>) {
    run_with_checks(content, flags, ("1", guard))
}

/// The output of `miri run` with `flags` on `content`, its leak check and
/// its heap guard each on when `"1"`, and its exit code.
fn run_with_checks(
    content: &str,
    flags: &[&str],
    (leak_check, guard): (&str, &str),
) -> (String, String, Option<i32>) {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    let output = hook_checked_output(
        miri_cmd()
            .env("MIRI_LEAK_CHECK", leak_check)
            .env("MIRI_HEAP_GUARD", guard)
            .arg("run")
            .args(flags)
            .arg(file.path()),
    );
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

/// The stdout of `content` run interpreted, checked to be the compiled
/// program's, with both runs ending cleanly and leaking nothing.
fn interpreted_as_compiled(content: &str) -> String {
    let compiled = run(content, &[]);
    let interpreted = run(content, &["--interp"]);
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert!(
        !interpreted.1.contains("MIRI_LEAK_CHECK"),
        "{}",
        interpreted.1
    );
    assert_eq!(interpreted.0, compiled.0);
    interpreted.0
}

const COLLECTIONS: &str = r#"use system.io
use system.collections.list
use system.collections.map
use system.collections.set

fn main()
    var xs = List<int>()
    xs.push(5)
    xs.push(7)
    xs[0] = 9
    println(f"{xs.length()} {xs[0]} {xs[1]}")
    var ys = [1, 2, 3]
    ys[2] = 30
    println(f"{ys[2]} {ys.length()} {ys.sum()}")
    var m = Map<int, int>()
    m[1] = 10
    m[2] = 20
    m[2] = 25
    println(f"{m.length()} {m[2]}")
    var s = Set<int>()
    s.add(4)
    s.add(4)
    s.add(-1)
    println(f"{s.length()} {s.contains(4)} {s.contains(5)}")
    let flags = [true, false, true]
    println(f"{flags[1]} {flags.length()}")
"#;

/// A list, an array, a map and a set of integers or booleans are built,
/// grown, indexed, written and released as the compiled program does: every
/// element crosses to the runtime as the address of its bytes, and every
/// length and element is read through the collection's header.
#[test]
fn collections_of_integers_run_as_compiled() {
    assert_eq!(
        interpreted_as_compiled(COLLECTIONS),
        "2 9 7\n30 3 Some(33)\n2 25\n2 true false\nfalse 3\n"
    );
}

const SHARED: &str = r#"use system.io
use system.collections.list

fn main()
    let small = List<i32>()
    var grown = small
    grown.push(3)
    grown.push(-4)
    println(f"{grown[1]} {grown.length()} {small.length()}")
"#;

/// A list written through a second binding is copied first, and the copy
/// holds elements at their own width: the binding it was copied from keeps
/// its length.
#[test]
fn a_list_grown_through_a_second_binding_leaves_the_first_alone() {
    assert_eq!(interpreted_as_compiled(SHARED), "-4 2 0\n");
}

const LOOPED: &str = r#"use system.io

fn main()
    let xs = [3, 4, 5, 6]
    var total = 0
    var i = 0
    while i < xs.length()
        total = total + xs[i]
        i = i + 1
    println(f"{total}")
"#;

/// A loop indexing a collection it leaves unchanged reads the collection's
/// header once ahead of the loop; the interpreter checks every index inside
/// the loop against the header as it was read.
#[test]
fn a_loop_over_an_unchanged_array_reads_its_header_once() {
    assert_eq!(interpreted_as_compiled(LOOPED), "18\n");
}

/// The stderr of `content` run interpreted, checked to stop at a fault.
fn stopped(content: &str) -> String {
    let (stdout, stderr, code) = run(content, &["--interp"]);
    assert_eq!(code, Some(101), "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    stderr
}

/// An index past the end stops the run at the statement that reads it,
/// naming the index and the length, before the slot is touched.
#[test]
fn an_index_past_the_end_stops_the_interpreted_run_at_its_statement() {
    let stderr = stopped(
        "use system.io\n\nfn main()\n    let xs = [1, 2, 3]\n    var i = 0\n    i = 3\n    println(f\"{xs[i]}\")\n",
    );
    assert!(
        stderr.contains("the interpreter stopped the program: main bb0[")
            && stderr.contains("index out of bounds: index 3 of a `[int; 3]` of length 3"),
        "{stderr}"
    );
}

/// A negative index is out of every bound, written through as read.
#[test]
fn a_negative_index_written_through_stops_the_interpreted_run() {
    let stderr = stopped(
        "use system.collections.list\n\nfn main()\n    var xs = List<int>()\n    xs.push(1)\n    var i = 0\n    i = -1\n    xs[i] = 2\n",
    );
    assert!(
        stderr.contains("index out of bounds: index -1 of a `[int]` of length 1"),
        "{stderr}"
    );
}

/// A collection whose elements the runtime releases through a callback,
/// a string here, registers that callback where it is built and runs as
/// compiled.
#[test]
fn a_collection_of_counted_elements_runs_as_compiled() {
    let program = "use system.io\n\nlet names = [\"a\", \"b\"]\nprintln(names[0])\n";
    assert_eq!(interpreted_as_compiled(program), "a\n");
}

const WALKED: &str = r#"use system.io
use system.collections.set

fn main()
    var s = Set<int>()
    s.add(3)
    s.add(4)
    s.add(5)
    var total = 0
    for x in s
        total = total + x
    println(f"{total} {s.reduce(0, fn(sum int, x int) int: sum + x)}")
"#;

/// A set is walked element by element through its shared bodies, its
/// iterator's and `reduce`'s, which hand each element back as its type
/// parameter's word.
#[test]
fn a_set_is_walked_element_by_element_as_compiled() {
    assert_eq!(interpreted_as_compiled(WALKED), "12 12\n");
}

const STRUCT_ARRAY: &str = r#"use system.io

struct Point
    x int
    y f32

fn main()
    var points = [Point(x: 1, y: 0.5), Point(x: 2, y: 1.5), Point(x: 3, y: 2.5)]
    points[1] = Point(x: 20, y: 4.0)
    var total = 0
    var sum f32 = 0.0
    var i = 0
    while i < points.length()
        total = total + points[i].x
        sum = sum + points[i].y
        i = i + 1
    println(f"{total} {sum} {points[1].x} {points.length()}")
"#;

/// An array literal of structs holds each element as its bytes in a slot as
/// wide as the element layout's stride, and an index reads and writes the
/// element there as the compiled program does.
#[test]
fn an_array_of_structs_runs_as_compiled() {
    assert_eq!(interpreted_as_compiled(STRUCT_ARRAY), "24 7.0 20 3\n");
}

/// An index past the end of an array of structs stops the run at the
/// statement that reads it, before the slot is touched.
#[test]
fn an_index_past_the_end_of_an_array_of_structs_stops_the_interpreted_run() {
    let stderr = stopped(
        "use system.io\n\nstruct P\n    x int\n    y int\n\nfn main()\n    let ps = [P(x: 1, y: 2), P(x: 3, y: 4)]\n    var i = 0\n    i = 2\n    println(f\"{ps[i].x}\")\n",
    );
    assert!(
        stderr.contains("index out of bounds: index 2 of a `[P; 2]` of length 2"),
        "{stderr}"
    );
}

const STRUCT_MAP: &str = r#"use system.io
use system.collections.map

struct Cell
    count int
    weight float

fn main()
    var cells = Map<String, Cell>()
    cells.set("a", Cell(count: 1, weight: 2.5))
    cells.set("bb", Cell(count: 2, weight: 0.25))
    cells["a"] = Cell(count: 4, weight: 1.0)
    let total = cells.reduce(Cell(count: 0, weight: 0.0), fn(acc Cell, k String, v Cell) Cell: Cell(count: acc.count + v.count + k.length(), weight: acc.weight + v.weight))
    match cells.get("bb")
        Some(cell): println(f"{cell.count} {cell.weight}")
        None: println("none")
    println(f"{total.count} {total.weight} {cells['a'].count} {cells.length()}")
"#;

/// A map of struct values hands each value to the runtime as the address of
/// its bytes, and every value the runtime hands back is written into the
/// caller's bytes, which the run then reads as the compiled program does.
#[test]
fn a_map_of_struct_values_runs_as_compiled() {
    assert_eq!(interpreted_as_compiled(STRUCT_MAP), "2 0.25\n9 1.25 4 2\n");
}

const BOUND_GENERIC_BODIES: &str = r#"use system.io
use system.collections.list
use system.collections.map
use system.collections.set

struct Point
    x int
    y int

class Named
    var name String
    fn init(name String)
        self.name = name

fn listed<T>(a T, b T) [T]
    return List([b, a])

fn keyed<T>(a T, b T) {T}
    var s = Set<T>()
    s.add(a)
    s.add(b)
    s.add(a)
    return s

fn valued<T>(key String, v T) Map<String, T>
    var m = Map<String, T>()
    m[key] = v
    return m

class Shelf<T>
    var items [T]
    fn init(first T)
        self.items = List([first])
    fn doubled() [T]
        return List([self.items[0], self.items[0]])

fn main()
    let words = listed("pear", f"apple{1}")
    println(f"{words[0]} {words.length()}")
    let points = listed(Point(x: 1, y: 2), Point(x: 3, y: 4))
    println(f"{points[0].x} {points[1].y}")
    let names = listed(Named("a" + "b"), Named("c" + "d"))
    println(names[1].name)
    let maybe = listed(Some("x" + "y"), None)
    println(f"{maybe.length()}")
    let keys = keyed("k" + "1", "k" + "2")
    let probe = "k1"
    println(f"{keys.length()} {keys.contains(probe)}")
    let places = valued("p", Point(x: 5, y: 6))
    let key = "p"
    println(f"{places[key].x}")
    let shelf = Shelf<String>("s" + "t")
    let twice = shelf.doubled()
    println(f"{twice.length()} {twice[1]}")
"#;

/// A generic function compiled for one instantiation, and a generic class's
/// method compiled at one instance, register the callbacks of every list,
/// set and map they build for the type their parameter was bound to: the
/// interpreter reads the same open parameters compiled code reads, so a
/// parameter the substitution bound is never taken for one left open.
#[test]
fn collections_built_in_bodies_compiled_for_one_instantiation_run_as_compiled() {
    assert_eq!(
        interpreted_as_compiled(BOUND_GENERIC_BODIES),
        "apple1 2\n3 2\nab\n2\n2 true\n5\n2 st\n"
    );
}

const SHARED_TRAIT_DEFAULTS: &str = r#"use system.io
use system.collections.list

fn main()
    let fixed = [3, 1, 3, 2]
    let once = fixed.unique()
    let back = fixed.reversed()
    let front = fixed.take(2)
    println(f"{once.length()} {once[2]} {back[0]} {front[1]}")
    let sorted = fixed.sorted_by(fn(a int, b int) int: a - b)
    println(f"{sorted.length()} {sorted[0]} {sorted[3]}")
    let grown = List([5, 4, 5, 6])
    let kept = grown.filter(fn(x int) bool: x > 4)
    let doubled = grown.map(fn(x int) int: x * 2)
    let tail = grown.skip(1)
    let distinct = grown.unique()
    println(f"{kept.length()} {doubled[3]} {tail[0]} {distinct.length()}")
"#;

/// A trait default an array or a list inherits is copied into the class
/// with the trait's element parameter substituted by the class's own, still
/// open, so the copy's open parameters name the element though its type
/// parameters do not. An array or a list of integers runs that shared copy;
/// each list the copy builds holds the parameter left open, so it registers
/// no element callback, and the run matches the compiled one.
#[test]
fn collections_built_in_a_shared_trait_default_copy_run_as_compiled() {
    assert_eq!(
        interpreted_as_compiled(SHARED_TRAIT_DEFAULTS),
        "3 2 2 1\n4 1 3\n3 12 4 3\n"
    );
}

/// The output of `miri run` with `flags` on a program whose `main.mi` is
/// `main` and which imports `local.keys`, whose source is `keys`, with its
/// leak check on, and its exit code.
fn run_with_module(main: &str, keys: &str, flags: &[&str]) -> (String, String, Option<i32>) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(dir.path().join("keys.mi"), keys).expect("the module is written");
    let entry = dir.path().join("main.mi");
    std::fs::write(&entry, main).expect("the program is written");
    let output = hook_checked_output(
        miri_cmd()
            .env("MIRI_LEAK_CHECK", "1")
            .arg("run")
            .args(flags)
            .arg(&entry),
    );
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

/// A module's generic functions building a list of their parameter, with
/// the parameter spelled `{param}`.
fn list_builders(param: &str) -> String {
    format!(
        "use system.collections.list\n\nfn list_of<{param}>(a {param}, b {param}) [{param}]\n    var xs = List<{param}>()\n    xs.push(a)\n    xs.push(b)\n    return xs\n\nfn literal_of<{param}>(a {param}, b {param}) [{param}]\n    return List([b, a])\n"
    )
}

const ENUM_LISTS: &str = r#"use system.io
use local.keys

enum V
    Low
    High

fn main()
    let xs = list_of(V.Low, V.High)
    let ys = literal_of(V.Low, V.High)
    println(f"{xs.length()} {ys.length()}")
    match ys[0]
        V.High: println("high")
        V.Low: println("low")
"#;

/// A module's generic function whose parameter is spelled like the
/// program's own enum, compiled at that enum, lays out and registers the
/// elements of the lists it builds as the enum's bytes, compiled and
/// interpreted alike, as code reading the parameter under another name does.
#[test]
fn a_bound_parameter_spelled_like_a_program_type_registers_that_type() {
    let renamed = run_with_module(ENUM_LISTS, &list_builders("E"), &[]);
    assert_eq!(renamed.2, Some(0), "{}", renamed.1);
    assert_eq!(renamed.0, "2 2\nhigh\n");
    for flags in [&[][..], &["--interp"][..]] {
        let run = run_with_module(ENUM_LISTS, &list_builders("V"), flags);
        assert_eq!(run.2, Some(0), "{flags:?}: {}", run.1);
        assert!(!run.1.contains("MIRI_LEAK_CHECK"), "{flags:?}: {}", run.1);
        assert_eq!(run.0, renamed.0, "{flags:?}");
    }
}

/// Strings the runtime allocates inside its entry points, which the
/// interpreter first meets in memory the runtime wrote: the parts a split
/// makes, the element a pop takes out of a list into the slot it is handed,
/// a map's value.
const UNSEEN_RUNTIME_BLOCKS: &str = r#"use system.io
use system.collections.list
use system.collections.map

fn main()
    let parts = "a,bb,ccc".split(",")
    var copies = List<String>()
    for part in parts
        copies.push(part)
    var words = List<String>()
    words.push("x")
    words.push(f"y{parts.length()}")
    let last = words.pop()
    var m = Map<String, String>()
    m["k"] = f"v{copies.length()}"
    let got = m.get("k")
    println(f"{copies.length()} {copies[2]} {last} {got}")
"#;

/// With the heap guard on, the interpreter asks it about every word it first
/// meets in runtime memory, and the guard holds each block the runtime
/// allocated live, so the run prints what the compiled program prints. The
/// slot a runtime call writes its result into is no block, and is not asked
/// about.
#[test]
fn blocks_the_runtime_allocates_unseen_run_interpreted_under_the_heap_guard_as_compiled() {
    let compiled = run_with_guard(UNSEEN_RUNTIME_BLOCKS, &[], "1");
    let interpreted = run_with_guard(UNSEEN_RUNTIME_BLOCKS, &["--interp"], "1");
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(interpreted.0, "3 ccc Some(y3) Some(v3)\n");
}

/// Text the run frees, then a split: the runtime hands the freed text's
/// memory out again to a part it makes, which the interpreter first meets
/// in the list the split hands back.
const FREED_TEXT_THEN_SPLIT: &str = r#"use system.io

fn main()
    var s = "ab" + "cd"
    println(s)
    s = "zz"
    let parts = "x,y".split(",")
    let first = parts[0]
    println(f"{s} {first} {parts.length()}")
"#;

/// With the heap guard off, nothing can tell a freed address the runtime
/// handed out again from the freed block, but once the runtime has handed
/// back a block of its own the address may be one it allocated, so the run
/// prints what the compiled program prints. The leak check is off: with it
/// on, the runtime's block cache runs poisoned, and hands the freed text's
/// block to no part of this split.
#[test]
fn a_freed_address_the_runtime_hands_out_again_runs_interpreted_as_compiled() {
    let compiled = run_with_checks(FREED_TEXT_THEN_SPLIT, &[], ("0", "0"));
    let interpreted = run_with_checks(FREED_TEXT_THEN_SPLIT, &["--interp"], ("0", "0"));
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(interpreted.0, "abcd\nzz x 2\n");
}
