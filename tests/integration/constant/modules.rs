// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A module's own `const`, read by the module's functions.
//!
//! The constant a name means is decided where the name is written. What the
//! program imports, and what it declares under the same name, changes nothing
//! about a module's own reads.

use crate::integration::gpu::helpers::compile_project_to_wgsl;
use crate::integration::utils::{
    assert_project_compiler_error, assert_project_heap_guard_output,
    assert_project_runs_with_output,
};

/// A module with a binding of every kind of compile-time value, each read by
/// a function beside it.
const VALUES: (&str, &str) = (
    "own.mi",
    "private const ONE = 41
const NAME = \"module\"
const PAIR = (3, 4)
const TABLE [int; 3] = [1, -2, 7]
const WORDS = [\"a\", \"b\"]
let ceiling = 9

public fn one() int
    ONE + 1

public fn name() String
    NAME

public fn second() int
    PAIR.1

public fn pick(i int) int
    TABLE[i]

public fn word(i int) String
    WORDS[i]

public fn limit() int
    ceiling
",
);

const READ_VALUES: &str = "
println(f\"{one()} {name()} {second()} {pick(2)} {word(1)} {limit()}\")
";

const IMPORT_VALUES: &str = "use system.io\nuse local.own.{one, name, second, pick, word, limit}\n";

#[test]
fn a_function_reads_the_constants_of_its_own_module() {
    let main = format!("{IMPORT_VALUES}{READ_VALUES}");
    assert_project_heap_guard_output(&[("main.mi", &main), VALUES], "42 module 4 7 b 9");
}

/// A constant of the program named like the module's is another constant.
#[test]
fn a_constant_of_the_program_never_stands_in_for_a_module_constant() {
    let main = format!(
        "{IMPORT_VALUES}
const ONE = 100
const NAME = \"program\"
const PAIR = (30, 40)
const TABLE [int; 3] = [10, 20, 30]
const WORDS = [\"x\", \"y\"]
const ceiling = 90
{READ_VALUES}
println(f\"{{ONE}} {{NAME}} {{PAIR.1}} {{TABLE[2]}} {{WORDS[1]}} {{ceiling}}\")
"
    );
    assert_project_heap_guard_output(
        &[("main.mi", &main), VALUES],
        "42 module 4 7 b 9\n100 program 40 30 y 90",
    );
}

/// A function of the program named like the module's constant is not it.
#[test]
fn a_function_of_the_program_never_stands_in_for_a_module_constant() {
    let main = "use system.io
use local.own.{one}

fn ONE() int: 3

println(f\"{one()} {ONE()}\")
";
    assert_project_runs_with_output(&[("main.mi", main), VALUES], "42 3");
}

#[test]
fn two_modules_with_a_private_constant_of_one_name_each_read_their_own() {
    let main = "use system.io
use local.first.{one}
use local.second.{two}

println(f\"{one()} {two()}\")
";
    assert_project_runs_with_output(
        &[
            ("main.mi", main),
            (
                "first.mi",
                "private const SIZE = 11\n\npublic fn one() int: SIZE\n",
            ),
            (
                "second.mi",
                "private const SIZE = 22\n\npublic fn two() int: SIZE\n",
            ),
        ],
        "11 22",
    );
}

/// The program imports the middle module only; the constant it reads is
/// declared one module further on, and once under another name.
#[test]
fn a_function_reads_a_constant_its_module_imports() {
    let main = "use system.io
use local.middle.{total}

const BASE = 1

println(f\"{total()}\")
";
    assert_project_runs_with_output(
        &[
            ("main.mi", main),
            (
                "middle.mi",
                "use local.deep.{BASE, STEP as JUMP}
use local.deep as D

public fn total() int
    BASE + JUMP + D.STEP
",
            ),
            (
                "deep.mi",
                "public const BASE = 100\npublic const STEP = 20\n",
            ),
        ],
        "140",
    );
}

/// Every place a module body writes the name reads the module's value: a loop
/// bound, an array size and index, a parameter's default, a field's default, a
/// method, a lambda and a generic function.
#[test]
fn a_module_constant_is_the_modules_wherever_its_body_writes_the_name() {
    let main = "use system.io
use local.uses.{count, last, defaulted, Counter, through_lambda, generic}

const N = 2

println(f\"{count()} {last()} {defaulted()} {Counter().total()} {through_lambda()} {generic(1.5)}\")
";
    let uses = "const N = 3

public fn count() int
    var total = 0
    for i in 0..N
        total = total + 1
    total

public fn last() int
    let values [int; N] = [7, 8, 9]
    values[N - 1]

public fn defaulted(x int = N) int: x

public class Counter
    var start int = N
    fn total() int: self.start + N

public fn through_lambda() int
    let add = fn(x int) int: x + N
    add(1)

public fn generic<T>(x T) int: N
";
    assert_project_runs_with_output(&[("main.mi", main), ("uses.mi", uses)], "3 9 3 6 4 3");
}

/// A constant a module keeps private is read by the module alone.
#[test]
fn a_private_module_constant_is_not_visible_to_the_program() {
    let main = "use system.io
use local.own

println(f\"{ONE}\")
";
    assert_project_compiler_error(&[("main.mi", main), VALUES], "ONE");
}

/// Neither does the name the program gives an import: the standard library
/// still calls the runtime function it declares. The clock starts at its first
/// read, which may therefore be zero, so the test waits between two reads.
#[test]
fn an_import_alias_never_stands_in_for_a_runtime_function_of_the_library() {
    let main = "use system.io
use system.time.{nanotime, Clock, Duration}
use local.other.{other as miri_rt_nanotime}

let start = nanotime()
Clock().sleep(Duration.from_millis(1))
println(f\"{nanotime() > start} {miri_rt_nanotime(1)}\")
";
    let other = "public fn other(x int) int: x + 1\n";
    assert_project_runs_with_output(&[("main.mi", main), ("other.mi", other)], "true 2");
}

/// A kernel's grid bound and the function it calls read the module's
/// constants too.
#[test]
fn a_kernel_in_a_module_reads_the_constants_of_its_module() {
    let main = "use system.io
use local.kernels.{fill}

const SIZE = 1
const TABLE = 4

fn main()
    fill()
";
    let kernels = "use system.collections.array

const TABLE [int; 3] = [1, -2, 7]
const SIZE = 3

fn scaled(i int) int
    TABLE[i] * SIZE

public fn fill()
    gpu var ys = Array<int, 3>()
    forall i in 0..SIZE
        ys[i] = scaled(i) + SIZE
";
    let wgsl = compile_project_to_wgsl(main, &[("kernels.mi", kernels)]);
    assert!(wgsl.contains("array<i32, 3>(1, -2, 7)"), "{wgsl}");
    assert!(
        !wgsl.contains("_bound"),
        "a constant bound is a fixed grid:\n{wgsl}"
    );
}

/// A function a module keeps private is a value its own body can pass.
#[test]
fn a_private_module_function_is_passed_as_a_value_by_its_module() {
    let module = "private fn twice(x int) int: x * 2

fn apply(f fn(x int) int, v int) int: f(v)

public fn run_twice() int
    apply(twice, 4)
";
    for program_name in ["", "const twice = 5\n"] {
        let main = format!(
            "use system.io\nuse local.higher.{{run_twice}}\n\n{program_name}\nprintln(f\"{{run_twice()}}\")\n"
        );
        assert_project_runs_with_output(&[("main.mi", &main), ("higher.mi", module)], "8");
    }
}
