// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri difftest` runs each program compiled and interpreted and reports
//! where the two differ: a divergence is named by the first byte of output
//! at which the engines part, or by how each run stopped.

use crate::interpreter_comparison::pending::{Reason, LISTED, PENDING};
use crate::interpreter_comparison::{
    hold_to_list, without_clock_readings, without_compiled_options,
};
use crate::utils::miri_cmd;
use miri::cli::difftest::{compare, first_difference, judge, Ending, Outcome, Run, Verdict};
use std::ffi::OsStr;
use std::path::Path;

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

/// Structs of `widths` strings, each built where the buffer of a list just
/// released lay, and written through a second binding, which first asks the
/// runtime whether the struct is shared.
fn structs_in_released_buffers(widths: &[usize]) -> String {
    let mut program = "use system.collections.list\n\n".to_string();
    let mut calls = Vec::new();
    for width in widths {
        let fields: String = (0..*width).map(|i| format!("    f{i} String\n")).collect();
        let values = vec!["f\"a{i}\""; *width].join(", ");
        // The struct's block holds two header words beside its fields, and a
        // buffer as many integers.
        let integers = vec!["i"; width + 2].join(", ");
        program += &format!(
            "struct Wide{width}\n{fields}\n\
             fn released{width}(i int) int\n    let a = List([{integers}])\n    \
             let b = List([{integers}])\n    let c = List([{integers}])\n    \
             return a.length() + b.length() + c.length()\n\n\
             fn written{width}(i int) String\n    let p = Wide{width}({values})\n    \
             var q = p\n    q.f0 = f\"c{{i}}\"\n    return f\"{{p.f0}}{{q.f0}}\"\n\n"
        );
        calls.push(format!(
            "        n += released{width}(i) + written{width}(i).length()\n"
        ));
    }
    let calls = calls.concat();
    program
        + &format!("fn main()\n    var n = 0\n    for i in 0..64\n{calls}    println(f\"{{n}}\")\n")
}

/// The heap guard keeps a record of every buffer it saw released. A block the
/// interpreter builds at the address of one is a live block to it, as the
/// compiled program's is, and no use after free.
#[test]
fn a_struct_built_in_a_released_buffer_runs_alike_under_the_heap_guard() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("released_buffers.mi"),
        structs_in_released_buffers(&[3, 10, 18, 24]),
    )
    .expect("the program is written");
    let output = miri_cmd()
        .env("MIRI_HEAP_GUARD", "1")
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

fn stopped_with(stderr: &str, code: i32) -> Run {
    Run {
        stdout: Vec::new(),
        stderr: stderr.to_string(),
        code: Some(code),
    }
}

/// `miri run` exits with the signal's own code when a signal kills the
/// program, which is a fault and no exit the program chose.
#[test]
fn a_program_a_signal_killed_agrees_with_one_the_interpreter_stopped() {
    let killed = stopped_with("error: terminated by signal 11 (SIGSEGV)\n", 139);
    let stopped = stopped_with(
        "error: the interpreter stopped the program: main bb0[1]: a touch of allocation #0\n",
        101,
    );
    assert_eq!(judge(killed, || Ok(stopped)), Verdict::Agree);
}

#[test]
fn a_program_the_compiler_refuses_is_not_interpreted() {
    let refused = stopped_with("error[MER_TYP_001]: Type mismatch\n", 1);
    let verdict = judge(refused, || panic!("a refused program was interpreted"));
    assert!(matches!(verdict, Verdict::NotCompared(_)), "{verdict:?}");
}

/// A hook that hands `self` to a method retaining and releasing it runs once:
/// the release inside the hook does not drop the instance again.
#[test]
fn a_hook_that_retains_and_releases_its_receiver_runs_once_in_both_engines() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("hook.mi"),
        r#"use system.io

trait Shown
    fn id() int

trait Reads
    fn read(x Shown) int

class Looker implements Reads
    fn init()
        return
    public fn read(x Shown) int
        return x.id()

class Box<T implements Reads> implements Shown
    var item T
    var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        let it = self.item
        println(f"dropped {it.read(self)}")

fn main()
    let _box = Box<Looker>(Looker(), 1)
    println("made")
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

