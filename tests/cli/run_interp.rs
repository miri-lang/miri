// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri run --interp` runs the program in the reference interpreter: the
//! output is the compiled program's, and a fault stops the run at the MIR
//! statement that made it.

use crate::utils::miri_cmd;
use std::io::Write;
use tempfile::NamedTempFile;

fn source_file(content: &str) -> NamedTempFile {
    let mut file = NamedTempFile::new().expect("a temporary file");
    write!(file, "{content}").expect("the source is written");
    file
}

/// The output of `miri run` with `flags` on `content`, and its exit code.
fn run(content: &str, flags: &[&str]) -> (String, String, Option<i32>) {
    run_with_arguments(content, flags, &[])
}

/// [`run`], handing the program `arguments` after `--`.
fn run_with_arguments(
    content: &str,
    flags: &[&str],
    arguments: &[&str],
) -> (String, String, Option<i32>) {
    let file = source_file(content);
    let mut command = miri_cmd();
    command.arg("run").args(flags).arg(file.path());
    if !arguments.is_empty() {
        command.arg("--").args(arguments);
    }
    let output = command.output().expect("miri runs");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

const GREETING: &str = r#"use system.io

let joined = "ab" + "cd"
println(f"{joined} has {joined.length()} chars")
print("and no newline")
"#;

#[test]
fn an_interpreted_run_writes_what_the_compiled_program_writes() {
    let compiled = run(GREETING, &[]);
    let interpreted = run(GREETING, &["--interp"]);
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(interpreted.0, "abcd has 4 chars\nand no newline\n");
}

#[test]
fn the_exit_code_main_returns_is_the_interpreted_run_s() {
    let (_, stderr, code) = run("fn main() int\n    3\n", &["--interp"]);
    assert_eq!(code, Some(3), "{stderr}");
}

#[test]
fn an_overflow_stops_the_interpreted_run_at_its_statement() {
    let program = "use system.io\n\nvar x i8 = 120\nx = x + 10\nprintln(f\"{x}\")\n";
    let (stdout, stderr, code) = run(program, &["--interp"]);
    assert_eq!(code, Some(101), "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("the interpreter stopped the program: main bb0[")
            && stderr.contains("integer overflow: the result does not fit its type"),
        "{stderr}"
    );
}

#[test]
fn json_output_is_refused_with_the_interpreter() {
    let (_, stderr, code) = run(GREETING, &["--interp", "--format", "json"]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("drop `--interp`"), "{stderr}");
}

/// The interpreted program reads its own arguments, not the compiler's.
#[test]
fn an_interpreted_program_reads_the_arguments_it_is_handed() {
    let program = "use system.io\nuse system.os\n\nlet args = Args()\nprintln(f\"{args.length()} {args.element_at(1)}\")\n";
    let (stdout, stderr, code) = run_with_arguments(program, &["--interp"], &["x", "y"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "2 y\n");
}

#[test]
fn the_interpreter_does_not_combine_with_a_release_build() {
    let (_, stderr, code) = run(GREETING, &["--interp", "--release"]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

#[test]
fn a_form_the_interpreter_does_not_run_is_named_with_where_it_stopped() {
    let program = r#"use system.collections.list

@writes("l")
@closure("f, 2, l")
runtime "core" fn miri_rt_list_sort_by(l [int], f fn(int, int) int)

fn main()
    var l = List([3, 1, 2])
    miri_rt_list_sort_by(l, fn(a int, b int) int: b - a)
"#;
    let (_, stderr, code) = run(program, &["--interp"]);
    assert_eq!(code, Some(101), "{stderr}");
    assert!(
        stderr.contains(
            "a form the interpreter does not run yet: a closure the runtime calls back handed \
             to or from `miri_rt_list_sort_by`, at main bb"
        ),
        "{stderr}"
    );
}

const VALUES: &str = r#"use system.io

struct Point
    x int
    y i8

fn moved(p Point, dx int) Point
    return Point(x: p.x + dx, y: p.y)

fn main()
    let p = Point(x: 3, y: 4)
    let q = moved(p, 10)
    let t = (q.x, 2.5, true)
    var o i32? = 7
    let n i32? = None
    println(f"{p.x} {p.y} {q.x} {q.y} {t.0} {t.1} {t.2}")
    if let Some(v) = o:
        println(f"some {v}")
    if n == None:
        println("none")
    o = None
    if o == n:
        println("both absent")
"#;

/// Structs and tuples held as their bytes are built, projected, handed to a
/// function and returned, and an optional held as its bytes is tested and
/// compared, as the compiled program does, with nothing leaked.
#[test]
fn values_held_as_their_bytes_run_as_compiled() {
    let file = source_file(VALUES);
    let run = |flags: &[&str]| {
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
    };
    let compiled = run(&[]);
    let interpreted = run(&["--interp"]);
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(
        interpreted.0,
        "3 4 13 4 13 2.5 true\nsome 7\nnone\nboth absent\n"
    );
}

const BLOCKS: &str = r#"use system.io

class Named
    name String
    count int

    fn init(name String, count int)
        self.name = name
        self.count = count

    fn label() String
        return f"{self.name}:{self.count}"

class Base
    tag String

    fn init(tag String)
        self.tag = tag

    fn describe() String
        return self.tag

class Child extends Base
    extra String

    fn init(tag String, extra String)
        super.init(tag)
        self.extra = extra

class Guard
    id int

    fn init(id int)
        self.id = id

    fn drop(self)
        println(f"dropped {self.id}")

enum Shape
    Circle(String)
    Square(int)

fn main()
    let n = Named("ab" + "c", 3)
    println(n.label())
    let b Base = Child("t" + "1", "x" + "y")
    println(b.describe())
    let pair = ("p" + "q", 5)
    println(f"{pair.0} {pair.1}")
    let s = Shape.Circle("r" + "s")
    match s
        Shape.Circle(text): println(f"circle {text}")
        Shape.Square(side): println(f"square {side}")
    let maybe Named? = Named("m", 1)
    if let Some(m) = maybe:
        println(m.label())
    let g = Guard(7)
    println("end")
"#;

/// Class instances, a subclass held at its base, a tuple, an enum and an
/// optional held in counted blocks of their own are built, read and
/// released as the compiled program does, the drop hook running once, at
/// the end, with nothing leaked.
#[test]
fn values_in_blocks_of_their_own_run_as_compiled() {
    let file = source_file(BLOCKS);
    let run = |flags: &[&str]| {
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
    };
    let compiled = run(&[]);
    let interpreted = run(&["--interp"]);
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(
        interpreted.0,
        "abc:3\nt1\npq 5\ncircle rs\nm:1\nend\ndropped 7\n"
    );
}

/// Two instances holding each other are never released: the interpreter
/// reports the blocks it allocated and left live, as the compiled program's
/// leak check does, and the same program without the cycle leaks nothing.
#[test]
fn a_cycle_of_instances_fails_the_interpreted_leak_check() {
    let program = |closes: bool| {
        format!(
            "use system.io\n\nclass Node\n    public var value int\n    public var next Node?\n\n    fn init(value int)\n        self.value = value\n        self.next = None\n\nfn main()\n    var a = Node(1)\n    var b = Node(2)\n    a.next = b\n{}    println(f\"{{a.value}} {{b.value}}\")\n",
            if closes { "    b.next = a\n" } else { "" }
        )
    };
    let run = |source: String| {
        let file = source_file(&source);
        let output = miri_cmd()
            .env("MIRI_LEAK_CHECK", "1")
            .arg("run")
            .arg("--interp")
            .arg(file.path())
            .output()
            .expect("miri runs");
        (
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code(),
        )
    };
    let (stderr, code) = run(program(true));
    assert_eq!(code, Some(99), "{stderr}");
    assert!(
        stderr.contains("MIRI_LEAK_CHECK: leaked 2 inline block(s)"),
        "{stderr}"
    );
    let (stderr, code) = run(program(false));
    assert_eq!(code, Some(0), "{stderr}");
}

const DISPATCHED: &str = r#"use system.io

trait Shape
    fn area() int
    fn name() String

class Square implements Shape
    side int

    fn init(side int)
        self.side = side

    fn area() int
        return self.side * self.side

    fn name() String
        return "sq" + "uare"

class Rect implements Shape
    w int
    h int

    fn init(w int, h int)
        self.w = w
        self.h = h

    fn area() int
        return self.w * self.h

    fn name() String
        return "rect"

class Animal
    fn sound() String
        return "..."

    fn speak(times int) String
        return f"{self.sound()} x{times}"

class Dog extends Animal
    fn sound() String
        return "wo" + "of"

fn total(a Shape, b Shape) int
    return a.area() + b.area()

fn main()
    let s Shape = Square(3)
    let r Shape = Rect(2, 5)
    println(f"{s.name()} {s.area()} {r.name()} {r.area()} {total(s, r)}")
    let a Animal = Dog()
    let plain Animal = Animal()
    println(f"{a.sound()} {a.speak(2)} {plain.speak(1)}")
"#;

/// A call through a trait reaches the body each implementing class gives
/// the method, and a call through a base class the subclass's override,
/// the base's own body running for an instance of the base, as the compiled
/// program does, with nothing leaked.
#[test]
fn calls_through_a_trait_or_a_base_class_run_the_instance_s_own_body() {
    let file = source_file(DISPATCHED);
    let run = |flags: &[&str]| {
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
    };
    let compiled = run(&[]);
    let interpreted = run(&["--interp"]);
    assert_eq!(compiled.2, Some(0), "{}", compiled.1);
    assert_eq!(interpreted.2, Some(0), "{}", interpreted.1);
    assert_eq!(interpreted.0, compiled.0);
    assert_eq!(interpreted.0, "square 9 rect 10 19\nwoof woof x2 ... x1\n");
}
