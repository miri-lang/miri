// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Collections under `miri run --interp`: built, read, written and released
//! by the runtime as the compiled program does, each element handed to the
//! runtime by address, and each index checked against its collection's
//! length at the statement that reads it.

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
            && stderr.contains("index out of bounds: index 3 of a `Array(int, 3)` of length 3"),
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
        stderr.contains("index out of bounds: index -1 of a `List(int)` of length 1"),
        "{stderr}"
    );
}

/// A collection whose elements need the runtime to call back into compiled
/// code, to release a string here, is refused where it is built, naming
/// the type, rather than run without its callbacks.
#[test]
fn a_collection_of_counted_elements_is_refused_where_it_is_built() {
    let stderr = stopped("use system.io\n\nlet names = [\"a\", \"b\"]\nprintln(names[0])\n");
    assert!(
        stderr.contains("a form the interpreter does not run yet: a `Array(String, 2)`, whose")
            && stderr.contains(", at main bb0["),
        "{stderr}"
    );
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
    println(f"{total} {s.element_at(0) + s.element_at(1) + s.element_at(2)}")
"#;

/// A set is walked element by element through its shared body, which hands
/// each element back as its type parameter's word.
#[test]
fn a_set_is_walked_element_by_element_as_compiled() {
    assert_eq!(interpreted_as_compiled(WALKED), "12 12\n");
}
