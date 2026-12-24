// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Closures under `miri run --interp`: built as the compiled program builds
//! them, called through the function their header names with their
//! environment, and released by their environment's plan. A closure handed
//! to a runtime entry point, which the runtime calls back, stops the run
//! where it is handed over.

use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

/// The output of `miri run` with `flags` on `content`, its leak check on,
/// and its exit code.
fn run(content: &str, flags: &[&str]) -> (String, String, Option<i32>) {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    let output = miri_cmd()
        .env("MIRI_LEAK_CHECK", "1")
        .arg("run")
        .args(flags)
        .arg(file.path())
        .output()
        .expect("miri runs");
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

const CAPTURED_INT: &str = r#"use system.io

fn main()
    let base = 10
    let add = fn(n int) int: base + n
    println(f"{add(5)} {add(-3)}")
"#;

/// A closure capturing an integer holds it in its environment, and a call
/// through the closure reads it back there.
#[test]
fn a_closure_capturing_an_integer_runs_as_compiled() {
    assert_eq!(interpreted_as_compiled(CAPTURED_INT), "15 7\n");
}

const CAPTURED_RESOURCE: &str = r#"use system.io

class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")

fn make() fn() int
    let h = Handle(7)
    return fn() int: h.id

fn main()
    let f = make()
    println(f"read {f()}")
    println("before the end")
"#;

/// A resource a returned closure captures is released once, when the
/// closure's environment goes, at the point the compiled program releases it.
#[test]
fn a_resource_captured_by_a_closure_is_released_once_where_compiled() {
    assert_eq!(
        interpreted_as_compiled(CAPTURED_RESOURCE),
        "read 7\nbefore the end\nclosed 7\n"
    );
}

const FUNCTION_VALUE: &str = r#"use system.io

fn triple(x int) int
    return x * 3

fn apply(f fn(x int) int, n int) int
    return f(n)

fn main()
    let g = triple
    println(f"{apply(triple, 4)} {g(5)}")
"#;

/// A named function passed as a value and called through it runs its body.
#[test]
fn a_function_passed_as_a_value_runs_as_compiled() {
    assert_eq!(interpreted_as_compiled(FUNCTION_VALUE), "12 15\n");
}

const MAPPED: &str = r#"use system.io
use system.collections.list

fn main()
    let step = 10
    let xs = List([3, 1, 2])
    let ys = xs.map(fn(x int) int: x * step)
    let zs = ys.filter(fn(y int) bool: y > step)
    println(f"{ys[0]} {ys[1]} {ys[2]} {zs.length()} {zs[0]}")
"#;

/// A capturing closure handed to `map` and `filter`, library code that calls
/// it through its function value, runs once per element as compiled.
#[test]
fn a_closure_handed_to_map_and_filter_runs_as_compiled() {
    assert_eq!(interpreted_as_compiled(MAPPED), "30 10 20 2 30\n");
}

const FAULT_IN_CLOSURE: &str = r#"use system.io
use system.collections.list

fn main()
    let zero = 0
    let xs = List([3, 1, 2])
    let ys = xs.map(fn(x int) int: x / zero)
    println(f"{ys[0]}")
"#;

/// A fault inside a closure stops the run at the closure's statement, as it
/// stops the compiled program, and nothing after it runs.
#[test]
fn a_fault_inside_a_closure_stops_the_run() {
    let compiled = run(FAULT_IN_CLOSURE, &[]);
    let interpreted = run(FAULT_IN_CLOSURE, &["--interp"]);
    assert_ne!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(101), "{}", interpreted.1);
    assert!(
        interpreted.1.contains("division by zero"),
        "{}",
        interpreted.1
    );
    assert_eq!(interpreted.0, "");
}

const SORTED_BY: &str = r#"use system.io
use system.collections.list

fn main()
    let xs = List([3, 1, 2])
    let ys = xs.sorted_by(fn(a int, b int) int: b - a)
    println(f"{ys[0]}")
"#;

/// A closure handed to a runtime entry point, which the runtime would call
/// back as compiled code, stops the run where it is handed over, naming the
/// entry point, rather than running without it.
#[test]
fn a_closure_handed_to_the_runtime_stops_the_run_where_it_is_handed() {
    let interpreted = run(SORTED_BY, &["--interp"]);
    assert_eq!(interpreted.2, Some(101), "{}", interpreted.1);
    assert!(
        interpreted
            .1
            .contains("a closure the runtime calls back handed to or from `miri_rt_list_sort_by`"),
        "{}",
        interpreted.1
    );
    assert_eq!(interpreted.0, "");
}
