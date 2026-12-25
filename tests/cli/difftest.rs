// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri difftest` runs each program compiled and interpreted and reports
//! where the two differ: a divergence is named by the first byte of output
//! at which the engines part, or by how each run stopped.

use crate::utils::miri_cmd;
use miri::cli::difftest::{compare, first_difference, Ending, Outcome, Verdict};

fn outcome(stdout: &str, ending: Ending) -> Outcome {
    Outcome {
        stdout: stdout.as_bytes().to_vec(),
        ending,
    }
}

#[test]
fn the_first_difference_is_the_first_byte_the_outputs_part_at() {
    assert_eq!(first_difference(b"abc", b"abc"), None);
    assert_eq!(first_difference(b"abc", b"abd"), Some(2));
    assert_eq!(first_difference(b"ab", b"abc"), Some(2));
    assert_eq!(first_difference(b"", b"x"), Some(0));
}

#[test]
fn runs_that_print_alike_and_stop_alike_agree() {
    let compiled = outcome("6\n", Ending::Exited(0));
    let interpreted = outcome("6\n", Ending::Exited(0));
    assert_eq!(compare(compiled, interpreted), Verdict::Agree);
    let trapped = |text: &str| outcome("partial\n", Ending::Faulted(text.to_string()));
    let verdict = compare(
        trapped("Runtime error: integer overflow"),
        trapped("stopped: integer overflow"),
    );
    assert_eq!(
        verdict,
        Verdict::Agree,
        "two faults agree whatever each engine calls them"
    );
}

/// A planted miscompile: one byte of one engine's output changed is a
/// divergence at that byte.
#[test]
fn a_planted_miscompile_is_reported_at_the_byte_it_changes() {
    let compiled = outcome("total=4718\n", Ending::Exited(0));
    let interpreted = outcome("total=4719\n", Ending::Exited(0));
    let Verdict::Diverge { first_byte, .. } = compare(compiled, interpreted) else {
        panic!("a changed byte went unseen");
    };
    assert_eq!(first_byte, Some(9));
}

#[test]
fn a_run_that_stops_differently_diverges_even_when_the_output_agrees() {
    let compiled = outcome("", Ending::Exited(0));
    let interpreted = outcome(
        "",
        Ending::Faulted("a touch of allocation #0, freed earlier".to_string()),
    );
    let Verdict::Diverge { first_byte, .. } = compare(compiled, interpreted) else {
        panic!("a fault only the interpreter saw went unseen");
    };
    assert_eq!(first_byte, None);
}

/// A directory of programs: one both engines run alike, one the
/// interpreter does not run yet, which is listed with the reason.
#[test]
fn a_directory_is_compared_program_by_program() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("sum.mi"),
        "use system.io\n\nfn sum(n int) int\n    var total = 0\n    for i in 1..=n\n        total = total + i\n    return total\n\nprintln(f\"{sum(10)}\")\n",
    )
    .expect("the program is written");
    std::fs::write(
        dir.path().join("optional_struct.mi"),
        "use system.io\n\nstruct Point\n    x int\n    y int\n\nlet a = Some(Point(x: 1, y: 2))\nlet b = Some(Point(x: 1, y: 2))\nprintln(f\"{a == b}\")\n",
    )
    .expect("the program is written");
    let output = miri_cmd()
        .arg("difftest")
        .arg(dir.path())
        .output()
        .expect("miri runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("2 program(s): 1 agree, 0 diverge, 1 not compared"),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "optional_struct.mi: the interpreter does not run an equality of optionals of \
             values held as their bytes"
        ),
        "{stdout}"
    );
}

#[test]
fn no_program_under_the_paths_is_an_error() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let output = miri_cmd()
        .arg("difftest")
        .arg(dir.path())
        .output()
        .expect("miri runs");
    assert_eq!(output.status.code(), Some(2));
}

/// Both engines build an instance whose fields `init` is the first to
/// assign, a field held as its own bytes and a class field among them.
#[test]
fn an_instance_its_init_fills_runs_alike_in_both_engines() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("fields.mi"),
        r#"use system.io

struct Point
    x int
    y int

class Inner
    var n int
    fn init(n int)
        self.n = n

class Outer
    var tag = 7
    var inner Inner
    var at Point
    var small i8
    var next Inner?
    fn init(k int)
        self.small = 3
        self.at = Point(k, k + 1)
        self.inner = Inner(k)

var total = 0
for k in 0..4
    let o = Outer(k)
    total += o.inner.n + o.at.y + o.tag
println(f"{total}")
"#,
    )
    .expect("the program is written");
    let output = miri_cmd()
        .arg("difftest")
        .arg(dir.path())
        .output()
        .expect("difftest runs");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 agree"),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `==` on a class other classes extend compares the runtime classes, then
/// calls the runtime class's `equals` through its vtable slot, and `hash`
/// reaches the runtime class's body through its own: both engines dispatch
/// on the class each instance was built as, and agree.
#[test]
fn equality_and_hashing_across_inheritance_run_alike_in_both_engines() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("equality.mi"),
        r#"use system.io

class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag

fn main()
    let a Named = Named("x")
    let b Named = Tagged("x", 1)
    let c Named = Tagged("x", 1)
    let d Named = Tagged("x", 2)
    let e Named = Named("x")
    println(f"{a == b} {b == a} {b == c} {c == d} {a == e} {b != d} {b.hash() == c.hash()} {a.hash() == e.hash()}")
"#,
    )
    .expect("the program is written");
    let output = miri_cmd()
        .arg("difftest")
        .arg(dir.path())
        .output()
        .expect("difftest runs");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 agree"),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