/// A match told apart by comparisons branches on no discriminant, so its
/// subject may be of a type that has none: a float, or a tuple.
#[test]
fn a_match_that_tests_no_discriminant_runs_alike_in_both_engines() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(
        dir.path().join("arms.mi"),
        r#"use system.io

fn of_float(x float) int
    return match x
        1.5: 1
        2.5: 2
        _: 0

fn of_pair(pair (int?, int)) int
    return match pair
        (Some(1), b): b
        (_, b): b * 10

fn main()
    println(f"{of_float(1.5)} {of_float(2.5)} {of_float(3.0)}")
    println(f"{of_pair((Some(1), 2))} {of_pair((None, 2))}")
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

const A_REASON: &Reason = &Reason {
    shows: "a constant table",
    why: "the interpreter reads no constant table",
};

fn not_run(form: &str) -> Verdict {
    Verdict::NotCompared(format!("the interpreter does not run {form} yet"))
}

fn printed_differently() -> Verdict {
    compare(
        outcome("1\n", Ending::Exited(0)),
        outcome("2\n", Ending::Exited(0)),
    )
}

#[test]
fn a_program_off_the_list_passes_only_when_the_engines_agree() {
    assert_eq!(hold_to_list("a::test#1", &Verdict::Agree, None), Ok(()));
    for verdict in [printed_differently(), not_run("a constant table")] {
        let why = hold_to_list("a::test#1", &verdict, None).expect_err("it is not listed");
        assert!(why.contains("a::test#1"), "{why}");
    }
}

#[test]
fn a_listed_program_that_comes_to_agree_fails_and_names_its_entry() {
    let why = hold_to_list("a::test#1", &Verdict::Agree, Some(A_REASON))
        .expect_err("the entry is no longer needed");
    assert!(why.contains("remove its entry"), "{why}");
}

/// An entry covers the gap it names and no other: a program listed because
/// the interpreter does not run it, which now prints something else, fails.
#[test]
fn a_listed_program_passes_only_for_the_reason_listed() {
    let held = hold_to_list("a::test", &not_run("a constant table"), Some(A_REASON));
    assert_eq!(held, Ok(()));
    for verdict in [printed_differently(), not_run("an atomic operation")] {
        let why = hold_to_list("a::test", &verdict, Some(A_REASON)).expect_err("another gap");
        assert!(why.contains(A_REASON.why), "{why}");
    }
}

#[test]
fn an_interpreted_run_keeps_the_programs_own_arguments() {
    let arguments = ["a.mi", "--opt-level", "3", "--", "--format", "x"].map(OsStr::new);
    assert_eq!(
        without_compiled_options(&arguments),
        ["a.mi", "--", "--format", "x"].map(OsStr::new)
    );
}

#[test]
fn a_time_a_program_printed_is_not_compared() {
    let timed = |text: &str| Run {
        stdout: text.as_bytes().to_vec(),
        stderr: String::new(),
        code: Some(0),
    };
    let compiled = without_clock_readings(timed("sum 6\nTime taken: 167 ns\n"));
    let interpreted = without_clock_readings(timed("sum 6\nTime taken: 27917 ns\n"));
    assert_eq!(compiled.stdout, interpreted.stdout);
    let wrong = without_clock_readings(timed("sum 7\nTime taken: 167 ns\n"));
    assert_ne!(compiled.stdout, wrong.stdout);
}

/// The count beside the list moves with every entry, so a longer list is seen
/// in review.
#[test]
fn the_pending_list_holds_the_entries_it_counts() {
    assert_eq!(
        PENDING.len(),
        LISTED,
        "`LISTED` in tests/interpreter_comparison/pending.rs counts the entries beside it"
    );
    let mut keys: Vec<&str> = PENDING.iter().map(|(key, _)| *key).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), PENDING.len(), "a program is listed twice");
}

/// Whether the source of the test suite still holds what `key` names: a
/// fixture's file, or a test function in its module's file.
fn is_in_the_suite(key: &str) -> bool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if key.ends_with(".mi") {
        return root.join(key).is_file();
    }
    let test = key.split('#').next().unwrap_or(key);
    let Some((module, function)) = test.rsplit_once("::") else {
        return false;
    };
    let module = root.join("tests").join(module.replace("::", "/"));
    [module.with_extension("rs"), module.join("mod.rs")]
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .any(|source| source.contains(function))
}

/// An entry whose test was renamed or deleted would stay listed for good,
/// since nothing would run it.
#[test]
fn every_pending_entry_names_a_program_the_suite_runs() {
    let gone: Vec<&str> = (PENDING.iter())
        .map(|(key, _)| *key)
        .filter(|key| !is_in_the_suite(key))
        .collect();
    assert!(gone.is_empty(), "remove these entries: {gone:#?}");
}
