// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` holding an array of numbers, read inside a kernel.
//!
//! The value is known at compile time, so nothing is captured: the shader
//! declares the table once, from constants, as the host lays it out once,
//! and indexes it under the same bounds rule as any array a kernel indexes.
//! A `const` a kernel cannot hold is refused with a repair.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{
    assert_compiler_error, assert_refused_at, assert_runs_with_output, assert_runtime_error,
    check_project_report,
};

const WEIGHTS_KERNEL: &str = "
use system.collections.array
use system.io

const WEIGHTS = [1.0, 2.0, 3.0]

gpu var ys = Array<f32, 3>()

forall i in 0..3
    ys[i] = WEIGHTS[i] as f32

let host = ys
println(f\"{host[0]} {host[1]} {host[2]}\")
";

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_kernel_reads_const_array_by_index() {
    assert_gpu_runs_with_output(WEIGHTS_KERNEL, "1.0 2.0 3.0");
}

/// The kernel `WEIGHTS_KERNEL` launches, as a program with a `main`, the form
/// the WGSL helpers compile.
const WEIGHTS_MAIN: &str = "
use system.collections.array

const WEIGHTS = [1.0, 2.0, 3.0]

fn main()
    gpu var ys = Array<f32, 3>()
    forall i in 0..3
        ys[i] = WEIGHTS[i] as f32
";

#[test]
fn test_kernel_holds_const_array_as_constant_table() {
    let wgsl = compile_to_wgsl(WEIGHTS_MAIN);
    assert!(
        wgsl.contains("array<f32, 3>(1.0, 2.0, 3.0)"),
        "the table should be written in the kernel as constants:\n{}",
        wgsl
    );
    assert!(
        !wgsl.contains("WEIGHTS"),
        "a constant is not a captured binding:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(WEIGHTS_MAIN);
}

/// A kernel reading every element of a three-element table across an
/// eight-wide grid, so five invocations index past its end.
const TABLE_OVERRUN: &str = "
use system.collections.array
use system.io

const TABLE = [10, 20, 30]

fn main()
    gpu var ys = Array<int, 8>()
    forall i in 0..8
        ys[i] = TABLE[i]
    let host = ys
    println(f\"{host[0]}\")
";

#[test]
fn test_kernel_const_array_index_is_bounds_checked() {
    let source = TABLE_OVERRUN;
    let wgsl = compile_to_wgsl(source);
    assert!(
        wgsl.contains("array<i32, 3>(10, 20, 30)"),
        "the table should be written in the kernel as constants:\n{}",
        wgsl
    );
    assert!(
        wgsl.contains("), 3u)]"),
        "an index into the 3-element table should be checked against its length:\n{}",
        wgsl
    );
    assert_gpu_wgsl_valid(source);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_kernel_const_array_index_past_its_end_stops_the_program() {
    assert_runtime_error(TABLE_OVERRUN, "index out of bounds (MER_RT_011)");
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn test_kernel_reads_const_array_inside_a_loop() {
    let source = "
use system.collections.array
use system.io

const KERNEL = [1, 2, 1]

gpu var ys = Array<int, 4>()

forall i in 0..4
    var sum = 0
    for k in 0..3
        sum = sum + KERNEL[k] * (i + k)
    ys[i] = sum

let host = ys
println(f\"{host[0]} {host[3]}\")
";
    // i = 0: 1*0 + 2*1 + 1*2 = 4; i = 3: 1*3 + 2*4 + 1*5 = 16.
    assert_gpu_runs_with_output(source, "4 16");
}

#[test]
fn test_kernel_refuses_const_tuple_holding_a_string() {
    let source = "
use system.collections.array

const PAIR = (1, \"a\")

gpu var ys = Array<int, 2>()

forall i in 0..2
    ys[i] = PAIR.0
";
    assert_compiler_error(
        source,
        "a kernel reads a constant only as a number, a bool, an array of numbers or a tuple of numbers and bools",
    );
}

#[test]
fn test_kernel_refuses_const_array_of_strings() {
    let source = "
use system.collections.array

const NAMES = [\"a\", \"b\"]

gpu var ys = Array<int, 2>()

forall i in 0..2
    ys[i] = NAMES[i].length()
";
    assert_compiler_error(
        source,
        "a kernel reads a constant only as a number, a bool, an array of numbers or a tuple of numbers and bools",
    );
}

/// A kernel calling `weight`, which reads a 20-entry table — too large to be
/// held as its bytes on the host — through `reads`.
fn table_helper_program(reads: &str) -> String {
    let values = (0..20)
        .map(|index| ((index * 37 + 11) % 100).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "
use system.collections.array

const TABLE = [{values}]

fn weight(i int) int
    {}[i]

fn main()
    gpu var ys = Array<int, 20>()
    forall i in 0..20
        ys[i] = weight(i)
",
        reads.replace("{values}", &values)
    )
}

/// The array a shader compiled from `source` builds where it reads the
/// literal starting `prefix`, as written in the shader.
fn built_array(source: &str, prefix: &str) -> String {
    let wgsl = compile_to_wgsl(source);
    let start = wgsl
        .find(prefix)
        .unwrap_or_else(|| panic!("the shader builds `{prefix}`:\n{wgsl}"));
    let end = wgsl[start..]
        .find(';')
        .unwrap_or_else(|| panic!("the array ends its statement:\n{wgsl}"));
    wgsl[start..start + end].to_string()
}

/// The host reads a large `const` array as one shared table; a shader
/// declares it once, as the constant expression the literal written in the
/// table's place builds, and a helper a kernel calls reads that declaration.
#[test]
fn test_kernel_helper_reads_const_table_as_the_literal_compiles() {
    let through_const = table_helper_program("TABLE");
    let through_literal = table_helper_program("[{values}]");
    let wgsl = compile_to_wgsl(&through_const);
    let literal = built_array(&through_literal, "array<i32, 20>(11, 48, 85,");
    assert!(
        wgsl.contains(&format!("const _table_0 = {literal};")),
        "the table should be declared as the literal is built:\n{wgsl}"
    );
    assert!(
        wgsl.contains("_table_0[_checked_index__i32(i32(_1), 20u)]"),
        "the helper should read the declaration:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&through_const);
}

/// A kernel reading a 40-entry table — too large to be held as its bytes on
/// the host — through `reads`.
fn table_kernel_program(reads: &str) -> String {
    let values = (0..40)
        .map(|index| format!("{}.5", (index * 37 + 11) % 100))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "
use system.collections.array

const TABLE = [{values}]

fn main()
    gpu var ys = Array<f32, 40>()
    forall i in 0..40
        ys[i] = {}[i] as f32
",
        reads.replace("{values}", &values)
    )
}

/// A kernel reads a large `const` array through a declaration holding the
/// constant expression the literal written in its place builds.
#[test]
fn test_kernel_reads_large_const_table_as_the_literal_compiles() {
    let through_const = table_kernel_program("TABLE");
    let wgsl = compile_to_wgsl(&through_const);
    let literal = built_array(&table_kernel_program("[{values}]"), "array<f32, 40>(");
    assert!(
        literal.contains("(11.5, 48.5, 85.5,")
            && wgsl.contains(&format!("const _table_0 = {literal};")),
        "the table should be declared as the literal is built:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&through_const);
}

/// A kernel reading the `i64` table `[1, -2, {last}]` through `reads`,
/// either directly or through a helper it calls.
fn wide_table_program(last: &str, reads: &str) -> String {
    format!(
        "
use system.collections.array

const TABLE [i64; 3] = [1, -2, {last}]

fn pick(i int) int
    TABLE[i] as int

fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = {reads}
"
    )
}

/// An element a device lane cannot hold is refused where the kernel reads
/// the table, naming the constant, the element and the lane, rather than
/// reaching the shader as a literal the device refuses to compile.
#[test]
fn a_kernel_reading_a_table_element_past_its_lane_is_refused() {
    let source = wide_table_program("9000000000", "TABLE[i] as int");
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", "ys[i] = TABLE");
    assert!(
        diagnostic.message.contains("'TABLE'")
            && diagnostic.message.contains("element 2")
            && diagnostic.message.contains("9000000000")
            && diagnostic.message.contains("[-2147483648, 2147483647]"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.unwrap_or_default();
    assert!(help.contains("'TABLE'"), "{help}");
}

/// A helper a kernel calls runs on the device too, so the same element is
/// refused when the helper reads the table.
#[test]
fn a_helper_a_kernel_calls_reading_a_table_element_past_its_lane_is_refused() {
    let source = wide_table_program("9000000000", "pick(i)");
    let diagnostic = assert_refused_at(&source, "MER_TAR_009", "TABLE[i] as int");
    assert!(
        diagnostic.message.contains("`pick` runs on the device")
            && diagnostic.message.contains("element 2")
            && diagnostic.message.contains("9000000000")
            && diagnostic.message.contains("[-2147483648, 2147483647]"),
        "{}",
        diagnostic.message
    );
    assert!(diagnostic.help.is_some_and(|help| !help.is_empty()));
}

/// The lowest value an `i64` element may hold on the device is the lane's own
/// minimum; one below it is refused.
#[test]
fn a_table_element_one_below_the_lane_is_refused() {
    let source = wide_table_program("-2147483649", "TABLE[i] as int");
    assert_refused_at(&source, "MER_TAR_009", "ys[i] = TABLE");
}

/// A `u64` element travels in an unsigned lane, whose top is `u32::MAX`.
#[test]
fn a_u64_table_element_past_the_unsigned_lane_is_refused() {
    let source = "
use system.collections.array

const MASKS [u64; 2] = [1, 4294967296]

fn main()
    gpu var ys = Array<u32, 2>()
    forall i in 0..2
        ys[i] = MASKS[i] as u32
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "ys[i] = MASKS");
    assert!(
        diagnostic.message.contains("[0, 4294967295]"),
        "{}",
        diagnostic.message
    );
}

/// An `i64` table whose every element fits the lane compiles, through the
/// kernel and through a helper, to the table written in the shader as before.
#[test]
fn an_i64_table_inside_its_lane_compiles_to_the_same_shader() {
    for reads in ["TABLE[i] as int", "pick(i)"] {
        for last in ["2147483647", "-2147483648"] {
            let source = wide_table_program(last, reads);
            let wgsl = compile_to_wgsl(&source);
            let narrow = compile_to_wgsl(&source.replace("[i64; 3]", "[i32; 3]"));
            assert!(
                wgsl.contains("array<i32, 3>(1, -2, "),
                "the table should be written as constants:\n{wgsl}"
            );
            assert_eq!(wgsl, narrow, "an i64 table reads as the i32 table does");
            assert_gpu_wgsl_valid(&source);
        }
    }
}

/// A `gpu fn` kernel reads a table as a `forall` body does, so the same
/// element is refused when it does.
#[test]
fn a_gpu_fn_kernel_reading_a_table_element_past_its_lane_is_refused() {
    let source = "
use system.collections.array

const TABLE [i64; 3] = [1, -2, 9000000000]

gpu fn spread(ys out Array<int, 3>)
    let i = kernel.thread_idx.x
    ys[i] = TABLE[i] as int

fn main()
    gpu var ys = Array<int, 3>()
    spread(out ys).launch(Dim3(1, 1, 1), Dim3(3, 1, 1))
";
    let diagnostic = assert_refused_at(source, "MER_TAR_009", "ys[i] = TABLE");
    assert!(
        diagnostic.message.contains("`spread` runs on the device")
            && diagnostic.message.contains("element 2")
            && diagnostic.message.contains("9000000000"),
        "{}",
        diagnostic.message
    );
}

/// The host holds every 64-bit element as it is, so a function only the
/// host calls reads the table whole.
#[test]
fn a_host_function_reads_a_table_element_past_the_device_lane() {
    assert_runs_with_output(
        "
use system.io

const TABLE [i64; 3] = [1, -2, 9000000000]

fn pick(i int) i64
    TABLE[i]

println(f\"{pick(2)}\")
",
        "9000000000",
    );
}

/// A module holding a table past the device lane, its declaration far enough
/// into the file that its offsets fall outside the files reading it.
fn wide_table_module() -> (&'static str, String) {
    let padding = "// a line that moves the declaration down\n".repeat(12);
    let table = "public const TABLE [i64; 3] = [1, -2, 9000000000]\n";
    ("tables.mi", format!("{padding}{table}"))
}

const PICK: &str = "public fn pick(i int) int\n    TABLE[i] as int\n";

const PICK_KERNEL: &str = "
fn main()
    gpu var ys = Array<int, 3>()
    forall i in 0..3
        ys[i] = pick(i)
";

/// The refusal points at the read, in the file the read is written in, when
/// the constant is declared in another.
#[test]
fn a_refused_read_of_an_imported_table_points_at_the_read() {
    let (module, table) = wide_table_module();
    let main =
        format!("use system.collections.array\nuse local.tables.{{TABLE}}\n\n{PICK}{PICK_KERNEL}");
    let report = check_project_report(&[("main.mi", &main), (module, &table)]);
    assert!(
        report.contains("MER_TAR_009") && report.contains("main.mi:5:5"),
        "{report}"
    );
}

/// The refusal names the imported helper's own file, not the program's.
#[test]
fn a_refused_read_in_an_imported_helper_points_into_its_module() {
    let (module, table) = wide_table_module();
    let main = format!(
        "use system.collections.array\nuse local.tables.{{TABLE}}\n\
         use local.helpers.{{pick}}\n{PICK_KERNEL}"
    );
    let helpers = format!("use local.tables.{{TABLE}}\n\n{PICK}");
    let report = check_project_report(&[
        ("main.mi", &main),
        ("helpers.mi", &helpers),
        (module, &table),
    ]);
    assert!(
        report.contains("MER_TAR_009") && report.contains("helpers.mi:4:5"),
        "{report}"
    );
}

/// A kernel calling `weight`, a helper reading the `f64` table `W` by index.
const F64_TABLE_HELPER: &str = "
use system.collections.array

const W [f64; 3] = [1.5, 2.5, 3.5]

fn weight(i int) f64
    W[i]

fn main()
    gpu var ys = Array<f32, 3>()
    forall i in 0..3
        ys[i] = weight(i) as f32
";

/// A helper a kernel calls computes in `f32`, so a table of `f64` it reads
/// is held at `f32` too: the table, the local it is read into and the value
/// read out of it agree, and the shader validates.
#[test]
fn a_helper_reading_an_f64_table_holds_it_at_the_helper_width() {
    let wgsl = compile_to_wgsl(F64_TABLE_HELPER);
    assert!(
        wgsl.contains("array<f32, 3>(1.5, 2.5, 3.5)"),
        "the table should be written in the helper at f32:\n{wgsl}"
    );
    assert!(
        !wgsl.contains("f64") && !wgsl.contains("lf"),
        "nothing in the helper should stay at f64:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(F64_TABLE_HELPER);
}

/// An `f64` array a helper builds from a literal is held at the helper's
/// width as the table it reads is.
#[test]
fn a_helper_building_an_f64_array_holds_it_at_the_helper_width() {
    let source = F64_TABLE_HELPER.replace(
        "    W[i]",
        "    let ws [f64; 3] = [1.5, 2.5, 3.5]\n    ws[i]",
    );
    let wgsl = compile_to_wgsl(&source);
    assert!(
        wgsl.contains("array<f32, 3>(1.5, 2.5, 3.5)") && !wgsl.contains("f64"),
        "the array should be built in the helper at f32:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

/// A kernel that calls a helper computes in `f32` too, so the table it reads
/// itself is held at that width, as the one its helper reads: both read one
/// declaration.
#[test]
fn a_kernel_calling_a_helper_reads_an_f64_table_at_its_width() {
    let source = F64_TABLE_HELPER.replace("weight(i) as f32", "(weight(i) + W[i]) as f32");
    let wgsl = compile_to_wgsl(&source);
    assert_eq!(
        wgsl.matches("array<f32, 3>(1.5, 2.5, 3.5)").count(),
        1,
        "the kernel and its helper should share one declaration at f32:\n{wgsl}"
    );
    assert_eq!(wgsl.matches("_table_0[").count(), 2, "{wgsl}");
    assert!(!wgsl.contains("f64"), "{wgsl}");
    assert_gpu_wgsl_valid(&source);
}

/// The forty elements of the table [`table_loop_program`] declares.
fn loop_table_values() -> Vec<i64> {
    (0..40).map(|index| (index * 37 + 11) % 100).collect()
}

/// A kernel summing a 40-entry table — too large to be held as its bytes on
/// the host — inside a loop, both directly and through `weight`, a helper
/// reading the same table, and printing two of the sums.
fn table_loop_program() -> String {
    let values = (loop_table_values().iter())
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "
use system.collections.array
use system.io

const TABLE = [{values}]

fn weight(k int) int
    TABLE[k % 40]

fn main()
    gpu var ys = Array<int, 64>()
    forall i in 0..64
        var sum = 0
        for k in 0..40
            sum = sum + TABLE[(i + k) % 40] * k + weight(i + k)
        ys[i] = sum
    let host = ys
    println(f\"{{host[0]}} {{host[63]}}\")
"
    )
}

/// What [`table_loop_program`] computes for the thread `i`.
fn table_loop_sum(i: usize) -> i64 {
    let table = loop_table_values();
    (0..40)
        .map(|k| table[(i + k) % 40] * k as i64 + table[(i + k) % 40])
        .sum()
}

/// A table read at every pass of a loop, by the kernel and by a helper it
/// calls, is declared once in the shader, as a module-scope constant, and
/// read there: no pass builds it again.
#[test]
fn a_kernel_reading_a_table_in_a_loop_declares_it_once() {
    let source = table_loop_program();
    let wgsl = compile_to_wgsl(&source);
    let built: Vec<&str> = (wgsl.lines())
        .filter(|line| line.contains("array<i32, 40>(11, 48, 85,"))
        .collect();
    assert_eq!(
        built.len(),
        1,
        "the table should be written once in the shader:\n{wgsl}"
    );
    assert!(
        built[0].starts_with("const "),
        "the table should be a module-scope constant:\n{wgsl}"
    );
    assert_gpu_wgsl_valid(&source);
}

#[test]
#[cfg_attr(
    not(feature = "gpu_hardware"),
    ignore = "requires a real GPU; runs on the macos-14 hardware job"
)]
fn a_table_declared_once_reads_the_same_values_in_a_loop() {
    let expected = format!("{} {}", table_loop_sum(0), table_loop_sum(63));
    assert_gpu_runs_with_output(&table_loop_program(), &expected);
}
