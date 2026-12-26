// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The runtime calling back into `miri run --interp`: a collection's element
//! callbacks (release, copy, order, match, hash) and a closure handed to a
//! runtime entry point each re-enter the interpreter, which runs the
//! element's plans and bodies, so the run prints what the compiled program
//! prints and leaks nothing; a fault inside a callback stops the run at the
//! statement it faulted at.

use crate::hook_check_pending::hook_checked_output;
use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

/// The output of `miri run` with `flags` on `content`, its leak check on,
/// and its exit code.
fn run(content: &str, flags: &[&str]) -> (String, String, Option<i32>) {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    let output = hook_checked_output(
        miri_cmd()
            .env("MIRI_LEAK_CHECK", "1")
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

/// A list of strings, grown, read, written, sorted through `compare` and
/// copied through its element copy, then released element by element.
#[test]
fn a_list_of_strings_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.list

fn main()
    var xs = List<String>()
    xs.push("pear")
    xs.push(f"apple{1}")
    xs.push("fig")
    xs[2] = f"date{2}"
    println(f"{xs.length()} {xs[0]} {xs[1]} {xs[2]}")
    xs.sort()
    let ys = xs.clone()
    println(f"{ys[0]} {ys[1]} {ys[2]}")
"#;
    assert_eq!(
        interpreted_as_compiled(program),
        "3 pear apple1 date2\napple1 date2 pear\n"
    );
}

/// A map from integers to strings releases each value it replaces and each
/// it holds when it goes.
#[test]
fn a_map_of_integers_to_strings_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.map

fn main()
    var m = Map<int, String>()
    m[1] = f"one{1}"
    m[2] = "two"
    m[2] = f"deux{2}"
    println(f"{m.length()} {m[1]} {m[2]}")
"#;
    assert_eq!(interpreted_as_compiled(program), "2 one1 deux2\n");
}

/// A set of a class matches its elements through the class's own `equals`
/// and places them by its own `hash`, each run by the interpreter.
#[test]
fn a_set_of_a_class_with_its_own_hash_and_equals_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.set

class Point
    x int
    y int

    fn init(x int, y int)
        self.x = x
        self.y = y

    public fn equals(other Point) bool
        return self.x == other.x and self.y == other.y

    public fn hash() int
        return hash_combine(self.x.hash(), self.y.hash())

fn main()
    var s = Set<Point>()
    s.add(Point(1, 2))
    s.add(Point(1, 2))
    s.add(Point(3, 4))
    println(f"{s.length()} {s.contains(Point(3, 4))} {s.contains(Point(4, 3))}")
"#;
    assert_eq!(interpreted_as_compiled(program), "2 true false\n");
}

/// A set of optionals held as their bytes matches its elements through the
/// field-by-field walk compiled from the optional's layout: equal payloads
/// are one element, every `None` is one element, `-0.0` and `0.0` are one
/// element, and a struct payload is compared member by member.
#[test]
fn a_set_of_optionals_matched_field_by_field_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.set

struct Point
    x int
    y int

fn main()
    var s = Set<int?>()
    s.add(Some(1))
    s.add(Some(1))
    s.add(None)
    s.add(None)
    s.add(Some(2))
    var zeros = Set<f64?>()
    zeros.add(Some(0.0))
    zeros.add(Some(-0.0))
    var points = Set<Point?>()
    points.add(Some(Point(x: 1, y: 2)))
    points.add(Some(Point(x: 1, y: 2)))
    points.add(Some(Point(x: 2, y: 1)))
    println(f"{s.length()} {s.contains(Some(2))} {s.contains(Some(3))} {s.contains(None)}")
    println(f"{zeros.length()} {points.length()} {points.contains(Some(Point(x: 2, y: 1)))}")
"#;
    assert_eq!(
        interpreted_as_compiled(program),
        "3 true false true\n1 2 true\n"
    );
}

/// A list of closures, one capturing a value, each called out of its slot
/// and released with the list.
#[test]
fn a_list_of_closures_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.list

fn main()
    let k = 10
    var fs = List<fn(int) int>()
    fs.push(fn(x int) int: x + k)
    fs.push(fn(x int) int: x * 2)
    println(f"{fs.length()} {fs[0](1)} {fs[1](5)}")
"#;
    assert_eq!(interpreted_as_compiled(program), "2 11 10\n");
}

/// `sorted_by` hands the runtime a closure, which the runtime calls through
/// its trampoline for every pair it orders.
#[test]
fn sorted_by_a_closure_runs_as_compiled() {
    let program = r#"use system.io
use system.collections.list

fn main()
    let xs = [3, 1, 2]
    let ys = xs.sorted_by(fn(a int, b int) int: b - a)
    println(f"{ys[0]} {ys[1]} {ys[2]}")
"#;
    assert_eq!(interpreted_as_compiled(program), "3 2 1\n");
}

/// A closure the runtime calls that divides by zero stops the interpreted
/// run at the closure's statement, as the compiled program stops.
#[test]
fn a_fault_inside_a_closure_the_runtime_calls_stops_at_its_statement() {
    let program = r#"use system.io
use system.collections.list

fn main()
    let xs = [3, 1, 2]
    let ys = xs.sorted_by(fn(a int, b int) int: a / (b - b))
    println(f"{ys[0]}")
"#;
    let compiled = run(program, &[]);
    assert_ne!(compiled.2, Some(0), "{}", compiled.1);
    let (stdout, stderr, code) = run(program, &["--interp"]);
    assert_eq!(code, Some(101), "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("the interpreter stopped the program: miri.$lambda")
            && stderr.contains("bb0[")
            && stderr.contains("division by zero"),
        "{stderr}"
    );
}
