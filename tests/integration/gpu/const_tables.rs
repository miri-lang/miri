// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A `const` holding an array of numbers, read inside a kernel.
//!
//! The value is known at compile time, so nothing is captured: the kernel
//! builds the table from constants where it reads it, as the host does, and
//! indexes it under the same bounds rule as any array a kernel indexes. A
//! `const` a kernel cannot hold is refused with a repair.

use super::device::assert_gpu_runs_with_output;
use super::helpers::{assert_gpu_wgsl_valid, compile_to_wgsl};
use crate::integration::utils::{assert_compiler_error, assert_runtime_error};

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
fn test_kernel_refuses_const_tuple() {
    let source = "
use system.collections.array

const PAIR = (1, 2)

gpu var ys = Array<int, 2>()

forall i in 0..2
    ys[i] = PAIR.0
";
    assert_compiler_error(
        source,
        "a kernel reads a constant only as an array of numbers",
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
        "a kernel reads a constant only as an array of numbers",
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

/// The host reads a large `const` array as one shared table; a helper a
/// kernel calls reads it as the same constant expression the literal written
/// in its place compiles to.
#[test]
fn test_kernel_helper_reads_const_table_as_the_literal_compiles() {
    let through_const = table_helper_program("TABLE");
    let through_literal = table_helper_program("[{values}]");
    let wgsl = compile_to_wgsl(&through_const);
    assert!(
        wgsl.contains("array<i32, 20>(11, 48, 85,"),
        "the table should be written in the helper as constants:\n{wgsl}"
    );
    assert_eq!(wgsl, compile_to_wgsl(&through_literal));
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

/// A kernel reads a large `const` array as the same constant expression the
/// literal written in its place compiles to.
#[test]
fn test_kernel_reads_large_const_table_as_the_literal_compiles() {
    let through_const = table_kernel_program("TABLE");
    let wgsl = compile_to_wgsl(&through_const);
    assert!(
        wgsl.contains("(11.5, 48.5, 85.5,"),
        "the table should be written in the kernel as constants:\n{wgsl}"
    );
    assert_eq!(wgsl, compile_to_wgsl(&table_kernel_program("[{values}]")));
    assert_gpu_wgsl_valid(&through_const);
}
